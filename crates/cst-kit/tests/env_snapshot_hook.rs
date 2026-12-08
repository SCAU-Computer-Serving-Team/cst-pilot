use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use cst_kit::env_hook::{
    ENV_SNAPSHOT_CUSTOM_TYPE, EnvSnapshotHook, RuntimeEnvSnapshot, format_model_identity,
};
use cst_kit::{Kit, SKILL_NAMES};
use pi_ai::faux::{FauxResponseStep, create_faux_provider, faux_text_message};
use pi_ai::{Message, UserContent, UserContentBlock, get_current_system_prompt};
use pi_runtime::{
    CreateAgentSessionOptions, CreateModelRuntimeOptions, ModelRuntime, create_agent_session,
};
use pi_session::{Extension, ExtensionFactory, InlineExtension, SessionEntry, SessionManager};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn setup_kit_fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("cst-env-hook-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let fixture = Fixture(root.canonicalize().unwrap());
    for name in SKILL_NAMES {
        let skill = fixture.0.join(format!("app/skills/{name}/SKILL.md"));
        fs::create_dir_all(skill.parent().unwrap()).unwrap();
        fs::write(
            skill,
            format!("---\nname: {name}\ndescription: 测试技能\n---\n仅用于测试。\n"),
        )
        .unwrap();
    }
    fs::create_dir_all(fixture.0.join("app/prompts")).unwrap();
    fs::write(
        fixture.0.join("app/prompts/APPEND_SYSTEM.md"),
        "测试附加提示词。",
    )
    .unwrap();
    fixture
}

fn user_message_texts(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|m| {
            let Message::User(u) = m else {
                return None;
            };
            let text = match &u.content {
                UserContent::Text(t) => t.clone(),
                UserContent::Blocks(blocks) => blocks
                    .iter()
                    .filter_map(|b| match b {
                        UserContentBlock::Text(t) => Some(t.text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            };
            Some(text)
        })
        .collect()
}

fn env_snapshot_entries(branch: &[SessionEntry]) -> Vec<pi_session::CustomMessageEntry> {
    branch
        .iter()
        .filter_map(|entry| match entry {
            SessionEntry::CustomMessage(cm) if cm.custom_type == ENV_SNAPSHOT_CUSTOM_TYPE => {
                Some(cm.clone())
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn kit_session_registers_env_hook_with_model_and_web_search_toggle() {
    let fixture = setup_kit_fixture();
    let kit = Kit::new(&fixture.0).unwrap();

    let faux = create_faux_provider();
    let expected_model = format_model_identity(Some(&faux.model));
    let runtime = ModelRuntime::create(CreateModelRuntimeOptions {
        include_builtins: Some(false),
        refresh_on_create: Some(false),
        ..Default::default()
    })
    .await;
    runtime.register_provider(faux.provider.clone());

    let seen_prompts = Arc::new(Mutex::new(Vec::<(String, Vec<String>)>::new()));
    let make_step = |reply: &'static str| {
        let seen = seen_prompts.clone();
        FauxResponseStep::Dynamic(Arc::new(move |context, _, _| {
            seen.lock().unwrap().push((
                get_current_system_prompt(context.messages()),
                user_message_texts(context.messages()),
            ));
            faux_text_message(reply)
        }))
    };
    faux.set_responses(vec![
        make_step("收到。"),
        make_step("继续。"),
        make_step("已知悉联网检索已关闭。"),
    ]);

    let options = kit
        .session_options(CreateAgentSessionOptions {
            cwd: Some(fixture.0.clone()),
            model_runtime: Some(runtime),
            model: Some(faux.model.clone()),
            session_manager: Some(
                SessionManager::in_memory(fixture.0.to_string_lossy(), None, None).unwrap(),
            ),
            ..Default::default()
        })
        .unwrap();
    let session = create_agent_session(options).await.unwrap().session;

    // Turn 1: initial snapshot includes active model identity and web_search enabled state.
    session.prompt("检查系统环境", None).await.unwrap();
    let snaps_t1 = session.with_session_manager(|sm| env_snapshot_entries(&sm.get_branch(None)));
    assert_eq!(snaps_t1.len(), 1);
    assert!(!snaps_t1[0].display);

    // Turn 2: unchanged -> skipped.
    session.prompt("再确认一下", None).await.unwrap();
    let snaps_t2 = session.with_session_manager(|sm| env_snapshot_entries(&sm.get_branch(None)));
    assert_eq!(snaps_t2.len(), 1);

    // Turn 3: the setting changes, but offline mode already disables web access.
    fs::create_dir_all(kit.config_dir()).unwrap();
    fs::write(
        kit.config_dir().join("web-search.json"),
        r#"{"version":2,"enabled":false}"#,
    )
    .unwrap();
    session.prompt("继续排查", None).await.unwrap();
    let snaps_t3 = session.with_session_manager(|sm| env_snapshot_entries(&sm.get_branch(None)));
    let offline = cst_os::is_offline_env_enabled();
    assert_eq!(snaps_t3.len(), if offline { 1 } else { 2 });

    let seen = seen_prompts.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].0, seen[1].0, "system prompt must remain static");
    assert_eq!(seen[1].0, seen[2].0, "system prompt must remain static");
    assert!(
        seen[0].1.iter().any(|t| t.starts_with("[运行环境快照]")
            && t.contains(&format!("当前模型：{expected_model}")))
    );
    if offline {
        assert!(
            seen[0]
                .1
                .iter()
                .any(|t| t.starts_with("[运行环境快照]") && t.contains("联网检索：已关闭"))
        );
    } else {
        assert!(
            seen[2]
                .1
                .iter()
                .any(|t| t.starts_with("[运行环境已变更]")
                    && t.contains("联网检索：已开启 -> 已关闭"))
        );
    }
}

#[tokio::test]
async fn env_hook_reinjects_on_change_and_branch_revert_without_mutating_system_prompt() {
    let fixture = setup_kit_fixture();

    let state = Arc::new(Mutex::new(RuntimeEnvSnapshot {
        model: "google-vertex/gemini-2.5-pro".to_owned(),
        os: "Windows 11 Pro 25H2 10.0.26200 x64".to_owned(),
        is_windows_pe: false,
        is_admin: false,
        web_search_enabled: true,
        kit_root: r"D:\CST-Pilot".to_owned(),
    }));
    let probe_state = state.clone();
    let hook = EnvSnapshotHook::with_probe(Arc::new(move |_| probe_state.lock().unwrap().clone()));
    let factory: ExtensionFactory = Arc::new(move || {
        let hook = hook.clone();
        Ok(Box::new(InlineExtension::new("test-env-hook", move |api| {
            hook.register(api);
            Ok(())
        })) as Box<dyn Extension>)
    });

    let faux = create_faux_provider();
    let runtime = ModelRuntime::create(CreateModelRuntimeOptions {
        include_builtins: Some(false),
        refresh_on_create: Some(false),
        ..Default::default()
    })
    .await;
    runtime.register_provider(faux.provider.clone());

    let seen_prompts = Arc::new(Mutex::new(Vec::<(String, Vec<String>)>::new()));
    let make_step = |reply: &'static str| {
        let seen = seen_prompts.clone();
        FauxResponseStep::Dynamic(Arc::new(move |context, _, _| {
            seen.lock().unwrap().push((
                get_current_system_prompt(context.messages()),
                user_message_texts(context.messages()),
            ));
            faux_text_message(reply)
        }))
    };
    faux.set_responses(vec![
        make_step("收到。"),
        make_step("已确认。"),
        make_step("已按变更后环境处理。"),
        make_step("继续。"),
        make_step("分支恢复后已感知新环境。"),
    ]);

    let session = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(fixture.0.clone()),
        agent_dir: Some(fixture.0.join("agent")),
        sessions_dir: Some(fixture.0.join("sessions")),
        project_trusted: Some(false),
        settings_manager: Some(pi_runtime::SettingsManager::in_memory()),
        model_runtime: Some(runtime),
        model: Some(faux.model.clone()),
        session_manager: Some(
            SessionManager::in_memory(fixture.0.to_string_lossy(), None, None).unwrap(),
        ),
        extension_factories: vec![factory],
        ..Default::default()
    })
    .await
    .unwrap()
    .session;

    // Turn 1: initial snapshot injected.
    session.prompt("排查 C 盘空间", None).await.unwrap();
    let (snaps_t1, turn1_leaf) = session.with_session_manager(|sm| {
        (
            env_snapshot_entries(&sm.get_branch(None)),
            sm.get_leaf_id().expect("turn 1 leaf").to_owned(),
        )
    });
    assert_eq!(snaps_t1.len(), 1);
    assert!(!snaps_t1[0].display);

    // Turn 2: environment unchanged -> no extra snapshot injected.
    session.prompt("继续看大目录", None).await.unwrap();
    let snaps_t2 = session.with_session_manager(|sm| env_snapshot_entries(&sm.get_branch(None)));
    assert_eq!(snaps_t2.len(), 1);

    // Turn 3: model + privilege + web search + PE mode change -> diff snapshot injected.
    {
        let mut s = state.lock().unwrap();
        s.model = "anthropic/claude-sonnet-4".to_owned();
        s.is_admin = true;
        s.web_search_enabled = false;
        s.is_windows_pe = true;
    }
    session.prompt("检查离线系统盘", None).await.unwrap();
    let snaps_t3 = session.with_session_manager(|sm| env_snapshot_entries(&sm.get_branch(None)));
    assert_eq!(snaps_t3.len(), 2);

    // Turn 4: environment stays at the new state -> no extra snapshot injected.
    session.prompt("继续检查", None).await.unwrap();
    let snaps_t4 = session.with_session_manager(|sm| env_snapshot_entries(&sm.get_branch(None)));
    assert_eq!(snaps_t4.len(), 2);

    // Turn 5: navigate back to Turn 1's leaf (where only the old snapshot exists),
    // while runtime is still in the changed environment -> Hook re-injects diff on the new branch.
    session
        .navigate_tree(&turn1_leaf, Default::default())
        .await
        .unwrap();
    session.prompt("换个分支继续排查", None).await.unwrap();
    let snaps_t5 = session.with_session_manager(|sm| env_snapshot_entries(&sm.get_branch(None)));
    assert_eq!(snaps_t5.len(), 2);

    let seen = seen_prompts.lock().unwrap();
    assert_eq!(seen.len(), 5);

    // System prompt must stay byte-for-byte identical across every turn (Prompt Cache safe).
    let base_sys = &seen[0].0;
    for (idx, (sys, _)) in seen.iter().enumerate() {
        assert_eq!(sys, base_sys, "system prompt drifted on turn {}", idx + 1);
    }

    assert_eq!(
        seen[0]
            .1
            .iter()
            .filter(|t| t.starts_with("[运行环境快照]"))
            .count(),
        1
    );
    assert_eq!(
        seen[1]
            .1
            .iter()
            .filter(|t| t.starts_with("[运行环境"))
            .count(),
        1
    );
    assert_eq!(
        seen[2]
            .1
            .iter()
            .filter(|t| t.starts_with("[运行环境已变更]"))
            .count(),
        1
    );
    let previous_mode = if cfg!(windows) {
        "常规 Windows"
    } else {
        "常规系统"
    };
    assert!(seen[2].1.iter().any(|t| {
        t.contains("当前模型：google-vertex/gemini-2.5-pro -> anthropic/claude-sonnet-4")
            && t.contains(&format!("环境：{previous_mode} -> WinPE"))
            && t.contains("权限：普通用户权限 -> 管理员权限")
            && t.contains("联网检索：已开启 -> 已关闭")
    }));
    assert_eq!(
        seen[3]
            .1
            .iter()
            .filter(|t| t.starts_with("[运行环境"))
            .count(),
        2
    );
    assert_eq!(
        seen[4]
            .1
            .iter()
            .filter(|t| t.starts_with("[运行环境快照]"))
            .count(),
        1
    );
    assert_eq!(
        seen[4]
            .1
            .iter()
            .filter(|t| t.starts_with("[运行环境已变更]"))
            .count(),
        1
    );
}
