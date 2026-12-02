use std::collections::BTreeMap;
use std::sync::Arc;

use cst_client::{
    ClientSnapshot, ComposerDraft, OutboxItem, OutboxItemState, SessionViewSnapshot, ThemeModeDto,
};
use cst_tui::{
    ALL_THINKING_LEVELS, BRANDING_FREEZE_AT_SECS, BrandingHeaderInput, FontCommandArg,
    ParsedSlashCommand, ResolvedTuiTheme, TUI_SLASH_CATALOG, TuiAction, TuiEditor, TuiEngine,
    TuiKey, TuiPalette, TuiRenderContext, TuiScrollMode, TuiSecretBuffer, filter_slash_commands,
    parse_slash_command, render_branding_header, render_markdown_lines,
};
use serde_json::json;
use unicode_width::UnicodeWidthStr;

fn make_render_ctx<'a>(
    snapshot: &'a ClientSnapshot,
    active_session: Option<&'a SessionViewSnapshot>,
    active_session_id: Option<&'a str>,
    draft: &'a ComposerDraft,
    outbox_items: &'a [OutboxItem],
    theme: ResolvedTuiTheme,
) -> TuiRenderContext<'a> {
    TuiRenderContext {
        snapshot,
        active_session,
        active_session_id,
        draft,
        outbox_items,
        cwd: "E:\\cst-pilot",
        resolved_theme: theme,
        font_size: 14,
        animations_frozen: true,
        focused: true,
        cursor_blink_on: true,
    }
}

#[test]
fn branding_header_adapts_across_three_width_tiers_and_both_themes() {
    let input = BrandingHeaderInput {
        version: "0.7.0",
        model_label: "cstoa/deepseek-flash",
        thinking_label: "high effort",
        cwd: "E:\\cst-pilot",
        elapsed_secs: None,
    };
    for mode in [ResolvedTuiTheme::Dark, ResolvedTuiTheme::Light] {
        let palette = TuiPalette::for_mode(mode);

        // Wide: full CST-PILOT 76x6 art + right Commands panel
        let wide = render_branding_header(120, &input, palette);
        let wide_text: String = wide
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(wide_text.contains("Welcome"));
        assert!(wide_text.contains("Commands"));
        assert!(wide_text.contains("用心服务，真诚为您"));
        for l in &wide {
            assert!(
                l.to_string().width() <= 120,
                "wide branding overflowed 120 cols"
            );
        }

        // Medium: PILOT short art
        let med = render_branding_header(60, &input, palette);
        for l in &med {
            assert!(
                l.to_string().width() <= 60,
                "medium branding overflowed 60 cols"
            );
        }

        // Narrow: plain text CST-PILOT
        let narrow = render_branding_header(30, &input, palette);
        let narrow_text: String = narrow
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(narrow_text.contains("CST-PILOT"));
        for l in &narrow {
            assert!(
                l.to_string().width() <= 30,
                "narrow branding overflowed 30 cols"
            );
        }

        // Animation past 21s freezes identically to elapsed_secs = None
        let frozen_past = BrandingHeaderInput {
            elapsed_secs: Some(BRANDING_FREEZE_AT_SECS + 2.0),
            ..input.clone()
        };
        assert_eq!(
            render_branding_header(100, &frozen_past, palette),
            render_branding_header(100, &input, palette)
        );
    }
}

#[test]
fn markdown_cjk_wrapping_and_tables_never_overflow_viewport_width() {
    let md = "# C 盘空间分析报告\n\n\
        1. `C:\\hiberfil.sys` 占用 **25.4 GB**，可通过管理员命令行关闭休眠释放。\n\
        2. 表格测试：\n\n\
        | 路径 | 占用空间 | 建议动作 |\n\
        |---|---|---|\n\
        | C:\\Windows\\Temp | 18.2 GB | 安全清理临时缓存目录 |\n\
        | C:\\Users\\Tim2354\\AppData | 64.8 GB | 核对应用本地数据后再清理 |\n\n\
        ```powershell\n\
        # 关闭休眠释放 C 盘\n\
        powercfg /h off\n\
        ```\n";

    let palette = TuiPalette::dark();
    for cols in [40usize, 60, 80, 120] {
        let lines = render_markdown_lines(md, cols, palette);
        assert!(!lines.is_empty());
        let has_copy = lines.iter().any(|l| l.copy_tag.is_some());
        assert!(has_copy, "code block must expose [Copy] hit tag");
        for l in &lines {
            let rendered = l.line.to_string();
            assert!(
                rendered.width() <= cols,
                "markdown line overflowed {cols} cols: width={} line={rendered:?}",
                rendered.width()
            );
        }
    }
}

#[test]
fn slash_command_catalog_and_parser_cover_all_commands_skills_and_7_thinking_levels() {
    assert_eq!(ALL_THINKING_LEVELS.len(), 7);
    assert!(ALL_THINKING_LEVELS.contains(&"xhigh"));
    // 18 commands + 10 skills = 28 total entries
    assert_eq!(TUI_SLASH_CATALOG.len(), 28);
    assert!(
        filter_slash_commands("/skill:files")
            .iter()
            .any(|s| s.command == "/skill:files")
    );
    assert!(
        filter_slash_commands("/skill:web")
            .iter()
            .any(|s| s.command == "/skill:web-search")
    );

    assert_eq!(
        parse_slash_command("/thinking xhigh"),
        Some(ParsedSlashCommand::Thinking(Some("xhigh".to_owned())))
    );
    assert_eq!(
        parse_slash_command("/theme dark"),
        Some(ParsedSlashCommand::Theme(Some(ThemeModeDto::Dark)))
    );
    assert_eq!(
        parse_slash_command("/font 18"),
        Some(ParsedSlashCommand::Font(FontCommandArg::Set(18)))
    );
    assert_eq!(
        parse_slash_command("/font 99"),
        Some(ParsedSlashCommand::Font(FontCommandArg::Invalid(
            "99".to_owned()
        )))
    );
    assert_eq!(
        parse_slash_command("/clear-images"),
        Some(ParsedSlashCommand::ClearImages)
    );
    assert_eq!(
        parse_slash_command("/skill:disk 检查 C 盘"),
        Some(ParsedSlashCommand::Skill {
            name: "disk".to_owned(),
            rest: "检查 C 盘".to_owned(),
        })
    );
}

#[test]
fn editor_ime_preedit_and_draft_roundtrip_preserve_inline_file_refs_and_caret() {
    let mut ed = TuiEditor::new();
    ed.insert_str("查看 @data/logs/app.log 报错");
    assert_eq!(
        ed.cursor_char_offset(),
        "查看 @data/logs/app.log 报错".chars().count()
    );

    ed.set_preedit("zhongwen".to_owned(), 4);
    assert!(ed.is_composing());
    let (wrapped, (cx, _cy)) = ed.layout_wrapped(40);
    assert!(wrapped.iter().any(|l| l.preedit_cols.is_some()));
    assert!(cx < 40);

    ed.commit_preedit("中文");
    assert!(!ed.is_composing());
    assert!(ed.text().contains("@data/logs/app.log"));
    assert!(ed.text().ends_with("中文"));

    let mut draft = ComposerDraft::default();
    ed.write_to_draft(&mut draft);
    assert_eq!(draft.text, ed.text());
    assert_eq!(draft.cursor_char_offset, ed.cursor_char_offset());

    let mut ed2 = TuiEditor::new();
    ed2.sync_from_draft(&draft, 7);
    assert_eq!(ed2.text(), ed.text());
    assert_eq!(ed2.cursor_char_offset(), ed.cursor_char_offset());
    assert_eq!(ed2.last_synced_edit_rev, 7);
}

#[test]
fn bitlocker_secret_buffer_zeroizes_and_never_leaks_plaintext_into_ratatui_buffer() {
    let mut secret = TuiSecretBuffer::new("req-bl-1");
    let raw_48 = "123456234567345678456789567890678901789012890123";
    assert!(secret.try_paste_str(raw_48));
    assert_eq!(secret.len(), 55);
    assert!(secret.is_tail_zeroed());
    let masked = secret.masked_display();
    assert!(!masked.contains('1') && !masked.contains('9'));
    assert!(masked.contains('•') && masked.contains('-'));

    let mut engine = TuiEngine::new(100, 30);
    engine.secret_buffer = Some(secret);
    engine.secret_focused = true;

    let snap = ClientSnapshot::default();
    let session = SessionViewSnapshot {
        id: "s1".to_owned(),
        cwd: None,
        revision: 1,
        event_cursor: None,
        leaf_id: Some("e1".to_owned()),
        running: false,
        compacting: false,
        messages: Arc::new(vec![json!({
            "role": "assistant",
            "content": [{"type": "toolCall", "id": "call-bl-1", "name": "bitlocker", "arguments": {"scope": "unlock"}}]
        })]),
        entries: Arc::new(vec![]),
        context_usage: None,
        usage: None,
        queue: None,
        ui: None,
        bitlocker: Some(json!({
            "requests": [{
                "requestId": "req-bl-1",
                "toolCallId": "call-bl-1",
                "kind": "password",
                "expiresAt": u64::MAX,
                "targets": [{"drive": "D:", "keyProtectors": [{"type": 3, "id": "{PROT-1}"}]}]
            }]
        })),
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::new()),
        active_turn_started_ms: None,
        estimated_bytes: 0,
    };
    let draft = ComposerDraft::default();
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s1"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(100, 30, &ctx);

    let buf = engine.buffer();
    let mut all_text = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            all_text.push_str(buf[(x, y)].symbol());
        }
        all_text.push('\n');
    }
    assert!(all_text.contains("••••••-••••••"));
    assert!(!all_text.contains("123456"));
    assert!(!all_text.contains("890123"));

    engine.zeroize_secret_input();
    assert!(engine.secret_buffer.is_none());
    assert!(!engine.secret_focused);
}

#[test]
fn engine_preserves_scroll_anchor_on_resize_and_renders_outbox_uncertain_and_home_pending() {
    let mut engine = TuiEngine::new(100, 24);
    let snap = ClientSnapshot::default();
    let mut msgs = Vec::new();
    for i in 0..15 {
        msgs.push(json!({
            "role": "user",
            "content": format!("第 {i} 轮排查问题：系统磁盘 I/O 偏高怎么检查？")
        }));
        msgs.push(json!({
            "role": "assistant",
            "content": [{"type": "text", "text": format!("第 {i} 轮结论：先检查 sys(io) 与事件日志，确认是否存在慢盘或驱动重传。")}]
        }));
    }
    let session = SessionViewSnapshot {
        id: "s-scroll".to_owned(),
        cwd: None,
        revision: 2,
        event_cursor: None,
        leaf_id: Some("leaf-1".to_owned()),
        running: false,
        compacting: false,
        messages: Arc::new(msgs),
        entries: Arc::new(vec![]),
        context_usage: Some(json!({"tokens": 18000, "contextWindow": 1000000})),
        usage: Some(json!({"tokens": {"input": 18000, "output": 1400}, "cacheHitRate": 0.92})),
        queue: None,
        ui: None,
        bitlocker: None,
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::new()),
        active_turn_started_ms: None,
        estimated_bytes: 0,
    };

    let draft = ComposerDraft::default();
    let mut uncertain = OutboxItem::from_draft(
        Some("s-scroll".to_owned()),
        &ComposerDraft {
            text: "断连前发出的消息".to_owned(),
            ..Default::default()
        },
        1,
    )
    .expect("construct outbox item");
    uncertain.state = OutboxItemState::Uncertain {
        message: "连接中断".to_owned(),
    };
    let outbox = vec![uncertain];

    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-scroll"),
        &draft,
        &outbox,
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(100, 24, &ctx);
    assert_eq!(engine.scroll_mode, TuiScrollMode::FollowBottom);

    // Uncertain outbox item should display retry-verify prompt
    let mut screen_bottom = String::new();
    let buf = engine.buffer();
    for y in 0..buf.area.height {
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            if !sym.is_empty() {
                screen_bottom.push_str(sym);
                let w = unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                x = x.saturating_add(w);
            } else {
                x = x.saturating_add(1);
            }
        }
        screen_bottom.push('\n');
    }
    assert!(
        screen_bottom.contains("[重试核对]"),
        "expected uncertain retry prompt in buffer:\n{screen_bottom}"
    );

    // Scroll up into history -> enters Pinned anchor mode and survives width resize
    engine.scroll_lines(-25);
    assert!(matches!(engine.scroll_mode, TuiScrollMode::Pinned(_)));
    let anchor_before = engine.scroll_mode.clone();

    engine.resize_and_render(64, 20, &ctx);
    assert_eq!(engine.scroll_mode, anchor_before);

    // Font command returns expected action
    let actions = engine.handle_key(
        TuiKey::FontIncrease,
        &snap,
        Some(&session),
        Some("s-scroll"),
        false,
        14,
    );
    assert!(matches!(
        actions.as_slice(),
        [TuiAction::UpdateFontSize(15)]
    ));
}

#[test]
fn model_and_resume_popups_at_four_rows_do_not_panic_or_pass_clicks_through() {
    for command in ["/model", "/resume"] {
        let snapshot = ClientSnapshot::default();
        let draft = ComposerDraft::default();
        let context = make_render_ctx(&snapshot, None, None, &draft, &[], ResolvedTuiTheme::Dark);
        let mut engine = TuiEngine::new(40, 9);
        engine.resize_and_render(40, 9, &context);
        engine
            .editor
            .set_text_and_cursor_char(command.to_owned(), command.len());
        engine.handle_key(TuiKey::Enter, &snapshot, None, None, false, 14);
        assert!(engine.popup.is_some());
        engine.resize_and_render(40, 9, &context);
        assert!(engine.mouse_down(0, 1).is_empty());
        assert!(engine.release_mouse(Some((0, 1))).is_empty());
        assert!(engine.selection.is_none());

        engine.resize_and_render(40, 8, &context);
        assert!(matches!(
            engine
                .handle_key(TuiKey::Enter, &snapshot, None, None, false, 14)
                .as_slice(),
            [TuiAction::ShowNotice(_)]
        ));
        assert!(engine.popup.is_some());
    }
}

#[test]
fn gui_compact_chip_handoff_and_home_draft_model_thinking_popup_stay_in_sync() {
    use cst_client::{InlineToken, ModelChoiceDto, ModelsSnapshot};

    // 1. GUI `/compact` command chip synced into TUI triggers `CompactSession` on Enter (instead of regular message send)
    let mut engine = TuiEngine::new(80, 24);
    let mut draft = ComposerDraft {
        text: "保留关键错误码".to_owned(),
        cursor_char_offset: 7,
        tokens: vec![InlineToken::Command {
            raw: "/compact".to_owned(),
            name: "/compact".to_owned(),
        }],
        ..Default::default()
    };
    engine.editor.sync_from_draft(&draft, 1);
    assert!(engine.editor.has_compact_token());
    let snap = ClientSnapshot::default();
    let actions = engine.handle_key(TuiKey::Enter, &snap, None, Some("s-1"), false, 14);
    assert!(matches!(
        actions.as_slice(),
        [
            TuiAction::DraftMutated,
            TuiAction::CompactSession {
                session_id,
                instructions: Some(inst),
            }
        ] if session_id == "s-1" && inst == "保留关键错误码"
    ));
    engine.editor.write_to_draft(&mut draft);
    assert!(draft.tokens.is_empty() && draft.text.is_empty());

    // 2. Home non-default draft model determines `/thinking` no-arg popup options
    let default_m = ModelChoiceDto {
        provider: "cstoa".into(),
        id: "deepseek-flash".into(),
        name: "DeepSeek Flash".into(),
        provider_name: None,
        reasoning: false,
        credential_ready: true,
        catalog_present: true,
        input: vec!["text".into()],
        thinking_levels: vec!["off".into()],
        thinking_level: Some("off".into()),
        context_window: Some(128_000),
        max_tokens: Some(8192),
    };
    let custom_m = ModelChoiceDto {
        provider: "openai".into(),
        id: "gpt-reasoning".into(),
        name: "GPT Reasoning".into(),
        provider_name: None,
        reasoning: true,
        credential_ready: true,
        catalog_present: true,
        input: vec!["text".into(), "image".into()],
        thinking_levels: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
        thinking_level: Some("high".into()),
        context_window: Some(200_000),
        max_tokens: Some(16_384),
    };
    let mut snap_with_models = ClientSnapshot::default();
    snap_with_models.models = Some(Arc::new(ModelsSnapshot {
        models: vec![default_m.clone(), custom_m.clone()],
        catalog: vec![default_m.clone(), custom_m],
        default_model: Some(default_m),
        ..Default::default()
    }));
    let home_draft = ComposerDraft {
        selected_provider: Some("openai".into()),
        selected_model_id: Some("gpt-reasoning".into()),
        ..Default::default()
    };
    engine.editor.sync_from_draft(&home_draft, 2);
    engine
        .editor
        .set_text_and_cursor_char("/thinking".to_owned(), 9);
    engine.handle_key(TuiKey::Enter, &snap_with_models, None, None, false, 14);
    assert!(matches!(
        &engine.popup,
        Some(cst_tui::TuiPopup::SelectThinking { levels, .. })
            if levels == &vec!["low".to_owned(), "medium".to_owned(), "high".to_owned(), "xhigh".to_owned()]
    ));
}

#[test]
fn all_special_and_batch_tools_render_and_expand_without_utf8_panic() {
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let mut engine = TuiEngine::new(120, 36);

    let assistant_batch = json!({
        "id": "asst-batch",
        "role": "assistant",
        "content": [
            {"type": "text", "text": "好，我把诊断类工具全部跑一遍。"},
            {"type": "toolCall", "id": "tc-sys-ov", "name": "sys", "arguments": {"scope": "overview"}},
            {"type": "toolCall", "id": "tc-sys-proc", "name": "sys", "arguments": {"scope": "proc", "top": 10}},
            {"type": "toolCall", "id": "tc-disk", "name": "disk", "arguments": {"scope": "info"}},
            {"type": "toolCall", "id": "tc-drv", "name": "driver", "arguments": {"scope": "problem"}},
            {"type": "toolCall", "id": "tc-evt", "name": "eventlog", "arguments": {"scope": "recent"}},
            {"type": "toolCall", "id": "tc-ws", "name": "web_search", "arguments": {"queries": ["Windows 0xc0000409 排查"]}},
            {"type": "toolCall", "id": "tc-rb", "name": "runbook", "arguments": {"title": "修复方案"}},
            {"type": "toolCall", "id": "tc-bl", "name": "bitlocker", "arguments": {"scope": "status"}},
            {"type": "toolCall", "id": "tc-ls", "name": "ls", "arguments": {"path": "C:\\Users"}}
        ]
    });

    // 1. Streaming state before toolResults arrive
    let streaming_session = SessionViewSnapshot {
        id: "s-all-tools".to_owned(),
        cwd: Some(r"E:\Learning\Programming\cst-pilot".to_owned()),
        revision: 1,
        event_cursor: None,
        leaf_id: Some("u-1".to_owned()),
        running: true,
        compacting: false,
        messages: Arc::new(vec![json!({"role": "user", "content": "所有工具都用一遍"})]),
        entries: Arc::new(vec![]),
        context_usage: None,
        usage: None,
        queue: None,
        ui: None,
        bitlocker: None,
        streaming_assistant: Some(assistant_batch.clone()),
        active_tools: Arc::new(BTreeMap::new()),
        active_turn_started_ms: Some(1_000),
        estimated_bytes: 0,
    };
    for width in [20u16, 40, 80, 120, 160] {
        let ctx = make_render_ctx(
            &snap,
            Some(&streaming_session),
            Some("s-all-tools"),
            &draft,
            &[],
            ResolvedTuiTheme::Dark,
        );
        engine.resize_and_render(width, 32, &ctx);
    }

    // 2. Completed toolResults for special & normal tools (exercises SysOverview multi-byte header, Runbook, WebSearch, BitLocker, normal fold groups)
    let msgs = vec![
        json!({"role": "user", "content": "所有工具都用一遍"}),
        assistant_batch,
        json!({
            "role": "toolResult",
            "toolCallId": "tc-sys-ov",
            "toolName": "sys",
            "isError": false,
            "content": [{"type": "text", "text": "ok"}],
            "details": {
                "scope": "overview",
                "os": {"caption": "Microsoft Windows 11 专业版", "version": "10.0.26100", "uptimeSeconds": 86400},
                "system": {"manufacturer": "ASUS", "model": "ROG Strix"},
                "cpu": {"name": "AMD Ryzen 9", "loadPercent": 24.5},
                "memory": {"usedBytes": 17179869184u64, "totalBytes": 34359738368u64, "usedPercent": 50.0}
            }
        }),
        json!({
            "role": "toolResult",
            "toolCallId": "tc-sys-proc",
            "toolName": "sys",
            "isError": false,
            "content": [{"type": "text", "text": "proc ok"}],
            "details": {"scope": "proc", "elapsedMs": 12, "processes": [{"pid": 4, "name": "System", "cpuPercent": 1.2, "workingSetBytes": 1048576}]}
        }),
        json!({
            "role": "toolResult",
            "toolCallId": "tc-disk",
            "toolName": "disk",
            "isError": false,
            "content": [{"type": "text", "text": "disk ok"}],
            "details": {"scope": "info", "elapsedMs": 18, "disks": [{"number": 0, "model": "Samsung 990 PRO", "busType": "NVMe", "sizeBytes": 1000204886016u64}]}
        }),
        json!({
            "role": "toolResult",
            "toolCallId": "tc-drv",
            "toolName": "driver",
            "isError": false,
            "content": [{"type": "text", "text": "driver ok"}],
            "details": {"scope": "problem", "elapsedMs": 9, "devices": []}
        }),
        json!({
            "role": "toolResult",
            "toolCallId": "tc-evt",
            "toolName": "eventlog",
            "isError": false,
            "content": [{"type": "text", "text": "evt ok"}],
            "details": {"scope": "recent", "elapsedMs": 22, "events": [{"timeCreated": "2026-12-02T20:20:00+08:00", "provider": "Application Error", "id": 1000, "level": "Error", "message": "崩溃记录"}]}
        }),
        json!({
            "role": "toolResult",
            "toolCallId": "tc-ws",
            "toolName": "web_search",
            "isError": false,
            "content": [{"type": "text", "text": "search ok"}],
            "details": {"provider": "exa", "queries": ["Windows 0xc0000409 排查"], "results": [{"title": "排查指南", "url": "https://example.com"}]}
        }),
        json!({
            "role": "toolResult",
            "toolCallId": "tc-rb",
            "toolName": "runbook",
            "isError": false,
            "content": [{"type": "text", "text": "runbook ok"}],
            "details": {
                "title": "网络与系统修复命令",
                "level": "safe",
                "summary": "只读核验命令",
                "commands": [{"shell": "powershell", "admin": false, "summary": "查看路由", "command": "Get-NetRoute"}],
                "delivery": {"name": "001-check.txt", "file": "artifacts/2026-12-02/001-check.txt"}
            }
        }),
        json!({
            "role": "toolResult",
            "toolCallId": "tc-bl",
            "toolName": "bitlocker",
            "isError": false,
            "content": [{"type": "text", "text": "bitlocker ok"}],
            "details": {"scope": "status", "volumes": [{"drive": "C:", "conversionStatus": "FullyDecrypted", "lockStatus": "Unlocked"}]}
        }),
        json!({
            "role": "toolResult",
            "toolCallId": "tc-ls",
            "toolName": "ls",
            "isError": true,
            "content": [{"type": "text", "text": "拒绝访问受保护目录"}]
        }),
    ];

    let full_session = SessionViewSnapshot {
        id: "s-all-tools".to_owned(),
        cwd: Some(r"E:\Learning\Programming\cst-pilot".to_owned()),
        revision: 2,
        event_cursor: None,
        leaf_id: Some("asst-batch".to_owned()),
        running: false,
        compacting: false,
        messages: Arc::new(msgs),
        entries: Arc::new(vec![]),
        context_usage: None,
        usage: None,
        queue: None,
        ui: None,
        bitlocker: None,
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::new()),
        active_turn_started_ms: None,
        estimated_bytes: 0,
    };

    for width in [20u16, 40, 80, 120, 160] {
        for theme in [ResolvedTuiTheme::Light, ResolvedTuiTheme::Dark] {
            let ctx = make_render_ctx(
                &snap,
                Some(&full_session),
                Some("s-all-tools"),
                &draft,
                &[],
                theme,
            );
            engine.resize_and_render(width, 40, &ctx);
        }
    }

    // Expand all folds via keyboard F6 (`BrowseAction`) + Enter and re-verify across widths
    let ctx = make_render_ctx(
        &snap,
        Some(&full_session),
        Some("s-all-tools"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    for _pass in 0..2 {
        engine.resize_and_render(120, 40, &ctx);
        for _ in 0..10 {
            engine.handle_key(
                TuiKey::BrowseAction { reverse: false },
                &snap,
                Some(&full_session),
                Some("s-all-tools"),
                false,
                14,
            );
            let _ = engine.handle_key(
                TuiKey::Enter,
                &snap,
                Some(&full_session),
                Some("s-all-tools"),
                false,
                14,
            );
        }
        for width in [20u16, 40, 80, 120] {
            engine.resize_and_render(width, 40, &ctx);
        }
    }
}
