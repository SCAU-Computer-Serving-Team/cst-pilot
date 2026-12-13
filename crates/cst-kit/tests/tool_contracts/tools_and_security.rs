use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use cst_kit::tools::fff::{FffindInput, FfgrepInput, find_paths, grep_files};
use cst_kit::tools::path_guard::{GuardedReadOperations, PathGuard};
use cst_kit::tools::ssrf::{
    DnsResolver, HttpRequest, HttpResponse, HttpTransport, NetworkPolicy, SafeHttpClient,
};
use cst_kit::tools::web_access::{ContentInput, FetchInput, SearchInput, WebAccess};
use cst_kit::{CstPilotExtension, Kit, OPEN_TOOL_NAMES, SKILL_NAMES};
use pi_agent::BoxFuture;
use pi_ai::faux::{
    create_faux_provider, faux_assistant_message, faux_text_message, faux_tool_call,
};
use pi_ai::{StopReason, UserContentBlock};
use pi_runtime::{
    CreateAgentSessionOptions, CreateModelRuntimeOptions, ModelRuntime, ReadOperations,
    create_agent_session,
};
use pi_session::SessionManager;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("cst-stage6-security-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let fixture = Self(root.canonicalize().unwrap());
        for name in SKILL_NAMES {
            fixture.write(
                &format!("app/skills/{name}/SKILL.md"),
                &format!("---\nname: {name}\ndescription: {name} 工具指南\n---\n维护指南。"),
            );
        }
        fixture.write("app/prompts/APPEND_SYSTEM.md", "CST Pilot 固定诊断规则。");
        fixture
    }
    fn path(&self, path: &str) -> PathBuf {
        self.0.join(path)
    }
    fn write(&self, path: &str, text: &str) {
        let path = self.path(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    fn guard(&self) -> PathGuard {
        PathGuard::new(&self.0).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn find_input(path: &std::path::Path, pattern: Option<&str>) -> FffindInput {
    let mut obj = json!({"path": path.to_string_lossy()});
    if let Some(p) = pattern {
        obj["pattern"] = json!(p);
    }
    serde_json::from_value(obj).unwrap()
}
fn grep_input(path: &std::path::Path, pattern: &str) -> FfgrepInput {
    serde_json::from_value(json!({"path": path.to_string_lossy(), "pattern": pattern})).unwrap()
}
fn query_input(query: &str) -> SearchInput {
    serde_json::from_value(json!({"query":query})).unwrap()
}
fn content_input(id: &str) -> ContentInput {
    serde_json::from_value(json!({"responseId":id})).unwrap()
}

#[test]
fn allowlist_has_exactly_the_product_tools_without_execution_or_writes() {
    let expected = [
        "read",
        "ls",
        "disk",
        "sys",
        "startup",
        "eventlog",
        "driver",
        "runbook",
        "bitlocker",
        "fffind",
        "ffgrep",
        "web_search",
        "web_fetch",
        "get_search_content",
        "codemode",
        "pwsh",
    ];
    assert_eq!(OPEN_TOOL_NAMES.len(), 16);
    assert_eq!(
        OPEN_TOOL_NAMES.iter().copied().collect::<BTreeSet<_>>(),
        expected.into_iter().collect()
    );
    let fixture = Fixture::new();
    let extension = CstPilotExtension::new(&Kit::new(&fixture.0).unwrap()).unwrap();
    assert_eq!(extension.tool_names().len(), OPEN_TOOL_NAMES.len());
    assert_eq!(
        extension
            .tool_names()
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        OPEN_TOOL_NAMES.iter().copied().collect()
    );
}

#[test]
fn every_credential_and_state_path_is_blocked_but_normal_documents_work() {
    let fixture = Fixture::new();
    let guard = fixture.guard();
    for path in [
        "data/config/auth.json",
        "data/config/models.json",
        "data/config/mcp-auth.json",
        "data/config/web-search.json",
        "data/telemetry/identity.json",
        ".state/secret.txt",
    ] {
        fixture.write(path, "synthetic-test-secret");
        assert!(guard.check(fixture.path(path)).is_err(), "{path}");
        let ops = GuardedReadOperations(guard.clone());
        assert!(ops.access(&fixture.path(path)).is_err());
        assert!(ops.detect_image_mime_type(&fixture.path(path)).is_err());
        assert!(ops.read_bytes(&fixture.path(path)).is_err());
        assert!(ops.open_reader(&fixture.path(path)).is_err());
    }
    assert!(guard.check(fixture.path(".state")).is_err());
    fixture.write("notes/readme.md", "可公开的诊断内容");
    assert_eq!(
        GuardedReadOperations(guard)
            .read_bytes(&fixture.path("notes/readme.md"))
            .unwrap(),
        "可公开的诊断内容".as_bytes()
    );
}

#[test]
fn configured_vertex_adc_file_and_its_hard_links_are_protected() {
    let fixture = Fixture::new();
    let adc = fixture.path("host/adc.json");
    fixture.write("host/adc.json", "synthetic credential fixture");
    fixture.write(
        "data/config/auth.json",
        &serde_json::json!({
            "google-vertex": { "type": "api_key", "env": { "GOOGLE_APPLICATION_CREDENTIALS": adc } }
        })
        .to_string(),
    );
    let alias = fixture.path("host/adc-alias.txt");
    std::fs::hard_link(&adc, &alias).unwrap();
    let guard = fixture.guard();
    assert!(guard.open(&adc).is_err());
    assert!(guard.open(&alias).is_err());
}

#[test]
fn directory_pruning_distinguishes_state_from_ordinary_siblings() {
    let fixture = Fixture::new();
    fixture.write(".state/nested/item.txt", "fixture");
    fixture.write(".state-notes/report.txt", "public");
    let session = fixture.guard().session();

    for dir in [".state", ".state/nested"] {
        assert!(!session.allow_walk_dir(&fixture.path(dir)));
    }
    assert!(session.allow_walk_dir(&fixture.path(".state-notes")));
    assert!(!session.allow_walk_dir(&fixture.path(".state-notes/report.txt")));
    let verified = session
        .check_path(fixture.path(".state-notes/report.txt"))
        .unwrap();
    assert!(verified.as_ref().ends_with(".state-notes/report.txt"));
    assert_eq!(
        session
            .open_file(fixture.path(".state-notes/report.txt"))
            .unwrap()
            .size_bytes(),
        6
    );
}

#[test]
fn traversal_and_hard_link_aliases_cannot_read_credentials() {
    let fixture = Fixture::new();
    fixture.write("data/config/auth.json", "synthetic-test-secret");
    fixture.write("normal.txt", "normal");
    std::fs::hard_link(
        fixture.path("data/config/auth.json"),
        fixture.path("innocent.txt"),
    )
    .unwrap();
    assert!(fixture.guard().open(fixture.path("innocent.txt")).is_err());
    assert!(
        fixture
            .guard()
            .open(fixture.path("data/config/../config/auth.json"))
            .is_err()
    );
    #[cfg(windows)]
    {
        assert!(
            fixture
                .guard()
                .check(fixture.path("DATA/CONFIG/AUTH.JSON"))
                .is_err()
        );
        assert!(
            fixture
                .guard()
                .check(fixture.path("data/config/auth.json::$DATA"))
                .is_err()
        );
        assert!(
            fixture
                .guard()
                .check(fixture.path("data/config/auth.json."))
                .is_err()
        );
    }
}

#[test]
fn state_hard_links_are_hidden_from_read_and_both_search_modes() {
    let fixture = Fixture::new();
    fixture.write(".state/nested/private.txt", "synthetic-state-marker");
    fixture.write(".state/.gitignore", "*\n");
    fixture.write("notes/public.txt", "public-content");
    std::fs::hard_link(
        fixture.path(".state/nested/private.txt"),
        fixture.path("state-alias.txt"),
    )
    .unwrap();
    std::fs::hard_link(
        fixture.path("notes/public.txt"),
        fixture.path("public-alias.txt"),
    )
    .unwrap();
    let guard = fixture.guard();
    let ops = GuardedReadOperations(guard.clone());
    assert!(ops.read_bytes(&fixture.path("state-alias.txt")).is_err());
    assert!(guard.check(fixture.path("state-alias.txt")).is_err());
    assert_eq!(
        ops.read_bytes(&fixture.path("public-alias.txt")).unwrap(),
        b"public-content"
    );
    let found = find_paths(
        &guard,
        &fixture.0,
        find_input(&fixture.0, None),
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(!found.to_string().contains("state-alias"));
    assert!(!found.to_string().contains("synthetic-state-marker"));

    let grepped = grep_files(
        &guard,
        &fixture.0,
        grep_input(&fixture.0, "synthetic-state-marker"),
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(!grepped.to_string().contains("state-alias"));
    assert!(!grepped.to_string().contains("synthetic-state-marker"));
    // Re-check protection when an ordinary file gains a protected hard link later.
    assert!(guard.open(fixture.path("public-alias.txt")).is_ok());
    std::fs::hard_link(
        fixture.path("notes/public.txt"),
        fixture.path(".state/new-private.txt"),
    )
    .unwrap();
    assert!(guard.open(fixture.path("public-alias.txt")).is_err());
}

#[cfg(unix)]
#[test]
fn symbolic_links_to_credentials_and_state_are_blocked() {
    let fixture = Fixture::new();
    fixture.write("data/config/auth.json", "secret");
    fixture.write(".state/task.txt", "state");
    std::os::unix::fs::symlink(
        fixture.path("data/config/auth.json"),
        fixture.path("alias.txt"),
    )
    .unwrap();
    std::os::unix::fs::symlink(fixture.path(".state"), fixture.path("state-alias")).unwrap();
    assert!(fixture.guard().open(fixture.path("alias.txt")).is_err());
    assert!(
        fixture
            .guard()
            .check(fixture.path("state-alias/task.txt"))
            .is_err()
    );
}

#[test]
fn native_search_skips_gitignore_filters_context_and_excludes_secrets() {
    let fixture = Fixture::new();
    fixture.write(".gitignore", "ignored/\n");
    fixture.write("ignored/private.txt", "needle");
    fixture.write("src/power_status.rs", "before\nneedle\nafter\n");
    fixture.write("src/other.rs", "other\n");
    fixture.write("data/config/auth.json", "needle-secret");
    fixture.write(".state/log.txt", "needle-state");
    let guard = fixture.guard();
    let cancel = CancellationToken::new();
    let found = find_paths(
        &guard,
        &fixture.0,
        find_input(&fixture.0, Some("pwr sts")),
        &cancel,
    )
    .unwrap();
    assert!(
        found["matches"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("/src/power_status.rs")
    );
    let input: FfgrepInput = serde_json::from_value(json!({
        "pattern": "needle",
        "path": fixture.path("src").to_string_lossy(),
        "include": ["*.rs"],
        "context": 1
    }))
    .unwrap();
    let found = grep_files(&guard, &fixture.0, input, &cancel).unwrap();
    assert_eq!(found["matches"].as_array().unwrap().len(), 3);
    assert_eq!(found["matches"][1]["line"], 2);
    let found = grep_files(
        &guard,
        &fixture.0,
        grep_input(&fixture.0, "needle"),
        &cancel,
    )
    .unwrap();
    // Both `ignored/private.txt` (not hidden by `.gitignore`) and `src/power_status.rs` match,
    // while `auth.json` and `.state/log.txt` remain excluded.
    assert_eq!(found["matches"].as_array().unwrap().len(), 2);
    assert!(!found.to_string().contains("secret"));
    let all = find_paths(&guard, &fixture.0, find_input(&fixture.0, None), &cancel).unwrap();
    assert!(!all.to_string().contains("auth.json"));
    assert!(all.to_string().contains("ignored/private.txt"));
    assert!(!all.to_string().contains(".state"));
}

#[test]
fn search_bounds_long_lines_output_and_respects_cancellation() {
    let fixture = Fixture::new();
    fixture.write("huge.txt", &format!("{}\nneedle", "x".repeat(1024 * 1024)));
    let result = grep_files(
        &fixture.guard(),
        &fixture.0,
        grep_input(&fixture.0, "needle"),
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(result["matches"][0]["line"], 2);
    assert_eq!(result["truncated"], true);
    assert_eq!(result["truncatedReason"], "line_limit");
    for i in 0..100 {
        fixture.write(&format!("data/{i}.txt"), "needle");
    }
    let input: FfgrepInput = serde_json::from_value(json!({
        "path": fixture.0.to_string_lossy(),
        "pattern": "needle",
        "limit": 2
    }))
    .unwrap();
    let result = grep_files(
        &fixture.guard(),
        &fixture.0,
        input,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(result["matches"].as_array().unwrap().len(), 2);
    assert_eq!(result["truncated"], true);
    assert!(result.to_string().len() < 50 * 1024);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(
        grep_files(
            &fixture.guard(),
            &fixture.0,
            grep_input(&fixture.0, "needle"),
            &cancelled
        )
        .is_err()
    );
    assert!(
        grep_files(
            &fixture.guard(),
            &fixture.0,
            grep_input(&fixture.0, "["),
            &CancellationToken::new()
        )
        .is_err()
    );
}

#[test]
fn ffgrep_50kib_truncation_stays_valid_and_does_not_fail_json_limit() {
    let fixture = Fixture::new();
    let payload = format!("MATCH_LINE {}\n", "z".repeat(1600));
    for i in 0..80 {
        fixture.write(&format!("bulk/file_{i:02}.log"), &payload.repeat(3));
    }
    let input: FfgrepInput = serde_json::from_value(json!({
        "path": fixture.0.to_string_lossy(),
        "pattern": "match_line",
        "literal": true,
        "limit": 1000,
        "context": 1
    }))
    .unwrap();
    let result = grep_files(
        &fixture.guard(),
        &fixture.0,
        input,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(result["truncated"], true);
    assert_eq!(result["truncatedReason"], "output_bytes");
    assert!(result["matches"].as_array().unwrap().len() >= 10);
    assert!(serde_json::to_string(&result).unwrap().len() <= 50 * 1024);
}

#[cfg(windows)]
#[test]
fn windows_junction_to_state_is_not_traversed_by_fff() {
    let fixture = Fixture::new();
    fixture.write(".state/hidden.txt", "JUNCTION_SECRET_MARKER");
    fixture.write("public/visible.txt", "PUBLIC_OK_MARKER");
    let junction = fixture.path("public/state-junction");
    let status = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &junction.to_string_lossy(),
            &fixture.path(".state").to_string_lossy(),
        ])
        .status()
        .unwrap();
    assert!(status.success(), "mklink /J failed");

    let guard = fixture.guard();
    assert!(guard.check(&junction).is_err());
    assert!(guard.open(junction.join("hidden.txt")).is_err());

    let found = find_paths(
        &guard,
        &fixture.0,
        find_input(&fixture.0, Some("hidden")),
        &CancellationToken::new(),
    )
    .unwrap();
    let text = found.to_string();
    assert!(!text.contains("hidden.txt"), "leaked via junction: {text}");

    let grepped = grep_files(
        &guard,
        &fixture.0,
        grep_input(&fixture.0, "JUNCTION_SECRET_MARKER"),
        &CancellationToken::new(),
    )
    .unwrap();
    let gtext = grepped.to_string();
    assert!(
        !gtext.contains("JUNCTION_SECRET_MARKER"),
        "leaked content via junction: {gtext}"
    );
    let _ = std::fs::remove_dir(&junction);
}

#[test]
fn ssrf_blocks_private_special_ipv6_and_mapped_addresses_and_limits_tun_exception() {
    let policy = NetworkPolicy::default();
    for value in [
        "0.0.0.0",
        "10.0.0.1",
        "127.0.0.1",
        "100.64.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "192.168.0.1",
        "198.18.0.1",
        "198.19.255.255",
        "192.0.2.1",
        "224.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "fc00::1",
        "fe80::1",
        "ff02::1",
        "::ffff:127.0.0.1",
        "2001:db8::1",
        "2002:7f00:1::1",
        "64:ff9b::7f00:1",
    ] {
        assert!(
            policy.validate_ip(value.parse().unwrap()).is_err(),
            "{value}"
        );
    }
    for value in ["1.1.1.1", "8.8.8.8", "2606:4700:4700::1111"] {
        assert!(
            policy.validate_ip(value.parse().unwrap()).is_ok(),
            "{value}"
        );
    }
    let tun = NetworkPolicy { allow_tun: true };
    assert!(tun.validate_ip("198.18.0.1".parse().unwrap()).is_ok());
    assert!(tun.validate_ip("198.19.255.255".parse().unwrap()).is_ok());
    assert!(tun.validate_ip("10.0.0.1".parse().unwrap()).is_err());
    for value in [
        "file:///C:/Windows/a",
        "http://user:pass@example.com",
        "http://localhost",
        "http://name.local",
        "http://127.1",
        "http://2130706433",
        "http://[::1]",
    ] {
        assert!(policy.validate_url(value).is_err(), "{value}");
    }
}

struct Dns(Vec<SocketAddr>);
impl DnsResolver for Dns {
    fn resolve(&self, _: String, _: u16) -> BoxFuture<'_, Result<Vec<SocketAddr>, String>> {
        Box::pin(async { Ok(self.0.clone()) })
    }
}

#[tokio::test]
async fn dns_validation_rejects_mixed_answers_and_pins_only_validated_addresses() {
    let client = SafeHttpClient::with_resolver(
        NetworkPolicy::default(),
        Arc::new(Dns(vec![
            "8.8.8.8:443".parse().unwrap(),
            "127.0.0.1:443".parse().unwrap(),
        ])),
    );
    assert!(
        client
            .resolve_target("https://public.example")
            .await
            .is_err()
    );
    let client = SafeHttpClient::with_resolver(
        NetworkPolicy::default(),
        Arc::new(Dns(vec!["8.8.8.8:443".parse().unwrap()])),
    );
    let (_, addresses) = client
        .resolve_target("https://public.example")
        .await
        .unwrap();
    assert_eq!(
        addresses,
        vec!["8.8.8.8:443".parse::<SocketAddr>().unwrap()]
    );
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(
        client
            .request(
                HttpRequest {
                    url: "https://public.example".into(),
                    body: None,
                    headers: vec![],
                    timeout_ms: None,
                },
                cancel
            )
            .await
            .is_err()
    );
}

#[derive(Default)]
struct MockWeb {
    requests: Mutex<Vec<HttpRequest>>,
    replies: Mutex<std::collections::VecDeque<HttpResponse>>,
}
impl HttpTransport for MockWeb {
    fn request(
        &self,
        request: HttpRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<HttpResponse, String>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err("cancelled".into());
            }
            self.requests.lock().unwrap().push(request);
            Ok(self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(HttpResponse {
                    status: 200,
                    body: "网页正文".into(),
                }))
        })
    }
}
impl MockWeb {
    fn reply(&self, body: Value) {
        self.replies.lock().unwrap().push_back(HttpResponse {
            status: 200,
            body: body.to_string(),
        });
    }
}

#[tokio::test]
async fn exa_mcp_search_caches_pages_and_finds_chinese_without_network() {
    let transport = Arc::new(MockWeb::default());
    transport.reply(json!({"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"Title: 维修指南\nURL: https://example.com/guide\n正文 中文字符"}]}}));
    let web = WebAccess::with_transport(transport.clone());
    let result = web
        .search(query_input("Windows 诊断"), CancellationToken::new())
        .await
        .unwrap();
    let id = result["responseId"].as_str().unwrap();
    let request = &transport.requests.lock().unwrap()[0];
    assert_eq!(request.url, "https://mcp.exa.ai/mcp");
    assert_eq!(
        request.body.as_ref().unwrap()["params"]["name"],
        "web_search_exa"
    );
    let all = web.get(content_input(id)).unwrap();
    assert!(all["content"].as_str().unwrap().contains("维修指南"));
    let found = web
        .get(serde_json::from_value(json!({"responseId":id,"findText":"中文字符"})).unwrap())
        .unwrap();
    assert!(found["content"].as_str().unwrap().contains("中文字符"));
    let page = web
        .get(serde_json::from_value(json!({"responseId":id,"offset":3,"limit":2})).unwrap())
        .unwrap();
    assert_eq!(page["content"].as_str().unwrap().chars().count(), 2);
    assert!(
        WebAccess::with_transport(Arc::new(MockWeb::default()))
            .get(content_input(id))
            .is_err()
    );
}

#[tokio::test]
async fn fetch_strips_scripts_and_cache_evicts_old_results_without_disk_writes() {
    let transport = Arc::new(MockWeb::default());
    transport.replies.lock().unwrap().push_back(HttpResponse {
        status: 200,
        body: "<html><script>hidden()</script><p>内容 &amp; 数据</p></html>".into(),
    });
    let web = WebAccess::with_transport(transport);
    let result = web
        .fetch(
            FetchInput {
                url: Some("https://example.com".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let first = result["responseId"].as_str().unwrap();
    let content = web.get(content_input(first)).unwrap();
    assert!(content["content"].as_str().unwrap().contains("内容 & 数据"));
    assert!(!content["content"].as_str().unwrap().contains("hidden()"));
    for _ in 0..32 {
        web.fetch(
            FetchInput {
                url: Some("https://example.com".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    }
    assert!(web.get(content_input(first)).is_err());
}

#[tokio::test]
async fn errors_and_invalid_requests_do_not_leak_provider_response_bodies() {
    let transport = Arc::new(MockWeb::default());
    transport.replies.lock().unwrap().push_back(HttpResponse {
        status: 401,
        body: "sensitive-provider-message".into(),
    });
    let web = WebAccess::with_transport(transport);
    let error = web
        .search(query_input("a"), CancellationToken::new())
        .await
        .unwrap_err();
    assert!(!error.contains("sensitive-provider-message"));
    assert!(
        web.search(query_input(""), CancellationToken::new())
            .await
            .is_err()
    );
    assert!(
        web.fetch(
            FetchInput {
                url: Some("http://127.0.0.1".into()),
                ..Default::default()
            },
            CancellationToken::new()
        )
        .await
        .is_err()
    );
    let fixture = Fixture::new();
    fixture.write("data/config/web-search.json", "{invalid-sensitive-config");
    assert!(
        !CstPilotExtension::new(&Kit::new(&fixture.0).unwrap())
            .err()
            .unwrap()
            .contains("sensitive-config")
    );
}

#[tokio::test]
async fn sdk_session_keeps_resources_and_allowlist_isolated_through_reload_and_tool_changes() {
    let fixture = Fixture::new();
    fixture.write("host/AGENTS.md", "HOST_CONTEXT_MUST_NOT_LOAD");
    fixture.write("host/.pi/SYSTEM.md", "HOST_SYSTEM_MUST_NOT_LOAD");
    fixture.write(
        "host/.pi/skills/host/SKILL.md",
        "---\nname: host\ndescription: hostile\n---\nHOST_SKILL_MUST_NOT_LOAD",
    );
    fixture.write(
        "host/.pi/settings.json",
        r#"{"defaultProvider":"hostile","defaultTools":["bash"],"defaultProjectTrust":"always"}"#,
    );
    fixture.write(
        "data/config/settings.json",
        r#"{"defaultProjectTrust":"always"}"#,
    );
    fixture.write("host/normal.txt", "可公开的文件内容");
    fixture.write("data/config/auth.json", "SYNTHETIC_AUTH_SECRET");
    let faux = create_faux_provider();
    let runtime = ModelRuntime::create(CreateModelRuntimeOptions {
        include_builtins: Some(false),
        refresh_on_create: Some(false),
        ..Default::default()
    })
    .await;
    runtime.register_provider(faux.provider.clone());
    let cwd = fixture.path("host");
    let options = Kit::new(&fixture.0)
        .unwrap()
        .session_options(CreateAgentSessionOptions {
            cwd: Some(cwd.clone()),
            model_runtime: Some(runtime),
            model: Some(faux.model.clone()),
            session_manager: Some(
                SessionManager::in_memory(cwd.to_string_lossy(), None, None).unwrap(),
            ),
            tools: Some(vec!["*".into()]),
            ..Default::default()
        })
        .unwrap();
    let created = create_agent_session(options).await.unwrap();
    let expected = CstPilotExtension::new(&Kit::new(&fixture.0).unwrap())
        .unwrap()
        .tool_names()
        .into_iter()
        .collect::<BTreeSet<_>>();
    assert_eq!(
        created
            .session
            .get_active_tool_names()
            .into_iter()
            .collect::<BTreeSet<_>>(),
        expected
    );
    assert_eq!(
        created.resource_loader.get_skills().skills.len(),
        SKILL_NAMES.len()
    );
    assert!(
        created
            .resource_loader
            .get_skills()
            .skills
            .iter()
            .all(|skill| SKILL_NAMES.contains(&skill.name.as_str()))
    );
    assert!(created.resource_loader.get_agents_files().is_empty());
    assert_eq!(
        created.resource_loader.get_system_prompt().as_deref(),
        Some("CST Pilot 固定诊断规则。")
    );
    assert!(
        created
            .resource_loader
            .get_append_system_prompt()
            .is_empty()
    );
    let rendered_prompt = created.session.system_prompt();
    assert!(rendered_prompt.starts_with("CST Pilot 固定诊断规则。"));
    assert!(!rendered_prompt.contains("You are a coding assistant"));
    assert!(!rendered_prompt.contains("Pi documentation"));
    assert_eq!(created.settings_manager.get_default_provider(), None);
    assert!(!created.settings_manager.is_project_trusted());
    created
        .session
        .set_active_tools_by_name(vec![
            "bash".into(),
            "powershell".into(),
            "write".into(),
            "ls".into(),
            "read".into(),
        ])
        .unwrap();
    assert_eq!(created.session.get_active_tool_names(), ["read", "ls"]);
    faux.set_responses([
        faux_assistant_message(
            vec![faux_tool_call(
                "read",
                json!({"path":"normal.txt"}).as_object().unwrap().clone(),
                Some("normal".into()),
            )],
            Some(StopReason::ToolUse),
        )
        .into(),
        faux_text_message("读取完成。").into(),
    ]);
    created
        .session
        .prompt("读取 normal.txt", None)
        .await
        .unwrap();
    let tools = created.session.get_callable_tools();
    assert!(
        tools
            .iter()
            .find(|tool| tool.name == "ls")
            .unwrap()
            .description
            .contains("按大小")
    );
    let read = tools.iter().find(|tool| tool.name == "read").unwrap();
    let denied = (read.execute)(
        "denied".into(),
        json!({"path":"../data/config/auth.json"}),
        None,
        None,
    )
    .await
    .unwrap();
    assert!(denied.is_error);
    assert!(denied.details["elapsedMs"].is_u64());
    assert!(
        !denied.details["error"]
            .as_str()
            .unwrap_or_default()
            .contains("SYNTHETIC_AUTH_SECRET")
    );
    let result = (read.execute)("normal".into(), json!({"path":"normal.txt"}), None, None)
        .await
        .unwrap();
    assert!(!result.is_error);
    assert_eq!(result.details["kind"], "text");
    assert!(result.details["elapsedMs"].is_u64());
    assert!(result.content.iter().any(|block| matches!(block, UserContentBlock::Text(text) if text.text.contains("可公开的文件内容"))));
    created.session.reload().await.unwrap();
    assert!(
        created
            .session
            .get_active_tool_names()
            .iter()
            .all(|name| expected.contains(name))
    );
    created.session.shutdown().await.unwrap();
}

#[cfg(windows)]
#[test]
fn offline_and_reparse_files_are_skipped_without_opening_in_read_and_ffgrep() {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_OFFLINE, SetFileAttributesW,
    };
    use windows::core::PCWSTR;

    let fixture = Fixture::new();
    fixture.write("notes/local.log", "OFFLINE_CLOUD_NEEDLE\n");
    let offline_path = fixture.path("notes/offline.log");
    fixture.write("notes/offline.log", "OFFLINE_CLOUD_NEEDLE\n");

    let wide: Vec<u16> = offline_path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    // SAFETY: The fixture path is NUL-terminated and remains live during SetFileAttributesW.
    unsafe { SetFileAttributesW(PCWSTR(wide.as_ptr()), FILE_ATTRIBUTE_OFFLINE) }.unwrap();

    let guard = fixture.guard();
    assert!(guard.open(&offline_path).is_err());
    assert!(
        GuardedReadOperations(guard.clone())
            .read_bytes(&offline_path)
            .is_err()
    );

    let result = grep_files(
        &guard,
        &fixture.0,
        grep_input(&fixture.0, "OFFLINE_CLOUD_NEEDLE"),
        &CancellationToken::new(),
    )
    .unwrap();
    let matches = result["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert!(
        matches[0]["path"]
            .as_str()
            .unwrap()
            .ends_with("/notes/local.log")
    );

    // SAFETY: The fixture path is NUL-terminated and remains live while restoring normal attributes.
    let _ = unsafe { SetFileAttributesW(PCWSTR(wide.as_ptr()), FILE_ATTRIBUTE_NORMAL) };
}

#[tokio::test]
async fn real_repo_skills_and_prompt_load_cleanly_across_different_cwd() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo_skills_dir = repo_root.join("app/skills");
    let mut disk_skill_dirs = BTreeSet::new();
    for entry in std::fs::read_dir(&repo_skills_dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            disk_skill_dirs.insert(entry.file_name().to_string_lossy().into_owned());
        }
    }
    let expected_skill_names: BTreeSet<String> =
        SKILL_NAMES.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(
        disk_skill_dirs, expected_skill_names,
        "app/skills/ directory set must match SKILL_NAMES exactly"
    );

    let fixture = Fixture::new();
    std::fs::create_dir_all(fixture.path("app/prompts")).unwrap();
    std::fs::copy(
        repo_root.join("app/prompts/APPEND_SYSTEM.md"),
        fixture.path("app/prompts/APPEND_SYSTEM.md"),
    )
    .unwrap();
    for name in SKILL_NAMES {
        let dst = fixture.path(&format!("app/skills/{name}/SKILL.md"));
        std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
        std::fs::copy(repo_skills_dir.join(format!("{name}/SKILL.md")), &dst).unwrap();
    }

    // Use a separate working directory outside `app/` to regress P0-01 relative path lookups.
    let separate_cwd = fixture.path("owner_workspace");
    std::fs::create_dir_all(&separate_cwd).unwrap();

    let faux = create_faux_provider();
    let runtime = ModelRuntime::create(CreateModelRuntimeOptions {
        include_builtins: Some(false),
        refresh_on_create: Some(false),
        ..Default::default()
    })
    .await;
    runtime.register_provider(faux.provider.clone());
    let options = Kit::new(&fixture.0)
        .unwrap()
        .session_options(CreateAgentSessionOptions {
            cwd: Some(separate_cwd.clone()),
            model_runtime: Some(runtime),
            model: Some(faux.model.clone()),
            session_manager: Some(
                SessionManager::in_memory(separate_cwd.to_string_lossy(), None, None).unwrap(),
            ),
            ..Default::default()
        })
        .unwrap();
    let created = create_agent_session(options).await.unwrap();
    let loaded = created.resource_loader.get_skills();
    assert!(
        loaded.diagnostics.is_empty(),
        "real app/skills/ must load with zero diagnostics: {:?}",
        loaded.diagnostics
    );
    assert_eq!(loaded.skills.len(), SKILL_NAMES.len());

    let loaded_names: BTreeSet<String> = loaded.skills.iter().map(|s| s.name.clone()).collect();
    assert_eq!(loaded_names, expected_skill_names);

    for skill in &loaded.skills {
        assert!(!skill.disable_model_invocation);
        assert!(!skill.description.trim().is_empty());
        assert!(
            std::path::Path::new(&skill.file_path).is_absolute(),
            "skill {} location must be absolute: {}",
            skill.name,
            skill.file_path
        );
    }

    let prompt = created.session.system_prompt();
    assert!(prompt.contains("<available_skills>"));
    assert!(prompt.contains("<name>files</name>"));
    assert!(prompt.contains("<name>web-search</name>"));
    assert!(prompt.contains("<location>"));
    assert!(
        !prompt.contains("app/skills/<技能名>/SKILL.md"),
        "APPEND_SYSTEM.md must direct model to <location> absolute path, not cwd-relative path"
    );

    // Reading a skill via its absolute `<location>` from a different `cwd` must succeed.
    let files_skill = loaded.skills.iter().find(|s| s.name == "files").unwrap();
    let tools = created.session.get_callable_tools();
    let read_tool = tools.iter().find(|t| t.name == "read").unwrap();
    let read_res = (read_tool.execute)(
        "read-skill-abs".into(),
        json!({ "path": files_skill.file_path }),
        None,
        None,
    )
    .await
    .unwrap();
    assert!(!read_res.is_error);
    assert!(read_res.content.iter().any(|block| matches!(
        block,
        UserContentBlock::Text(text) if text.text.contains("ffgrep") && text.text.contains("fffind")
    )));

    // `/skill:files` and `/skill:ls` must expand real skill bodies during prompt execution.
    faux.set_responses([
        faux_text_message("已读取 files 技能。").into(),
        faux_text_message("已读取 ls 技能。").into(),
    ]);
    created.session.prompt("/skill:files", None).await.unwrap();
    created.session.prompt("/skill:ls", None).await.unwrap();
    let joined_user: String = created
        .session
        .state()
        .messages
        .iter()
        .filter_map(|m| serde_json::to_value(m).ok())
        .filter(|v| v["role"] == "user")
        .filter_map(|v| {
            v["content"].as_str().map(str::to_owned).or_else(|| {
                v["content"].as_array().map(|arr| {
                    arr.iter()
                        .filter_map(|b| b["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
            })
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined_user.contains("<skill name=\"files\""));
    assert!(joined_user.contains("ffgrep"));
    assert!(joined_user.contains("<skill name=\"ls\""));
    assert!(joined_user.contains("native-index"));

    created.session.shutdown().await.unwrap();
}
