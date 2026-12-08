use std::collections::BTreeMap;
use std::sync::Arc;

use cst_client::{
    ClientSnapshot, ComposerDraft, OutboxItem, OutboxItemState, SessionViewSnapshot, ThemeModeDto,
};
use cst_tui::{
    ALL_THINKING_LEVELS, BRANDING_FREEZE_AT_SECS, BrandingHeaderInput, FontCommandArg,
    ParsedSlashCommand, ResolvedTuiTheme, Rgb, StatusBarData, TUI_SLASH_CATALOG, TuiAction,
    TuiEditor, TuiEngine, TuiKey, TuiPalette, TuiPopup, TuiRenderContext, TuiScrollMode,
    TuiSecretBuffer, filter_slash_commands, parse_slash_command, render_branding_header,
    render_markdown_lines, render_status_bar,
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
    // 18 commands + 11 skills = 29 total entries
    assert_eq!(TUI_SLASH_CATALOG.len(), 29);
    assert!(
        filter_slash_commands("/skill:codemode")
            .iter()
            .any(|s| s.command == "/skill:codemode")
    );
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
fn editor_select_all_collapses_on_pointer_and_vertical_moves_and_ime_replaces_selection() {
    let mut editor = TuiEditor::new();
    editor.insert_str("甲😀乙");
    assert!(editor.select_all());
    assert_eq!(editor.selected_utf16_range(), 0..4);
    assert_eq!(editor.text_for_utf16_range(0..4).0, "甲😀乙");
    assert!(editor.click_visual_caret(20, 0, 2));
    editor.insert_str("新");
    assert_eq!(editor.text(), "甲新😀乙");
    editor.select_all();
    editor.move_visual_row(20, true);
    assert!(!editor.is_all_selected());
    editor.select_all();
    editor.mark_utf16(None, "拼", Some(1..1));
    assert_eq!(editor.virtual_text(), "拼");
    assert_eq!(editor.selected_utf16_range(), 1..1);
    assert!(editor.replace_ime_text(None, "替换"));
    editor.insert_str("后续");
    assert_eq!(editor.text(), "替换后续");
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
    let session = SessionViewSnapshot {
        id: "s1".to_owned(),
        cwd: None,
        revision: 1,
        event_cursor: None,
        leaf_id: Some("e1".to_owned()),
        running: false,
        compacting: false,
        auto_retry: None,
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
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
        estimated_bytes: 0,
    };
    let mut snap = ClientSnapshot::default();
    Arc::make_mut(&mut snap.loaded_sessions).insert("s1".into(), Arc::new(session.clone()));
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
    engine.handle_key(TuiKey::Tab, &snap, Some(&session), Some("s1"), false, 16);
    assert!(engine.is_secret_input_active());
    engine.handle_paste_text(raw_48, &snap, Some("s1"));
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

    for y in 0..30 {
        assert!(engine.mouse_down(12, y).is_empty());
        assert!(engine.release_mouse(Some((12, y))).is_empty());
    }
    assert_eq!(engine.secret_buffer.as_ref().unwrap().len(), 55);
    assert!(engine.selection.is_none());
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
        auto_retry: None,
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
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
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
    let mut recovered = OutboxItem::from_draft(
        Some("s-scroll".into()),
        &ComposerDraft {
            text: "已从队列取回的消息".into(),
            ..Default::default()
        },
        2,
    )
    .unwrap();
    recovered.state = OutboxItemState::Recovered;
    let recovered_id = recovered.client_message_id.clone();
    let outbox = vec![uncertain, recovered];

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
        !screen_bottom.contains("[重试核对]"),
        "uncertain outbox items must not render retry prompts in TUI:\n{screen_bottom}"
    );
    assert!(screen_bottom.contains("已取回，待恢复"));
    assert!(engine.hit_regions().iter().any(|hit| matches!(&hit.action, cst_tui::HitAction::OutboxEdit { client_message_id, .. } if client_message_id == &recovered_id)));
    assert!(engine.hit_regions().iter().any(|hit| matches!(&hit.action, cst_tui::HitAction::OutboxRemove { client_message_id, .. } if client_message_id == &recovered_id)));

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
        let mut engine = TuiEngine::new(40, 8);
        engine.resize_and_render(40, 8, &context);
        engine
            .editor
            .set_text_and_cursor_char(command.to_owned(), command.len());
        engine.handle_key(TuiKey::Enter, &snapshot, None, None, false, 14);
        assert!(engine.popup.is_some());
        engine.resize_and_render(40, 8, &context);
        assert_eq!(engine.conv_rect().height, 4);
        assert!(engine.mouse_down(0, 1).is_empty());
        assert!(engine.release_mouse(Some((0, 1))).is_empty());
        assert!(engine.selection.is_none());

        // Growing composer to 2 lines shrinks conv_rect to 3 rows (< 4) -> blocks confirmation with notice
        engine.editor.set_text_and_cursor_char("a\nb".to_owned(), 3);
        engine.resize_and_render(40, 8, &context);
        assert_eq!(engine.conv_rect().height, 3);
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
        auto_retry: None,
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
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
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
        auto_retry: None,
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
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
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

fn buffer_to_text(engine: &TuiEngine) -> String {
    let buf = engine.buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            if !sym.is_empty() {
                out.push_str(sym);
                let w = unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                x = x.saturating_add(w);
            } else {
                x = x.saturating_add(1);
            }
        }
        out.push('\n');
    }
    out
}

#[test]
fn markdown_pi_tui_headings_bordered_tables_and_borderless_code_pipes() {
    let md = "# 主标题\n\n## 二级标题\n\n### 三级标题\n\n\
        > 连续引用块正文\n\n\
        - 列表项一\n\
        - [x] 已完成项\n\
        - [ ] 待完成项\n\n\
        | 路径 | 建议 |\n\
        |---|---|\n\
        | C:\\\\hiberfil.sys | 执行 `dir \\| sort` 核查 |\n\n\
        ```powershell\n\
        Get-ChildItem C:\\ -Recurse | Sort-Object Length -Desc\n\
        ```\n";

    let palette = TuiPalette::dark();
    let lines = render_markdown_lines(md, 80, palette);
    assert!(
        lines
            .iter()
            .any(|l| l.heading_level == Some(1) && !l.line.to_string().contains('#'))
    );
    assert!(
        lines
            .iter()
            .any(|l| l.heading_level == Some(2) && !l.line.to_string().contains('#'))
    );
    assert!(
        lines
            .iter()
            .any(|l| l.heading_level == Some(3) && !l.line.to_string().contains('#'))
    );
    assert!(lines.iter().any(|l| l.quote_rail_col == Some(0)));

    let all: String = lines
        .iter()
        .map(|l| l.line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all.contains("- [x] "));
    assert!(all.contains("- [ ] "));
    assert!(all.contains('┌') && all.contains('└') && all.contains('┼'));
    assert!(all.contains("dir | sort"));
    assert!(all.contains("```powershell"));
    assert!(
        !all.contains("╭"),
        "code block must be borderless (no rounded box)"
    );

    // Pipe `|` in `$status-warning`, `-Recurse` in `$text-secondary`, `C:\` in `$status-success`
    let has_warning_pipe = lines.iter().any(|l| {
        l.line.spans.iter().any(|s| {
            s.content.as_ref() == "|" && s.style.fg == Some(palette.status_warning.to_ratatui())
        })
    });
    assert!(has_warning_pipe, "code pipe `|` must use $status-warning");
    let has_secondary_flag = lines.iter().any(|l| {
        l.line.spans.iter().any(|s| {
            s.content.as_ref() == "-Recurse"
                && s.style.fg == Some(palette.text_secondary.to_ratatui())
        })
    });
    assert!(
        has_secondary_flag,
        "shell flags like `-Recurse` must use $text-secondary"
    );
    let has_success_path = lines.iter().any(|l| {
        l.line.spans.iter().any(|s| {
            s.content.as_ref() == "C:\\" && s.style.fg == Some(palette.status_success.to_ratatui())
        })
    });
    assert!(has_success_path, "path `C:\\` must use $status-success");
}

#[test]
fn attached_queue_dock_ctrl_nav_alt_edit_reorder_steer_and_below_composer_completion() {
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let session = SessionViewSnapshot {
        id: "s-queue".to_owned(),
        cwd: Some(r"E:\cst-pilot".to_owned()),
        revision: 1,
        event_cursor: None,
        leaf_id: Some("e1".to_owned()),
        running: true,
        compacting: false,
        auto_retry: None,
        messages: Arc::new(vec![json!({"role": "user", "content": "检查 C 盘"})]),
        entries: Arc::new(vec![]),
        context_usage: Some(json!({"tokens": 18_000, "contextWindow": 1_000_000})),
        usage: Some(json!({"tokens": {"input": 18_000, "output": 1_400}, "cacheHitRate": 0.94})),
        queue: Some(json!({
            "version": 5,
            "items": [
                {"id": "q-direct", "delivery": "direct", "status": "pending", "text": "直发不可见"},
                {"id": "q-1", "delivery": "steer", "status": "pending", "text": "先核对蓝屏日志"},
                {"id": "q-2", "delivery": "queue", "status": "pending", "text": "清理临时目录"},
                {"id": "q-3", "delivery": "queue", "status": "pending", "text": "导出报告"}
            ]
        })),
        ui: None,
        bitlocker: None,
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::new()),
        active_turn_started_ms: None,
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
        estimated_bytes: 0,
    };

    let mut engine = TuiEngine::new(100, 28);
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-queue"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(100, 28, &ctx);
    let screen = buffer_to_text(&engine);
    assert!(screen.contains("排队 · 3"));
    assert!(screen.contains("Ctrl+↑ 选中排队项"));
    assert!(screen.contains("[steering]"));
    assert!(screen.contains("1. [queue]"));
    assert!(screen.contains("2. [queue]"));
    assert!(!screen.contains("直发不可见"));
    assert!(
        screen.contains("2% · 18k/1M"),
        "integer ctx pct & compact tokens expected:\n{screen}"
    );
    assert!(!screen.contains("14px") && !screen.contains("16px"));
    assert!(
        engine.cursor_hint().thin_bar,
        "empty composer must show thin bar cursor"
    );

    // Clicking a queue row only selects it; an explicit edit cannot replace a draft.
    let q2 = engine
        .hit_regions()
        .iter()
        .find(|hit| matches!(&hit.action, cst_tui::HitAction::SelectQueueItem(id) if id == "q-2"))
        .unwrap()
        .rect;
    engine.editor.insert_str("当前草稿");
    assert!(engine.mouse_down(q2.x, q2.y).is_empty());
    assert_eq!(engine.selected_queue_id(), Some("q-2"));
    assert!(matches!(
        engine
            .handle_key(
                TuiKey::AltQ,
                &snap,
                Some(&session),
                Some("s-queue"),
                false,
                16
            )
            .as_slice(),
        [TuiAction::ShowError(_)]
    ));
    assert_eq!(engine.editor.text(), "当前草稿");
    engine.editor.clear();
    engine.handle_key(
        TuiKey::Escape,
        &snap,
        Some(&session),
        Some("s-queue"),
        false,
        16,
    );

    // Ctrl+Up selects the last queue item and switches the header hint to blue actions
    engine.handle_key(
        TuiKey::CtrlUp,
        &snap,
        Some(&session),
        Some("s-queue"),
        false,
        16,
    );
    assert_eq!(engine.selected_queue_id(), Some("q-3"));
    engine.resize_and_render(100, 28, &ctx);
    assert!(!engine.left_rails().is_empty());
    let sel_screen = buffer_to_text(&engine);
    assert!(
        sel_screen.contains("Alt+Q 取回 · Alt+↑↓ 排序 · Ctrl+Enter 发送"),
        "selected queue header must show blue shortcut actions:\n{sel_screen}"
    );

    // Alt+Up reorders `q-3` before `q-2`
    let reorder = engine.handle_key(
        TuiKey::AltUp,
        &snap,
        Some(&session),
        Some("s-queue"),
        false,
        16,
    );
    assert!(matches!(
        reorder.as_slice(),
        [TuiAction::ReorderQueue { version: 5, ordered_ids, .. }]
            if ordered_ids == &vec!["q-3".to_owned(), "q-2".to_owned()]
    ));

    // Ctrl+Enter steers selected queue item
    let steer = engine.handle_key(
        TuiKey::CtrlEnter,
        &snap,
        Some(&session),
        Some("s-queue"),
        false,
        16,
    );
    assert!(matches!(
        steer.as_slice(),
        [TuiAction::QueueItem { id, version: 5, operation: cst_tui::QueueOperation::Steer, .. }]
            if id == "q-3"
    ));

    // Ctrl+Up then Alt+Q takes the selected item into the empty composer
    engine.handle_key(
        TuiKey::CtrlUp,
        &snap,
        Some(&session),
        Some("s-queue"),
        false,
        16,
    );
    let edit = engine.handle_key(
        TuiKey::AltQ,
        &snap,
        Some(&session),
        Some("s-queue"),
        false,
        16,
    );
    assert!(matches!(
        edit.as_slice(),
        [TuiAction::QueueItem { id, operation: cst_tui::QueueOperation::Edit, .. }]
            if id == "q-3"
    ));
    assert_eq!(engine.selected_queue_id(), None);

    let mut long_queue = session.clone();
    long_queue.queue = Some(
        json!({"version": 4, "items": (1..=6).map(|n| json!({"id": format!("q-{n}"), "delivery": "queue", "status": "pending", "text": format!("queue-message-{n}")})).collect::<Vec<_>>() }),
    );
    let long_ctx = make_render_ctx(
        &snap,
        Some(&long_queue),
        Some("s-queue"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(100, 28, &long_ctx);
    assert!(!buffer_to_text(&engine).contains("queue-message-6"));
    engine.handle_key(
        TuiKey::CtrlUp,
        &snap,
        Some(&long_queue),
        Some("s-queue"),
        false,
        16,
    );
    assert!(
        engine
            .handle_key(
                TuiKey::Delete,
                &snap,
                Some(&long_queue),
                Some("s-queue"),
                false,
                16
            )
            .is_empty()
    );
    engine.resize_and_render(100, 28, &long_ctx);
    assert!(buffer_to_text(&engine).contains("6. [queue]  queue-message-6"));
    assert!(
        matches!(engine.handle_key(TuiKey::Delete, &snap, Some(&long_queue), Some("s-queue"), false, 16).as_slice(),
        [TuiAction::QueueItem { id, operation: cst_tui::QueueOperation::Remove, .. }] if id == "q-6")
    );

    // `/` completion renders BELOW composer and ABOVE 2-line footer without covering history
    engine.handle_key(
        TuiKey::Char('/'),
        &snap,
        Some(&session),
        Some("s-queue"),
        false,
        16,
    );
    engine.handle_key(
        TuiKey::Char('s'),
        &snap,
        Some(&session),
        Some("s-queue"),
        false,
        16,
    );
    engine.resize_and_render(100, 28, &ctx);
    let comp_screen = buffer_to_text(&engine);
    let comp_lines: Vec<&str> = comp_screen.lines().collect();
    let input_y = comp_lines.iter().position(|l| l.contains("/s")).unwrap();
    let skill_y = comp_lines
        .iter()
        .position(|l| l.contains("/skill:"))
        .unwrap();
    let footer_y = comp_lines.len() - 2;
    assert!(
        skill_y > input_y && skill_y < footer_y,
        "completion row ({skill_y}) must lie between composer ({input_y}) and footer ({footer_y}):\n{comp_screen}"
    );
    assert!(
        engine.cursor_visible(),
        "composer cursor must remain visible during / completion"
    );
}

#[test]
fn single_tool_folds_into_process_group_and_font_reset_uses_16px() {
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let session = SessionViewSnapshot {
        id: "s-one-tool".to_owned(),
        cwd: Some(r"E:\cst-pilot".to_owned()),
        revision: 1,
        event_cursor: None,
        leaf_id: Some("e1".to_owned()),
        running: false,
        compacting: false,
        auto_retry: None,
        messages: Arc::new(vec![
            json!({"role": "user", "content": "查一下 C 盘"}),
            json!({
                "role": "assistant",
                "content": [
                    {"type": "toolCall", "id": "tc-1", "name": "disk", "arguments": {"scope": "space", "drive": "C"}},
                    {"type": "text", "text": "C 盘剩余 45.1 GB。"}
                ]
            }),
            json!({
                "role": "toolResult",
                "toolCallId": "tc-1",
                "toolName": "disk",
                "isError": false,
                "content": [{"type": "text", "text": "ok"}],
                "details": {"scope": "space", "elapsedMs": 1400}
            }),
        ]),
        entries: Arc::new(vec![]),
        context_usage: None,
        usage: None,
        queue: None,
        ui: None,
        bitlocker: None,
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::new()),
        active_turn_started_ms: None,
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
        estimated_bytes: 0,
    };

    let mut engine = TuiEngine::new(100, 24);
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-one-tool"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(100, 24, &ctx);
    let screen = buffer_to_text(&engine);
    assert!(
        screen.contains(&format!(
            "{} 已工作 1.4s · 已完成 1 次工具调用",
            cst_tui::icons::COD_CHEVRON_RIGHT
        )),
        "even single completed tool must collapse under Process header:\n{screen}"
    );
    assert!(
        !screen.contains("disk(scope"),
        "collapsed Process hides tool body"
    );
    // Strict left alignment: user message text & collapsed Process header both start at inset col 2,
    // while `#252630` spans col 0..width and collapsed Process header carries bottom hairline rule.
    let buf = engine.buffer();
    let user_y = (0..24)
        .find(|&y| buf[(2, y)].symbol() == "查")
        .expect("user message text starts at col 2");
    assert_eq!(
        buf[(0, user_y)].bg,
        TuiPalette::dark().user_msg_bg.to_ratatui()
    );
    let proc_y = (0..24)
        .find(|&y| buf[(2, y)].symbol() == cst_tui::icons::COD_CHEVRON_RIGHT)
        .expect("collapsed process header aligns at col 2");
    assert!(
        engine.row_meta(proc_y).bottom_rule.is_some(),
        "collapsed process header must carry 1px bottom hairline"
    );

    let reset = engine.handle_key(
        TuiKey::FontReset,
        &snap,
        Some(&session),
        Some("s-one-tool"),
        false,
        20,
    );
    assert!(matches!(reset.as_slice(), [TuiAction::UpdateFontSize(16)]));
}

#[test]
fn scroll_is_strictly_monotonic_across_markdown_and_multi_turn_summaries() {
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let mut entries = Vec::new();
    for turn in 1..=4u64 {
        entries.push(json!({
            "id": format!("u-{turn}"),
            "message": {
                "role": "user",
                "content": format!("第 {turn} 轮排查请求"),
                "timestamp": turn * 1000
            }
        }));
        entries.push(json!({
            "id": format!("a-{turn}"),
            "message": {
                "role": "assistant",
                "content": [{
                    "type": "text",
                    "text": format!(
                        "## 第 {turn} 轮标题\n\n第一段说明，包含若干文字以产生折行和字符偏移。\n\n| 指标 | 数值 |\n| --- | --- |\n| 盘符 | C: |\n| 剩余 | 45 GB |\n\n```powershell\nGet-ChildItem C:\\Temp\n```\n\n结尾总结段落 {turn}。"
                    )
                }],
                "work": {"startedAt": turn * 1000, "endedAt": turn * 1000 + 1800},
                "usage": {"input": 1200, "output": 420},
                "timestamp": turn * 1000 + 500
            }
        }));
    }
    let session = SessionViewSnapshot {
        id: "s-scroll-mono".to_owned(),
        cwd: Some(r"E:\cst-pilot".to_owned()),
        revision: 1,
        event_cursor: None,
        leaf_id: Some("a-4".to_owned()),
        running: false,
        compacting: false,
        auto_retry: None,
        messages: Arc::new(vec![]),
        entries: Arc::new(entries),
        context_usage: None,
        usage: None,
        queue: None,
        ui: None,
        bitlocker: None,
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::new()),
        active_turn_started_ms: None,
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
        estimated_bytes: 0,
    };

    let mut engine = TuiEngine::new(92, 22);
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-scroll-mono"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(92, 22, &ctx);
    let max_top = engine.conv_max_top();
    assert!(
        max_top > 30,
        "expected multi-turn markdown session to scroll"
    );

    // Step up 1 line at a time all the way to top, re-rendering every step:
    // top line must decrease monotonically by 1 with zero teleport or bounce-back.
    let mut expected = max_top;
    while expected > 0 {
        expected -= 1;
        engine.scroll_lines(-1);
        engine.resize_and_render(92, 22, &ctx);
        assert_eq!(
            engine.scroll_top_line(),
            expected,
            "unexpected scroll jump/bounce when stepping up to row {expected}"
        );
    }

    // Verify anchor stability even when forcing a full conversation rebuild at every turn summary / markdown row
    engine.set_scroll_pos_rows(14.35);
    engine.resize_and_render(92, 22, &ctx);
    assert_eq!(engine.scroll_top_line(), 14);
    assert!((engine.scroll_sub_row() - 0.35).abs() < 0.01);
    assert!(
        engine.conv_overflow_row().is_some(),
        "sub-row fractional scroll must render 1 spillover row for pixel clipping"
    );

    // Scrolling back to bottom clears fractional offset and restores FollowBottom
    engine.set_scroll_pos_rows(max_top as f64);
    engine.resize_and_render(92, 22, &ctx);
    assert_eq!(engine.scroll_mode, TuiScrollMode::FollowBottom);
    assert_eq!(engine.scroll_sub_row(), 0.0);
    assert!(engine.conv_overflow_row().is_none());
}

#[test]
fn compaction_running_and_summary_render_as_tool_fold_with_braille_spinner() {
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let session = SessionViewSnapshot {
        id: "s-compact-tui".to_owned(),
        cwd: Some(r"E:\cst-pilot".to_owned()),
        revision: 1,
        event_cursor: None,
        leaf_id: Some("a-2".to_owned()),
        running: false,
        compacting: true,
        auto_retry: None,
        messages: Arc::new(vec![]),
        entries: Arc::new(vec![
            json!({
                "id": "u-1",
                "message": {"role": "user", "content": "压缩前的历史提问", "timestamp": 1000}
            }),
            json!({
                "id": "c-1",
                "message": {
                    "role": "compactionSummary",
                    "summary": "- 已完成 C 盘空间与休眠排查\n- 待执行驱动修复",
                    "tokensBefore": 148000,
                    "timestamp": 2000
                }
            }),
            json!({
                "id": "u-2",
                "message": {"role": "user", "content": "压缩后的继续提问", "timestamp": 3000}
            }),
        ]),
        context_usage: None,
        usage: None,
        queue: None,
        ui: None,
        bitlocker: None,
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::new()),
        active_turn_started_ms: None,
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
        estimated_bytes: 0,
    };

    let mut engine = TuiEngine::new(100, 34);
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-compact-tui"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(100, 34, &ctx);
    let screen = buffer_to_text(&engine);
    assert!(
        screen.contains("压缩前的历史提问"),
        "TUI must preserve pre-compaction history from entries:\n{screen}"
    );
    assert!(
        screen.contains(&format!(
            "{} 已完成上下文压缩 · 压缩前 148k",
            cst_tui::icons::COD_CHEVRON_RIGHT
        )),
        "completed compaction summary defaults to collapsed tool fold:\n{screen}"
    );
    assert!(
        !screen.contains("已完成 C 盘空间与休眠排查"),
        "collapsed compaction fold hides summary body:\n{screen}"
    );
    assert!(
        screen.contains("正在压缩上下文") && screen.contains("compact()"),
        "active compacting renders live tool fold:\n{screen}"
    );
    assert!(
        !screen.contains('\u{EA77}') && screen.contains("compacting"),
        "status bar compacting must use Braille loading dots instead of static cod-sync:\n{screen}"
    );

    // Click the collapsed compaction header to expand its tool row & Markdown summary body
    let compact_hit = engine
        .hit_regions()
        .iter()
        .find(|h| matches!(&h.action, cst_tui::HitAction::ToggleFold(id) if id == "compact-c-1"))
        .expect("compaction fold header must be clickable")
        .rect;
    let _ = engine.mouse_down(compact_hit.x, compact_hit.y);
    let _ = engine.release_mouse(Some((compact_hit.x, compact_hit.y)));
    engine.resize_and_render(100, 34, &ctx);
    let expanded = buffer_to_text(&engine);
    assert!(
        expanded.contains(&format!(
            "{} 已完成上下文压缩 · 压缩前 148k",
            cst_tui::icons::COD_CHEVRON_DOWN
        )) && expanded.contains("compact(tokensBefore: \"148k\")")
            && expanded.contains("已完成 C 盘空间与休眠排查")
            && expanded.contains(cst_tui::icons::COD_COPY),
        "expanded compaction tool fold must show tool signature, copy icon, and summary:\n{expanded}"
    );
}

#[test]
fn composer_box_uses_compact_two_row_height_and_branding_emits_logo_art_meta() {
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let mut engine = TuiEngine::new(108, 30);
    let ctx = make_render_ctx(&snap, None, None, &draft, &[], ResolvedTuiTheme::Dark);
    engine.resize_and_render(108, 30, &ctx);

    // 1-line composer occupies 2 grid rows (48px at 16px font) rather than bloated 3 rows (72px)
    assert_eq!(engine.editor_rect().height, 2);
    assert_eq!(engine.editor_inner_rect().height, 1);

    // Branding ANSI-Shadow logo emits 8 rows of 2:1 aspect metadata so GPU paint never stretches it
    let art_rows: Vec<_> = (0..engine.conv_rect().height)
        .filter_map(|y| engine.row_meta(y).branding_art)
        .collect();
    assert_eq!(art_rows.len(), 8);
    assert_eq!(art_rows[0].index, 0);
    assert_eq!(art_rows[7].index, 7);
    assert!(
        art_rows
            .iter()
            .all(|r| r.total == 8 && r.col_end > r.col_start)
    );

    // 2-line draft expands composer by 1 row -> 3 rows total
    engine
        .editor
        .set_text_and_cursor_char("第一行\n第二行".to_owned(), 7);
    engine.resize_and_render(108, 30, &ctx);
    assert_eq!(engine.editor_rect().height, 3);
    assert_eq!(engine.editor_inner_rect().height, 2);
}

#[test]
fn running_process_group_defaults_collapsed_survives_custom_leaf_and_tool_row_clicks_expand_details()
 {
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let mut engine = TuiEngine::new(110, 34);

    // 1. Live turn with tool #1 running -> process group defaults to collapsed (single stable row)
    let mut session = SessionViewSnapshot {
        id: "s-tool-fold".to_owned(),
        cwd: Some(r"E:\cst-pilot".to_owned()),
        revision: 1,
        event_cursor: None,
        leaf_id: Some("custom-exec-start-1".to_owned()),
        running: true,
        compacting: false,
        auto_retry: None,
        messages: Arc::new(vec![]),
        entries: Arc::new(vec![
            json!({
                "id": "u-1",
                "message": {"role": "user", "content": "检查整机状态", "timestamp": 1000}
            }),
            json!({
                "id": "a-1",
                "message": {
                    "role": "assistant",
                    "content": [
                        {"type": "toolCall", "id": "tc-1", "name": "sys", "arguments": {"scope": "overview"}}
                    ],
                    "timestamp": 1100
                }
            }),
        ]),
        context_usage: None,
        usage: None,
        queue: None,
        ui: None,
        bitlocker: None,
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::from([(
            "tc-1".to_owned(),
            json!({"type": "tool_execution_start", "toolCallId": "tc-1"}),
        )])),
        active_turn_started_ms: Some(1_000),
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
        estimated_bytes: 0,
    };

    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-tool-fold"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(110, 34, &ctx);
    let collapsed_lines_count = engine.conv_total_lines();
    let screen1 = buffer_to_text(&engine);
    assert!(
        screen1.contains(&format!("{} ", cst_tui::icons::COD_CHEVRON_RIGHT))
            && screen1.contains("正在调用 1 个工具"),
        "running process group must default to collapsed:\n{screen1}"
    );
    assert!(
        !screen1.contains("sys(scope"),
        "collapsed running process group must hide tool rows:\n{screen1}"
    );

    // 2. Tool #1 completes and hidden custom entry advances `leaf_id` -> collapsed height stays identical
    session.revision = 2;
    session.leaf_id = Some("custom-exec-end-1".to_owned());
    session.active_tools = Arc::new(BTreeMap::new());
    Arc::make_mut(&mut session.entries).push(json!({
        "id": "tr-1",
        "message": {
            "role": "toolResult",
            "toolCallId": "tc-1",
            "toolName": "sys",
            "isError": false,
            "content": [{"type": "text", "text": "overview ok"}],
            "details": {
                "scope": "overview",
                "elapsedMs": 200,
                "os": {"caption": "Windows 11 Pro", "version": "26100"},
                "cpu": {"name": "AMD Ryzen 9", "loadPercent": 28.0, "logicalCores": 16}
            }
        }
    }));
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-tool-fold"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(110, 34, &ctx);
    assert_eq!(
        engine.conv_total_lines(),
        collapsed_lines_count,
        "collapsed process group height must remain constant across tool completion"
    );
    let screen2 = buffer_to_text(&engine);
    assert!(
        screen2.contains("已完成 1 次工具调用 · 分析中"),
        "between consecutive tools while turn is live, header stays active without flickering to done:\n{screen2}"
    );

    // 3. User manually clicks process group header to expand -> stays expanded even when tool #2 & custom leaf_id arrive
    let proc_hit = engine
        .hit_regions()
        .iter()
        .find(
            |h| matches!(&h.action, cst_tui::HitAction::ToggleFold(id) if id.starts_with("proc-")),
        )
        .expect("process header must be clickable")
        .rect;
    let _ = engine.mouse_down(proc_hit.x + 2, proc_hit.y);
    let _ = engine.release_mouse(Some((proc_hit.x + 2, proc_hit.y)));
    engine.resize_and_render(110, 34, &ctx);
    let screen_expanded = buffer_to_text(&engine);
    assert!(
        screen_expanded.contains("sys(scope: \"overview\")") && !screen_expanded.contains("[展开]"),
        "expanded process group must render clean tool row without bracketed expand cue:\n{screen_expanded}"
    );

    // Click on the far right of the tool's summary row (`└ Done · ...`) to expand its return details
    let tool_hits: Vec<_> = engine
        .hit_regions()
        .iter()
        .filter(|h| matches!(&h.action, cst_tui::HitAction::ToggleFold(id) if id == "tool-tc-1"))
        .collect();
    assert!(
        tool_hits.len() >= 2,
        "both tool signature row and summary row must be clickable"
    );
    let summary_row_hit = tool_hits[1].rect;
    let click_x = summary_row_hit.x + summary_row_hit.width.saturating_sub(3);
    let _ = engine.mouse_down(click_x, summary_row_hit.y);
    let _ = engine.release_mouse(Some((click_x, summary_row_hit.y)));
    engine.resize_and_render(110, 34, &ctx);
    let tool_expanded = buffer_to_text(&engine);
    assert!(
        tool_expanded.contains("收起")
            && !tool_expanded.contains("[收起]")
            && tool_expanded.contains("Windows 11 Pro"),
        "clicking tool summary row must expand tool return details with bracketless 收起:\n{tool_expanded}"
    );

    // 4. Tool #2 starts with a brand new custom `leaf_id` not in `entries` -> neither process fold nor tool #1 detail may reset!
    session.revision = 3;
    session.leaf_id = Some("custom-exec-start-2".to_owned());
    Arc::make_mut(&mut session.entries).push(json!({
        "id": "a-2",
        "message": {
            "role": "assistant",
            "content": [
                {"type": "toolCall", "id": "tc-2", "name": "disk", "arguments": {"scope": "space"}}
            ],
            "timestamp": 1400
        }
    }));
    session.active_tools = Arc::new(BTreeMap::from([(
        "tc-2".to_owned(),
        json!({"type": "tool_execution_start", "toolCallId": "tc-2"}),
    )]));
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-tool-fold"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(110, 34, &ctx);
    let screen_after_tool2 = buffer_to_text(&engine);
    assert!(
        screen_after_tool2.contains("Windows 11 Pro")
            && screen_after_tool2.contains("disk(scope: \"space\")"),
        "custom leaf_id change must NOT reset expanded process group or expanded tool detail:\n{screen_after_tool2}"
    );

    // 5. Turn completes (`running = false`) -> user's manual expansion stays open cleanly
    session.revision = 4;
    session.running = false;
    session.active_tools = Arc::new(BTreeMap::new());
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-tool-fold"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(110, 34, &ctx);
    let screen_done = buffer_to_text(&engine);
    assert!(
        screen_done.contains(&format!("{} ", cst_tui::icons::COD_CHEVRON_DOWN))
            && screen_done.contains("已完成 2 次工具调用")
            && screen_done.contains("Windows 11 Pro"),
        "manually expanded process group and tool detail must stay open after turn completion:\n{screen_done}"
    );
}

#[test]
fn u01_slash_completion_enter_executes_once_while_tab_completes() {
    let mut engine = TuiEngine::new(100, 30);
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();

    for ch in "/help".chars() {
        engine.handle_key(TuiKey::Char(ch), &snap, None, None, false, 16);
    }
    assert!(
        matches!(engine.popup, Some(TuiPopup::SlashCompletion { .. })),
        "typing /help opens slash completion"
    );
    let ctx = make_render_ctx(&snap, None, None, &draft, &[], ResolvedTuiTheme::Dark);
    engine.resize_and_render(100, 30, &ctx);

    // Tab completes text with trailing space without executing.
    engine.handle_key(TuiKey::Tab, &snap, None, None, false, 16);
    assert!(engine.popup.is_none());
    assert_eq!(engine.editor.text(), "/help ");

    // Typing `/help` and pressing Enter executes `/help` directly in one keypress.
    engine.editor.clear();
    for ch in "/help".chars() {
        engine.handle_key(TuiKey::Char(ch), &snap, None, None, false, 16);
    }
    engine.resize_and_render(100, 30, &ctx);
    engine.handle_key(TuiKey::Enter, &snap, None, None, false, 16);
    assert!(engine.popup.is_none());
    assert!(engine.editor.text().is_empty());

    engine.resize_and_render(100, 30, &ctx);
    let screen = buffer_to_text(&engine);
    assert!(
        screen.contains("内置终端命令与快捷键") && screen.contains("/font [12..24"),
        "single Enter on /help must render help notice with updated 12..24 range:\n{screen}"
    );
}

#[test]
fn u02_u11_tool_fields_show_group_titles_and_drag_select_does_not_toggle_fold() {
    let mut engine = TuiEngine::new(110, 34);
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let mut session = SessionViewSnapshot::from_http_payload(
        json!({
            "id": "s-u02",
            "entries": [
                {
                    "id": "u-1",
                    "type": "message",
                    "message": { "role": "user", "content": [{ "type": "text", "text": "检查磁盘" }] }
                },
                {
                    "id": "a-1",
                    "type": "message",
                    "message": {
                        "role": "assistant",
                        "content": [{
                            "type": "toolCall",
                            "id": "tc-disk",
                            "name": "disk",
                            "arguments": { "scope": "space" }
                        }]
                    }
                },
                {
                    "id": "tr-1",
                    "type": "message",
                    "message": {
                        "role": "toolResult",
                        "toolCallId": "tc-disk",
                        "toolName": "disk",
                        "content": [{
                            "type": "text",
                            "text": json!({
                                "volumes": [
                                    { "drive": "C:", "totalGB": 299.1, "freeGB": 40.0, "usedPct": 86.6 },
                                    { "drive": "D:", "totalGB": 512.0, "freeGB": 210.5, "usedPct": 58.9 }
                                ]
                            }).to_string()
                        }]
                    }
                }
            ]
        }),
        1,
    )
    .expect("session payload");

    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-u02"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(110, 34, &ctx);

    // Click process header (mouse_down + release_mouse at same cell) to expand group.
    let screen0 = buffer_to_text(&engine);
    let proc_row = screen0
        .lines()
        .position(|l| l.contains("已完成 1 次工具调用"))
        .expect("process group header") as u16;
    engine.mouse_down(4, proc_row);
    engine.release_mouse(Some((4, proc_row)));
    engine.resize_and_render(110, 34, &ctx);

    let screen1 = buffer_to_text(&engine);
    let tool_row = screen1
        .lines()
        .position(|l| l.contains("disk(scope: \"space\")"))
        .expect("tool signature row") as u16;

    // U11: dragging across tool signature row selects text WITHOUT toggling fold!
    engine.mouse_down(4, tool_row);
    engine.mouse_move(20, tool_row);
    engine.release_mouse(Some((20, tool_row)));
    assert!(
        engine.selection.as_ref().is_some_and(|s| !s.is_empty()),
        "dragging across tool signature must produce a non-empty selection"
    );
    engine.resize_and_render(110, 34, &ctx);
    let screen_after_drag = buffer_to_text(&engine);
    assert!(
        !screen_after_drag.contains("512.0 GB"),
        "dragging across tool signature must NOT expand tool details"
    );

    // Clicking tool signature without drag expands details with volume titles (`C:`, `D:`).
    engine.mouse_down(6, tool_row);
    engine.release_mouse(Some((6, tool_row)));
    session.revision = 2;
    let ctx2 = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-u02"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(110, 34, &ctx2);
    let screen_expanded = buffer_to_text(&engine);
    assert!(
        screen_expanded.contains("C:") && screen_expanded.contains("D:"),
        "expanded disk(space) must render per-volume group titles:\n{screen_expanded}"
    );
}

#[test]
fn u03_u04_u09_popup_outside_click_dismisses_and_marks_active_model_and_thinking() {
    let mut engine = TuiEngine::new(100, 30);
    let mut snap = ClientSnapshot::default();
    let m1: cst_client::ModelChoiceDto = serde_json::from_value(json!({
        "provider": "deepseek",
        "id": "deepseek-chat",
        "name": "DeepSeek Chat",
        "credentialReady": true,
        "thinkingLevel": "high",
        "thinkingLevels": ["off", "medium", "high"],
        "reasoning": true
    }))
    .expect("m1");
    let m2: cst_client::ModelChoiceDto = serde_json::from_value(json!({
        "provider": "deepseek",
        "id": "deepseek-flash",
        "name": "DeepSeek Flash",
        "credentialReady": true,
        "thinkingLevel": "high",
        "thinkingLevels": ["off", "medium", "high"],
        "reasoning": true
    }))
    .expect("m2");
    snap.models = Some(Arc::new(cst_client::ModelsSnapshot {
        models: vec![m1.clone(), m2.clone()],
        catalog: vec![m1.clone(), m2.clone()],
        // Stale session `selected` is m1, while global `default_model` is m2!
        selected: Some(m1),
        default_model: Some(m2),
        thinking_levels: vec!["off".into(), "medium".into(), "high".into()],
        ..Default::default()
    }));
    let draft = ComposerDraft::default();

    // Home (active_session_id = None) must display default_model (`deepseek-flash`), NOT stale `selected` (`deepseek-chat`)!
    let ctx = make_render_ctx(&snap, None, None, &draft, &[], ResolvedTuiTheme::Dark);
    engine.resize_and_render(100, 30, &ctx);
    let home_screen = buffer_to_text(&engine);
    assert!(
        home_screen.contains("deepseek/deepseek-flash"),
        "Home TUI must prefer default_model over stale selected:\n{home_screen}"
    );
    assert!(
        home_screen.contains("输入问题，或输入 / 调用命令"),
        "Empty session placeholder must say 输入问题:\n{home_screen}"
    );

    // Open `/model` -> pre-selects index 1 (`deepseek-flash`) and shows `[当前]`
    for ch in "/model".chars() {
        engine.handle_key(TuiKey::Char(ch), &snap, None, None, false, 16);
    }
    engine.handle_key(TuiKey::Enter, &snap, None, None, false, 16);
    match &engine.popup {
        Some(TuiPopup::SelectModel { selected, .. }) => assert_eq!(*selected, 1),
        other => panic!("expected SelectModel popup, got {other:?}"),
    }
    engine.resize_and_render(100, 30, &ctx);
    let model_screen = buffer_to_text(&engine);
    assert!(
        model_screen.contains("deepseek/deepseek-flash [当前]"),
        "/model popup must mark active model with [当前]:\n{model_screen}"
    );

    // U04: clicking outside the popup closes it
    engine.mouse_down(5, 1);
    assert!(
        engine.popup.is_none(),
        "clicking outside modal popup must close it"
    );

    // Open `/thinking` -> pre-selects `high` (index 2) and shows `[当前]`
    for ch in "/thinking".chars() {
        engine.handle_key(TuiKey::Char(ch), &snap, None, None, false, 16);
    }
    engine.handle_key(TuiKey::Enter, &snap, None, None, false, 16);
    match &engine.popup {
        Some(TuiPopup::SelectThinking { selected, .. }) => assert_eq!(*selected, 2),
        other => panic!("expected SelectThinking popup, got {other:?}"),
    }
    engine.resize_and_render(100, 30, &ctx);
    let think_screen = buffer_to_text(&engine);
    assert!(
        think_screen.contains("● high  [当前]"),
        "/thinking popup must mark current thinking level:\n{think_screen}"
    );
}

#[test]
fn u05_u06_suspend_preserves_scroll_and_resize_clears_selection() {
    let mut engine = TuiEngine::new(90, 24);
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let mut entries = Vec::new();
    for i in 0..25 {
        entries.push(json!({
            "id": format!("m-{i}"),
            "type": "message",
            "message": { "role": "assistant", "content": [{ "type": "text", "text": format!("段落内容行号 {i}：用于验证滚动位置保留与选区清理。") }] }
        }));
    }
    let session =
        SessionViewSnapshot::from_http_payload(json!({ "id": "s-u05", "entries": entries }), 1)
            .expect("s-u05");
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-u05"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(90, 24, &ctx);
    engine.scroll_lines(-15);
    assert!(matches!(
        engine.scroll_mode,
        cst_tui::TuiScrollMode::Pinned(_)
    ));

    // Render scrolled-up pill (`回到底部`)
    engine.resize_and_render(90, 24, &ctx);
    let scrolled_screen = buffer_to_text(&engine);
    assert!(
        scrolled_screen.contains("回到底部"),
        "scrolled-up TUI must show scroll-to-bottom hint:\n{scrolled_screen}"
    );

    // Drag selection then suspend_surface -> clears selection, preserves Pinned scroll!
    engine.mouse_down(4, 3);
    engine.mouse_move(16, 3);
    engine.release_mouse(Some((16, 3)));
    assert!(engine.selection.is_some());

    engine.suspend_surface();
    assert!(engine.selection.is_none());
    assert!(
        matches!(engine.scroll_mode, cst_tui::TuiScrollMode::Pinned(_)),
        "suspend_surface must preserve scroll_mode across view switches"
    );

    // U06: resize clears drag selection
    engine.resize_and_render(90, 24, &ctx);
    engine.mouse_down(4, 3);
    engine.mouse_move(16, 3);
    engine.release_mouse(Some((16, 3)));
    assert!(engine.selection.is_some());
    engine.resize_and_render(76, 24, &ctx);
    assert!(
        engine.selection.is_none(),
        "grid width change must clear stale drag selection"
    );
}

#[test]
fn u07_u08_u10_u13_kinsoku_words_ctrl_editing_status_bar_and_font_24() {
    // U07: English identifier before closing `)` or `、` is moved whole, never split into `pro` / `c)`
    let palette = TuiPalette::dark();
    let lines = render_markdown_lines(
        "执行命令检查系统状态 sys(proc) 以及目录 (HKLM) 和进程 GameViewer、结束。",
        28,
        palette,
    );
    let joined: Vec<String> = lines
        .iter()
        .map(|l| {
            l.line
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect();
    for line in &joined {
        assert!(
            !line.ends_with("pro") && !line.starts_with("c)"),
            "must not split sys(proc): {joined:?}"
        );
        assert!(
            !line.ends_with("HKL") && !line.starts_with("M)"),
            "must not split (HKLM): {joined:?}"
        );
        assert!(
            !line.ends_with("GameViewe") && !line.starts_with("r、"),
            "must not split GameViewer、: {joined:?}"
        );
    }

    // U08: Ctrl+A, Ctrl+Backspace, Ctrl+Left/Right, and single-line Up moves home instead of scrolling
    let mut engine = TuiEngine::new(90, 24);
    let snap = ClientSnapshot::default();
    engine.editor.insert_str("hello world rust");
    engine.handle_key(TuiKey::CtrlLeft, &snap, None, None, false, 16);
    assert_eq!(engine.editor.cursor_byte(), "hello world ".len());
    engine.handle_key(TuiKey::CtrlBackspace, &snap, None, None, false, 16);
    assert_eq!(engine.editor.text(), "hello rust");
    engine.handle_key(TuiKey::Up, &snap, None, None, false, 16);
    assert_eq!(engine.editor.cursor_byte(), 0);
    engine.handle_key(TuiKey::CtrlA, &snap, None, None, false, 16);
    assert!(engine.editor.is_all_selected());
    engine.handle_key(TuiKey::Backspace, &snap, None, None, false, 16);
    assert!(engine.editor.text().is_empty());

    // U10: Status bar row 2 keeps token/cache metrics at 76 cols (20px font width) when space permits
    let status_lines = render_status_bar(
        76,
        &StatusBarData {
            cwd: "E:\\kit".into(),
            model_provider: "deepseek".into(),
            model_id: "deepseek-flash".into(),
            thinking_level: "high".into(),
            input_tokens: Some(12_300),
            output_tokens: Some(450),
            cache_hit_rate: Some(0.82),
            ..Default::default()
        },
        palette,
    );
    let row2: String = status_lines[1]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(
        row2.contains("↑12.3k") && row2.contains("82%"),
        "row 2 at 76 cols must keep token & cache metrics:\n{row2}"
    );

    // U13: `/font 24` parses as valid font size
    assert!(matches!(
        parse_slash_command("/font 24"),
        Some(cst_tui::ParsedSlashCommand::Font(
            cst_tui::FontCommandArg::Set(24)
        ))
    ));
}

#[test]
fn branding_sweep_matches_original_header_timing_and_thinking_colors() {
    let palette = TuiPalette::dark();
    assert_eq!(palette.thinking_level_color("off"), Rgb::from_hex(0x6C767B));
    assert_eq!(
        palette.thinking_level_color("minimal"),
        Rgb::from_hex(0x68808D)
    );
    assert_eq!(palette.thinking_level_color("low"), Rgb::from_hex(0x5489A4));
    assert_eq!(
        palette.thinking_level_color("medium"),
        Rgb::from_hex(0x6185CC)
    );
    assert_eq!(
        palette.thinking_level_color("high"),
        Rgb::from_hex(0x9776E5)
    );
    assert_eq!(
        palette.thinking_level_color("xhigh"),
        Rgb::from_hex(0xDE54C1)
    );
    assert_eq!(palette.thinking_level_color("max"), Rgb::from_hex(0xFE5462));

    // At 1.5s, sweep is still crossing CST-PILOT (original speed=24 cols/s), so tagline is not yet visible
    let early = render_branding_header(
        110,
        &BrandingHeaderInput {
            version: "0.1.0",
            model_label: "opencode-go/glm-5.3-flash",
            thinking_label: "high",
            cwd: "E:\\cst-pilot",
            elapsed_secs: Some(1.5),
        },
        palette,
    );
    let early_text: String = early
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !early_text.contains("用心服务，真诚为您"),
        "at 1.5s sweep should still be in progress, tagline must not fade in prematurely"
    );

    // Final frozen frame colors the thinking level with pi-TUI high color (#9776E5)
    let frozen = render_branding_header(
        110,
        &BrandingHeaderInput {
            version: "0.1.0",
            model_label: "opencode-go/glm-5.3-flash",
            thinking_label: "high",
            cwd: "E:\\cst-pilot",
            elapsed_secs: None,
        },
        palette,
    );
    let has_colored_high = frozen.iter().any(|line| {
        line.spans.iter().any(|s| {
            s.content.as_ref() == "high" && s.style.fg == Some(Rgb::from_hex(0x9776E5).to_ratatui())
        })
    });
    assert!(
        has_colored_high,
        "banner thinking level must use pi-TUI ramp color"
    );

    // Status bar row 2 colors thinking level distinctly
    let status = render_status_bar(
        96,
        &StatusBarData {
            cwd: "E:\\cst-pilot".into(),
            model_provider: "opencode-go".into(),
            model_id: "glm-5.3-flash".into(),
            thinking_level: "xhigh".into(),
            ..Default::default()
        },
        palette,
    );
    let has_status_xhigh = status[1].spans.iter().any(|s| {
        s.content.as_ref() == "xhigh" && s.style.fg == Some(Rgb::from_hex(0xDE54C1).to_ratatui())
    });
    assert!(
        has_status_xhigh,
        "status bar thinking label must use pi-TUI ramp color"
    );
}

#[test]
fn shift_tab_cycles_thinking_levels_and_default_prefers_high() {
    assert_eq!(
        cst_tui::default_thinking_level_for_levels(&[
            "off".into(),
            "low".into(),
            "medium".into(),
            "high".into(),
            "xhigh".into(),
        ]),
        "high"
    );
    assert_eq!(
        cst_tui::default_thinking_level_for_levels(&["off".into(), "low".into(), "medium".into()]),
        "medium"
    );
    assert_eq!(
        cst_tui::default_thinking_level_for_levels(&["off".into()]),
        "off"
    );

    let mut snap = ClientSnapshot::default();
    snap.models = Some(std::sync::Arc::new(cst_client::ModelsSnapshot {
        selected: Some(cst_client::ModelChoiceDto {
            provider: "opencode-go".into(),
            id: "glm-5.3-flash".into(),
            name: "GLM 5.3 Flash".into(),
            provider_name: None,
            reasoning: true,
            credential_ready: true,
            catalog_present: true,
            input: vec!["text".into()],
            thinking_levels: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
            thinking_level: Some("high".into()),
            context_window: Some(1_000_000),
            max_tokens: Some(16_384),
        }),
        ..Default::default()
    }));

    let mut engine = TuiEngine::new(90, 24);
    let draft = ComposerDraft::default();
    let ctx = make_render_ctx(&snap, None, Some("s1"), &draft, &[], ResolvedTuiTheme::Dark);
    engine.resize_and_render(90, 24, &ctx);
    assert!(engine.wants_shift_tab());

    let actions = engine.handle_key(TuiKey::ShiftTab, &snap, None, Some("s1"), false, 16);
    assert!(
        matches!(actions.as_slice(), [TuiAction::SetThinkingLevel(lv)] if lv == "xhigh"),
        "Shift+Tab from high should cycle to xhigh"
    );
    let actions = engine.handle_key(TuiKey::ShiftTab, &snap, None, Some("s1"), false, 16);
    assert!(
        matches!(actions.as_slice(), [TuiAction::SetThinkingLevel(lv)] if lv == "low"),
        "Shift+Tab from xhigh should wrap around to low"
    );
}

#[test]
fn tui_tree_panel_docks_bottom_half_filters_folds_and_shows_minimal_modal() {
    let mut engine = TuiEngine::new(96, 26);
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();

    // Executing `/tree` opens bottom-half tree panel in place instead of navigating away to GUI
    engine.editor.insert_str("/tree");
    let actions = engine.handle_key(TuiKey::Enter, &snap, None, Some("s-tree"), false, 16);
    assert!(engine.has_tree_panel());
    assert!(
        actions.iter().any(
            |a| matches!(a, TuiAction::LoadSessionTree { session_id } if session_id == "s-tree")
        ),
        "expected LoadSessionTree action"
    );

    let payload = serde_json::json!({
        "leafId": "a2",
        "entries": [
            { "entry": { "id": "u1", "parentId": null, "type": "message", "message": { "role": "user", "content": "排查蓝屏" } } },
            { "entry": { "id": "t1", "parentId": "u1", "type": "message", "message": { "role": "toolResult", "toolName": "disk", "content": "ok" } } },
            { "entry": { "id": "a1", "parentId": "t1", "type": "message", "message": { "role": "assistant", "content": "发现网卡驱动问题" } } },
            { "entry": { "id": "u2", "parentId": "a1", "type": "message", "message": { "role": "user", "content": "分支A更新驱动" } } },
            { "entry": { "id": "a2", "parentId": "u2", "type": "message", "message": { "role": "assistant", "content": "已完成驱动排查" } } },
            { "entry": { "id": "u3", "parentId": "a1", "type": "message", "message": { "role": "user", "content": "分支B查内存" } } },
            { "entry": { "id": "a3", "parentId": "u3", "type": "message", "message": { "role": "assistant", "content": "内存无异常" } } }
        ]
    });
    engine.apply_session_tree("s-tree", &payload);

    let render_once = |eng: &mut TuiEngine| {
        let ctx = make_render_ctx(
            &snap,
            None,
            Some("s-tree"),
            &draft,
            &[],
            ResolvedTuiTheme::Dark,
        );
        eng.resize_and_render(96, 26, &ctx);
    };

    render_once(&mut engine);
    // Above conversation remains visible (not full-screen) and tree panel uses compact_text rows
    assert!(engine.conv_rect().height >= 4);
    let tree_rect = engine.tree_rect().expect("tree_rect must be set");
    assert!(tree_rect.y >= engine.conv_rect().bottom());
    assert!(engine.row_meta(tree_rect.y).compact_text);

    // Tab cycles 4 filters: Default -> NoTools -> UserOnly -> All -> Default
    assert_eq!(
        engine.tree_panel.as_ref().unwrap().filter,
        cst_tui::TuiTreeFilter::Default
    );
    engine.handle_key(TuiKey::Tab, &snap, None, Some("s-tree"), false, 16);
    assert_eq!(
        engine.tree_panel.as_ref().unwrap().filter,
        cst_tui::TuiTreeFilter::NoTools
    );
    engine.handle_key(TuiKey::Tab, &snap, None, Some("s-tree"), false, 16);
    assert_eq!(
        engine.tree_panel.as_ref().unwrap().filter,
        cst_tui::TuiTreeFilter::UserOnly
    );
    assert_eq!(engine.tree_panel.as_ref().unwrap().visible_count(), 3);
    engine.handle_key(TuiKey::ShiftTab, &snap, None, Some("s-tree"), false, 16);
    assert_eq!(
        engine.tree_panel.as_ref().unwrap().filter,
        cst_tui::TuiTreeFilter::NoTools
    );
    engine.handle_key(TuiKey::ShiftTab, &snap, None, Some("s-tree"), false, 16);
    assert_eq!(
        engine.tree_panel.as_ref().unwrap().filter,
        cst_tui::TuiTreeFilter::Default
    );

    // Direct typing filters live; Esc clears search first before closing panel
    engine.handle_key(TuiKey::Char('内'), &snap, None, Some("s-tree"), false, 16);
    assert_eq!(engine.tree_panel.as_ref().unwrap().visible_count(), 2);
    engine.handle_key(TuiKey::Escape, &snap, None, Some("s-tree"), false, 16);
    assert!(
        engine.has_tree_panel(),
        "first Esc clears search query instead of closing"
    );
    assert!(engine.tree_panel.as_ref().unwrap().search_query.is_empty());

    // Selecting a non-leaf node and pressing Enter opens minimalist 3-option modal
    engine.handle_key(TuiKey::Home, &snap, None, Some("s-tree"), false, 16);
    assert_eq!(
        engine.tree_panel.as_ref().unwrap().selected_entry_id(),
        Some("u1")
    );
    engine.handle_key(TuiKey::Enter, &snap, None, Some("s-tree"), false, 16);
    assert!(matches!(
        engine.tree_panel.as_ref().unwrap().modal,
        cst_tui::TreeModalState::ConfirmNavigate {
            ref target_id,
            selected: 0,
        } if target_id == "u1"
    ));
    render_once(&mut engine);

    // Move to "总结后回退" (index 1) and confirm
    engine.handle_key(TuiKey::Down, &snap, None, Some("s-tree"), false, 16);
    let nav_actions = engine.handle_key(TuiKey::Enter, &snap, None, Some("s-tree"), false, 16);
    assert!(matches!(
        nav_actions.as_slice(),
        [TuiAction::NavigateTreeEntry {
            session_id,
            entry_id,
            summarize: true,
            custom_instructions: None,
        }] if session_id == "s-tree" && entry_id == "u1"
    ));

    // Esc while navigating aborts and stays in tree panel
    let abort_actions = engine.handle_key(TuiKey::Escape, &snap, None, Some("s-tree"), false, 16);
    assert!(matches!(
        abort_actions.as_slice(),
        [TuiAction::AbortTreeNavigate { session_id }] if session_id == "s-tree"
    ));
    assert!(engine.has_tree_panel());
    assert_eq!(
        engine.tree_panel.as_ref().unwrap().modal,
        cst_tui::TreeModalState::None
    );

    // Esc again closes tree panel cleanly
    engine.handle_key(TuiKey::Escape, &snap, None, Some("s-tree"), false, 16);
    assert!(!engine.has_tree_panel());
}

#[test]
fn tui_optimistic_echo_compact_spacers_completion_gap_and_standalone_runbook() {
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let mut engine = TuiEngine::new(96, 26);

    // 1. Optimistic send stays rendered across accept -> SSE gap without disappearing
    engine.begin_optimistic_send(None, "检查 C 盘临时目录".to_owned(), 0);
    let empty_ctx = make_render_ctx(&snap, None, None, &draft, &[], ResolvedTuiTheme::Dark);
    engine.resize_and_render(96, 26, &empty_ctx);
    let frame0 = buffer_to_text(&engine);
    assert!(frame0.contains("检查 C 盘临时目录"));
    assert!(frame0.contains("发送中…"));

    engine.mark_optimistic_send_accepted("s-rb".to_owned());
    let accepted_ctx = make_render_ctx(
        &snap,
        None,
        Some("s-rb"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(96, 26, &accepted_ctx);
    let frame1 = buffer_to_text(&engine);
    assert!(frame1.contains("检查 C 盘临时目录"));
    assert!(frame1.contains("思考中…"));
    assert!(engine.has_pending_optimistic_send());

    // 2. Once server session arrives with user message + markdown + standalone runbook:
    //    optimistic echo clears cleanly, markdown blank gaps carry `compact_spacer`,
    //    and runbook renders standalone (never hidden inside Process).
    let session = SessionViewSnapshot {
        id: "s-rb".to_owned(),
        cwd: Some(r"E:\cst-pilot".to_owned()),
        revision: 2,
        event_cursor: None,
        leaf_id: Some("e2".to_owned()),
        running: false,
        compacting: false,
        auto_retry: None,
        messages: Arc::new(vec![]),
        entries: Arc::new(vec![
            json!({
                "id": "e1",
                "message": { "role": "user", "content": "检查 C 盘临时目录" }
            }),
            json!({
                "id": "e2",
                "message": {
                    "role": "assistant",
                    "content": [
                        {
                            "type": "toolCall",
                            "id": "rb-1",
                            "name": "runbook",
                            "arguments": {
                                "title": "C 盘临时缓存清理",
                                "level": "safe",
                                "items": [
                                    {
                                        "shell": "powershell",
                                        "admin": false,
                                        "summary": "清理用户 Temp",
                                        "command": "Remove-Item $env:TEMP\\* -Recurse -Force"
                                    }
                                ]
                            }
                        },
                        {
                            "type": "text",
                            "text": "第一段说明。\n\n第二段说明。"
                        }
                    ]
                }
            }),
            json!({
                "id": "e3",
                "message": {
                    "role": "toolResult",
                    "toolCallId": "rb-1",
                    "toolName": "runbook",
                    "isError": false,
                    "content": [{"type": "text", "text": "ok"}],
                    "details": {
                        "runbook": {
                            "action": "planned",
                            "version": 1,
                            "level": "safe",
                            "title": "C 盘临时缓存清理",
                            "commands": [
                                {
                                    "shell": "powershell",
                                    "admin": false,
                                    "summary": "清理用户 Temp",
                                    "command": "Remove-Item $env:TEMP\\* -Recurse -Force"
                                }
                            ]
                        }
                    }
                }
            }),
        ]),
        context_usage: None,
        usage: None,
        queue: None,
        ui: None,
        bitlocker: None,
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::new()),
        active_turn_started_ms: None,
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
        estimated_bytes: 0,
    };
    let live_ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-rb"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(96, 30, &live_ctx);
    assert!(!engine.has_pending_optimistic_send());

    let screen = buffer_to_text(&engine);
    assert!(
        screen.contains("C 盘临时缓存清理") && screen.contains(cst_tui::icons::COD_FILE),
        "standalone runbook title + file icon:\n{screen}"
    );
    assert!(screen.contains("安全"), "safety tier label:\n{screen}");
    assert!(
        !screen.contains("复制全部") && !screen.contains("全部复制"),
        "copy-all button must never appear on runbook:\n{screen}"
    );
    assert!(
        screen.contains(cst_tui::icons::COD_COPY) && screen.contains(cst_tui::icons::COD_DOWNLOAD),
        "icon-only per-step copy and footer download actions:\n{screen}"
    );
    assert!(
        screen.contains("Remove-Item $env:TEMP\\*"),
        "command body visible without expanding Process:\n{screen}"
    );
    assert!(
        !screen.contains("次工具调用"),
        "runbook must not be hidden inside Process fold:\n{screen}"
    );
    assert!(
        engine.conv_visible_rows().iter().any(|r| {
            r.meta
                .card_border
                .is_some_and(|cb| cb.color == TuiPalette::dark().runbook_border_safe)
        }),
        "safe runbook card must emit #30623E safety outer border"
    );

    // Clicking per-step copy flips that step's icon in-place to COD_CHECK without changing width
    let copy_hit = engine
        .hit_regions()
        .iter()
        .find(|h| {
            matches!(
                &h.action,
                cst_tui::HitAction::CopyText { key, .. } if key == "runbook-rb-1-cmd-0"
            )
        })
        .expect("step 0 copy hit region")
        .rect;
    let copy_actions = engine.mouse_down(copy_hit.x, copy_hit.y);
    assert!(matches!(
        copy_actions.first(),
        Some(TuiAction::CopyToClipboard(cmd)) if cmd.contains("Remove-Item")
    ));
    engine.resize_and_render(96, 30, &live_ctx);
    let copied_screen = buffer_to_text(&engine);
    assert!(
        copied_screen.contains(cst_tui::icons::COD_CHECK),
        "clicking runbook step copy must flip icon in-place to check:\n{copied_screen}"
    );

    // Markdown paragraph gap carries compact_spacer flag
    let conv = engine.conv_rect();
    assert!(
        (conv.y..conv.bottom()).any(|y| engine.row_meta(y).compact_spacer),
        "expected compact_spacer row between paragraphs"
    );

    // Recording export switches runbook action in place to COD_EXTERNAL_LINK + filename/dir
    engine.record_exported_runbook(
        "rb-1".to_owned(),
        cst_client::tool_presenter::RunbookDeliveryView {
            name: "C盘临时缓存清理.txt".to_owned(),
            file: r"C:\Users\Tim\Desktop\C盘临时缓存清理.txt".to_owned(),
            level: "安全".to_owned(),
            count: Some(1),
        },
    );
    engine.resize_and_render(96, 30, &live_ctx);
    let exported_screen = buffer_to_text(&engine);
    assert!(
        exported_screen.contains(cst_tui::icons::COD_EXTERNAL_LINK)
            && exported_screen.contains("安全 · 已导出"),
        "exported state must show header status and external-link icon:\n{exported_screen}"
    );
    assert!(
        exported_screen.contains("C盘临时缓存清理.txt")
            && exported_screen.contains(r"C:\Users\Tim\Desktop\"),
        "exported footer must split filename and directory cleanly:\n{exported_screen}"
    );

    // 3. `/` completion sits directly beneath composer without a full blank grid row
    engine.handle_key(
        TuiKey::Char('/'),
        &snap,
        Some(&session),
        Some("s-rb"),
        false,
        16,
    );
    engine.resize_and_render(96, 30, &live_ctx);
    assert_eq!(
        engine.completion_rect().y,
        engine.editor_rect().bottom(),
        "completion slot must attach directly beneath composer border"
    );
}

#[test]
fn tui_visual_scroll_fills_full_viewport_at_top_and_keeps_badge_outside_rows() {
    let mut entries = Vec::new();
    for i in 0..14 {
        entries.push(serde_json::json!({
            "id": format!("u-{i}"),
            "type": "message",
            "message": { "role": "user", "content": format!("第 {i} 轮提问") }
        }));
        entries.push(serde_json::json!({
            "id": format!("a-{i}"),
            "type": "message",
            "message": {
                "role": "assistant",
                "content": [{
                    "type": "text",
                    "text": format!("### 节 {i}\n\n段落一内容 {i}。\n\n段落二内容 {i}。\n\n- 要点 A{i}\n- 要点 B{i}")
                }]
            }
        }));
    }
    let session = SessionViewSnapshot {
        id: "s-scroll-full".to_owned(),
        cwd: Some(r"E:\cst-pilot".to_owned()),
        revision: 1,
        event_cursor: None,
        leaf_id: Some("a-13".to_owned()),
        running: false,
        compacting: false,
        auto_retry: None,
        messages: Arc::new(Vec::new()),
        entries: Arc::new(entries),
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::new()),
        queue: None,
        ui: None,
        bitlocker: None,
        context_usage: None,
        usage: None,
        active_turn_started_ms: None,
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
        estimated_bytes: 0,
    };
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-scroll-full"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    let mut engine = TuiEngine::new(96, 30);
    engine.resize_and_render(96, 30, &ctx);

    let max_vis = engine.conv_max_visual_top_rows();
    assert!(max_vis > 20.0, "expected long scrollable conversation");
    let vp_units = (engine.conv_viewport_rows() * 2) as f32;

    // Sweep top (`0.0`), near-top (`0.35`, `1.2`, `2.5`), mid, and near-bottom:
    // viewport must ALWAYS be filled completely to the bottom with zero missing text,
    // rows must be strictly contiguous in half-row units, and `回到底部` must stay out
    // of `conv_visible_rows()` while `scroll_to_bottom_badge()` remains steadily present.
    for pos in [
        0.0,
        0.35,
        1.2,
        2.5,
        max_vis * 0.5,
        max_vis - 1.5,
        max_vis - 0.4,
    ] {
        engine.set_scroll_visual_pos_rows(pos);
        engine.resize_and_render(96, 30, &ctx);

        let vis = engine.conv_visible_rows();
        assert!(
            !vis.is_empty(),
            "visible rows must not be empty at pos={pos}"
        );
        assert!(
            vis[0].y_units_rel <= 0.01,
            "first visible row must start at or above viewport top at pos={pos}: {}",
            vis[0].y_units_rel
        );
        let last = vis.last().unwrap();
        let bottom_u = last.y_units_rel + f32::from(last.height_units);
        assert!(
            bottom_u >= vp_units - 0.05,
            "viewport bottom must be completely filled at pos={pos}: bottom_u={bottom_u} < vp_units={vp_units}"
        );
        for pair in vis.windows(2) {
            let expected_next = pair[0].y_units_rel + f32::from(pair[0].height_units);
            assert!(
                (pair[1].y_units_rel - expected_next).abs() < 0.01,
                "adjacent visible rows must meet seamlessly at pos={pos}"
            );
        }
        for row in vis {
            let mut txt = String::new();
            for x in 0..row.buffer.area.width {
                txt.push_str(row.buffer[(x, 0)].symbol());
            }
            assert!(
                !txt.contains("回到底部"),
                "scroll badge must never be baked into scrolling conv_visible_rows at pos={pos}: {txt}"
            );
        }
        let badge = engine
            .scroll_to_bottom_badge()
            .unwrap_or_else(|| panic!("expected fixed scroll-to-bottom badge at pos={pos}"));
        assert!(badge.below_lines >= 1);
    }

    // Returning to bottom clears the badge cleanly
    engine.scroll_to_bottom();
    engine.resize_and_render(96, 30, &ctx);
    assert_eq!(engine.scroll_mode, TuiScrollMode::FollowBottom);
    assert!(engine.scroll_to_bottom_badge().is_none());
}

#[test]
fn runbook_all_safety_tiers_and_monochrome_slots_match_pen_contract() {
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let palette = TuiPalette::dark();

    let render_case = |running: bool,
                       is_error: bool,
                       level_label: Option<&str>,
                       version: Option<u64>,
                       delivery_file: Option<&str>,
                       error_text: Option<&str>,
                       commands: Vec<serde_json::Value>| {
        let mut entries = vec![json!({
            "id": "e1",
            "message": {
                "role": "assistant",
                "content": [{
                    "type": "toolCall",
                    "id": "rb-case",
                    "name": "runbook",
                    "arguments": { "title": "系统休眠与网络修复" }
                }]
            }
        })];
        if !running {
            let mut rb = json!({
                "action": if delivery_file.is_some() { "delivered" } else { "planned" },
                "title": "系统休眠与网络修复",
                "commands": commands,
            });
            if let Some(lbl) = level_label {
                rb["levelLabel"] = json!(lbl);
            }
            if let Some(v) = version {
                rb["version"] = json!(v);
            }
            if let Some(file) = delivery_file {
                rb["file"] = json!(file);
            }
            if let Some(err) = error_text {
                rb["error"] = json!(err);
            }
            entries.push(json!({
                "id": "e2",
                "message": {
                    "role": "toolResult",
                    "toolCallId": "rb-case",
                    "toolName": "runbook",
                    "isError": is_error,
                    "content": [{"type": "text", "text": error_text.unwrap_or("ok")}],
                    "details": { "runbook": rb }
                }
            }));
        }
        let session = SessionViewSnapshot {
            id: "s-rb-matrix".to_owned(),
            cwd: Some(r"E:\cst-pilot".to_owned()),
            revision: 1,
            event_cursor: None,
            leaf_id: Some("e2".to_owned()),
            running,
            compacting: false,
            auto_retry: None,
            messages: Arc::new(vec![]),
            entries: Arc::new(entries),
            context_usage: None,
            usage: None,
            queue: None,
            ui: None,
            bitlocker: None,
            streaming_assistant: None,
            active_tools: Arc::new(BTreeMap::new()),
            active_turn_started_ms: None,
            runbook_executions: Arc::new(Vec::new()),
            runbook_exec_available: true,
            estimated_bytes: 0,
        };
        let mut engine = TuiEngine::new(92, 34);
        let ctx = make_render_ctx(
            &snap,
            Some(&session),
            Some("s-rb-matrix"),
            &draft,
            &[],
            ResolvedTuiTheme::Dark,
        );
        engine.resize_and_render(92, 34, &ctx);
        let screen = buffer_to_text(&engine);
        let border = engine
            .conv_visible_rows()
            .iter()
            .find_map(|r| r.meta.card_border.map(|cb| cb.color))
            .expect("runbook card must emit outer card_border");
        (engine, screen, border)
    };

    // 1. Running (`oas44`): neutral `$border-strong`, `生成中`, skeleton body
    let (_, s_run, b_run) = render_case(true, false, None, None, None, None, vec![]);
    assert_eq!(b_run, palette.border_strong);
    assert!(s_run.contains("生成中") && s_run.contains("正在整理修复步骤与命令…"));

    // 2. Low risk (`hayR9`): `#2E5787` border, localized `较安全`, monochrome command slot
    let (e_low, s_low, b_low) = render_case(
        false,
        false,
        Some("较安全"),
        Some(1),
        None,
        None,
        vec![json!({
            "shell": "cmd",
            "admin": true,
            "summary": "关闭系统休眠并删除休眠文件，释放约 31.8 GB，快速启动同步停用。",
            "command": "powercfg /hibernate off"
        })],
    );
    assert_eq!(b_low, palette.runbook_border_low);
    assert!(s_low.contains("较安全") && !s_low.contains("· v1"));
    assert!(!s_low.contains("核对后可导出"));
    // Verify command slot cells use strictly monochrome `$text-primary` / `$text-secondary`
    let surface_bg = palette.bg_surface.to_ratatui();
    let allowed_fgs = [
        palette.text_primary.to_ratatui(),
        palette.text_secondary.to_ratatui(),
    ];
    for row in e_low.conv_visible_rows() {
        for x in 0..row.buffer.area.width {
            let cell = &row.buffer[(x, 0)];
            if cell.bg == surface_bg && !cell.symbol().trim().is_empty() {
                assert!(
                    allowed_fgs.contains(&cell.fg),
                    "command slot must remain monochrome (got {:?} for {:?})",
                    cell.fg,
                    cell.symbol()
                );
            }
        }
    }

    // 3. Confirm v2 (`L0rz3`): `#6F4E1F` border, `需确认 · v2`, consent footer, download icon
    let (_, s_cfg, b_cfg) = render_case(
        false,
        false,
        Some("需确认"),
        Some(2),
        None,
        None,
        vec![json!({
            "shell": "cmd",
            "admin": true,
            "summary": "重置 Winsock 与 TCP/IP 协议栈修复断网；执行后需重启，静态 IP 须重填。",
            "command": "netsh winsock reset && netsh int ip reset"
        })],
    );
    assert_eq!(b_cfg, palette.runbook_border_confirm);
    assert!(s_cfg.contains("需确认 · v2"));
    assert!(s_cfg.contains("执行前须经机主知情同意"));
    assert!(s_cfg.contains(cst_tui::icons::COD_DOWNLOAD));

    // 4. Write error (`i9rmP9`): `#8B3531` border, `写入失败`, error footer, no download icon
    let (_, s_err, b_err) = render_case(
        false,
        true,
        Some("较安全"),
        Some(1),
        None,
        Some("清单写入失败：artifacts 目录无写入权限，可直接复制上方命令。"),
        vec![json!({
            "shell": "cmd",
            "admin": true,
            "summary": "关闭系统休眠并删除 C:\\hiberfil.sys。",
            "command": "powercfg /hibernate off"
        })],
    );
    assert_eq!(b_err, palette.runbook_border_error);
    assert!(s_err.contains("写入失败"));
    assert!(s_err.contains("artifacts 目录无写入权限"));
    assert!(!s_err.contains(cst_tui::icons::COD_DOWNLOAD));

    // 5. Exported confirm (`JN24s`): keeps `#6F4E1F` border, `需确认 · 已导出`, 2-line file/dir + external-link
    let (_, s_exp, b_exp) = render_case(
        false,
        false,
        Some("需确认"),
        Some(2),
        Some("artifacts/2026-12-05/runbook/02-需确认-系统休眠与网络修复-v2.txt"),
        None,
        vec![json!({
            "shell": "powershell",
            "admin": true,
            "summary": "暂停更新服务并清空下载缓存。",
            "command": "Stop-Service wuauserv; Start-Service wuauserv"
        })],
    );
    assert_eq!(b_exp, palette.runbook_border_confirm);
    assert!(s_exp.contains("需确认 · 已导出"));
    assert!(s_exp.contains("02-需确认-系统休眠与网络修复-v2.txt"));
    assert!(s_exp.contains("artifacts/2026-12-05/runbook/"));
    assert!(s_exp.contains(cst_tui::icons::COD_EXTERNAL_LINK));
}

#[test]
fn tui_markdown_plain_tree_code_block_has_no_false_syntax_coloring() {
    let palette = TuiPalette::dark();
    let md = concat!(
        "```text\n",
        "├── artifacts/              # 现场交付产物区\n",
        "│   └── <日期>/runbook/*.txt   # UTF-8 BOM + CRLF 命令清单\n",
        "├── design/                 # 109.9 MB\n",
        "└── .git/                   # 72.4 MB\n",
        "```\n",
    );
    let rendered = cst_tui::render_markdown_lines(md, 96, palette);
    let body_lines: Vec<_> = rendered
        .iter()
        .filter(|l| {
            let text: String = l.line.spans.iter().map(|s| s.content.as_ref()).collect();
            text.contains("artifacts/")
                || text.contains("/runbook/*.txt")
                || text.contains("design/")
                || text.contains(".git/")
        })
        .collect();
    assert_eq!(body_lines.len(), 4);
    let expected_fg = Some(palette.text_primary.to_ratatui());
    for line in body_lines {
        for span in &line.line.spans {
            if !span.content.trim().is_empty() {
                assert_eq!(
                    span.style.fg, expected_fg,
                    "plain text code block span {:?} must use $text-primary, got {:?}",
                    span.content, span.style.fg
                );
            }
        }
    }
}

#[test]
fn tui_tree_short_viewport_out_of_order_load_and_key_fold_priority() {
    let mut engine = TuiEngine::new(96, 26);
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();

    let running_session = SessionViewSnapshot {
        id: "s-tree-fix".to_owned(),
        cwd: Some(r"E:\cst-pilot".to_owned()),
        revision: 1,
        event_cursor: None,
        leaf_id: Some("a2".to_owned()),
        running: true,
        compacting: false,
        auto_retry: None,
        messages: Arc::new(Vec::new()),
        entries: Arc::new(vec![
            serde_json::json!({
                "id": "u1",
                "type": "message",
                "message": { "role": "user", "content": "排查蓝屏" }
            }),
            serde_json::json!({
                "id": "a1",
                "type": "message",
                "message": { "role": "assistant", "content": "第一行\n第二行\n第三行\n第四行\n第五行\n第六行" }
            }),
        ]),
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::new()),
        queue: None,
        ui: None,
        bitlocker: None,
        context_usage: None,
        usage: None,
        active_turn_started_ms: None,
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
        estimated_bytes: 0,
    };

    engine.editor.insert_str("/tree");
    let _ = engine.handle_key(
        TuiKey::Enter,
        &snap,
        Some(&running_session),
        Some("s-tree-fix"),
        false,
        16,
    );
    let seq1 = engine.current_tree_load_seq().expect("tree load seq");

    let large_payload = serde_json::json!({
        "leafId": "a3",
        "entries": [
            { "entry": { "id": "u1", "parentId": null, "type": "message", "message": { "role": "user", "content": "排查蓝屏" } } },
            { "entry": { "id": "a1", "parentId": "u1", "type": "message", "message": { "role": "assistant", "content": "发现网卡驱动问题" } } },
            { "entry": { "id": "u2", "parentId": "a1", "type": "message", "message": { "role": "user", "content": "分支A更新驱动" } } },
            { "entry": { "id": "a2", "parentId": "u2", "type": "message", "message": { "role": "assistant", "content": "已完成驱动排查" } } },
            { "entry": { "id": "u3", "parentId": "a1", "type": "message", "message": { "role": "user", "content": "分支B查内存" } } },
            { "entry": { "id": "a3", "parentId": "u3", "type": "message", "message": { "role": "assistant", "content": "内存无异常" } } }
        ]
    });
    assert!(engine.apply_session_tree_for_seq("s-tree-fix", seq1, &large_payload));
    // P0-01: Rendering `/tree` at every short grid height `6..=16` must never panic.
    let ctx = make_render_ctx(
        &snap,
        Some(&running_session),
        Some("s-tree-fix"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    for h in 6..=16u16 {
        engine.resize_and_render(96, h, &ctx);
        assert!(engine.conv_rect().bottom() <= h);
        if let Some(tr) = engine.tree_rect() {
            assert!(tr.bottom() <= h);
        }
    }

    // P0-02: Applying a smaller payload onto a panel whose selected_index points to the old tail
    // must not panic, and a stale load_seq after reopen must be rejected.
    let small_payload = serde_json::json!({
        "leafId": "u1",
        "entries": [
            { "entry": { "id": "u1", "parentId": null, "type": "message", "message": { "role": "user", "content": "排查蓝屏" } } }
        ]
    });
    engine.apply_session_tree("s-tree-fix", &small_payload);
    assert_eq!(engine.tree_panel.as_ref().unwrap().visible_count(), 1);
    engine.close_tree_panel();
    engine.editor.insert_str("/tree");
    let _ = engine.handle_key(
        TuiKey::Enter,
        &snap,
        Some(&running_session),
        Some("s-tree-fix"),
        false,
        16,
    );
    let seq2 = engine.current_tree_load_seq().expect("new load seq");
    assert_ne!(seq1, seq2);
    assert!(engine.apply_session_tree_for_seq("s-tree-fix", seq2, &large_payload));
    assert!(
        !engine.apply_session_tree_for_seq("s-tree-fix", seq1, &small_payload),
        "stale tree GET seq1 must be ignored"
    );
    assert_eq!(engine.tree_panel.as_ref().unwrap().visible_count(), 6);

    // P1-02: Render at normal height so fold buttons and rows have valid hit regions.
    engine.resize_and_render(96, 26, &ctx);

    // P1-02a: PageDown/PageUp moves tree selection instead of scrolling conversation.
    let _ = engine.handle_key(
        TuiKey::Home,
        &snap,
        Some(&running_session),
        Some("s-tree-fix"),
        false,
        16,
    );
    assert_eq!(engine.tree_panel.as_ref().unwrap().selected_index, 0);
    let _ = engine.handle_key(
        TuiKey::PageDown,
        &snap,
        Some(&running_session),
        Some("s-tree-fix"),
        false,
        16,
    );
    let after_pgdn = engine.tree_panel.as_ref().unwrap().selected_index;
    assert!(
        after_pgdn > 0,
        "PageDown must advance tree selection when /tree is open"
    );
    let _ = engine.handle_key(
        TuiKey::PageUp,
        &snap,
        Some(&running_session),
        Some("s-tree-fix"),
        false,
        16,
    );
    assert!(
        engine.tree_panel.as_ref().unwrap().selected_index < after_pgdn,
        "PageUp must page tree selection back up when /tree is open"
    );

    // P1-02b: Ctrl+C copies selected tree node and MUST NOT emit AbortSession even when running.
    let copy_actions = engine.handle_key(
        TuiKey::CtrlC,
        &snap,
        Some(&running_session),
        Some("s-tree-fix"),
        false,
        16,
    );
    assert!(
        copy_actions
            .iter()
            .any(|a| matches!(a, TuiAction::CopyToClipboard(t) if t.contains("排查蓝屏"))),
        "Ctrl+C must copy selected tree node"
    );
    assert!(
        !copy_actions
            .iter()
            .any(|a| matches!(a, TuiAction::AbortSession(_))),
        "Ctrl+C in /tree must never abort a running session"
    );

    // P1-02c: Clicking the `⊟` fold glyph on `a1` toggles fold instead of only selecting the row.
    engine.resize_and_render(96, 26, &ctx);
    let buf = engine.buffer();
    let tree_rect = engine.tree_rect().expect("tree_rect");
    let mut fold_pos = None;
    for y in tree_rect.y..tree_rect.bottom() {
        for x in tree_rect.x..tree_rect.right() {
            if buf[(x, y)].symbol() == "⊟" {
                fold_pos = Some((x, y));
                break;
            }
        }
        if fold_pos.is_some() {
            break;
        }
    }
    let (fx, fy) = fold_pos.expect("expected foldable `⊟` glyph in rendered tree");
    let visible_before_click = engine.tree_panel.as_ref().unwrap().visible_count();
    let _ = engine.mouse_down(fx, fy);
    assert!(
        engine.tree_panel.as_ref().unwrap().visible_count() < visible_before_click,
        "clicking `⊟` fold glyph must fold children instead of being eaten by TreeSelectRow"
    );
}

#[test]
fn tui_copy_conv_selection_preserves_trailing_space_before_soft_wrap() {
    // Choose a width where `"alpha beta gamma"` wraps right after `"alpha "` so the ASCII space
    // sits at the end of line 1 inside `copy.text` (not only `hidden_trailing_spaces`).
    let session = SessionViewSnapshot {
        id: "s-copy-space".to_owned(),
        cwd: Some(r"E:\cst-pilot".to_owned()),
        revision: 1,
        event_cursor: None,
        leaf_id: Some("a1".to_owned()),
        running: false,
        compacting: false,
        auto_retry: None,
        messages: Arc::new(Vec::new()),
        entries: Arc::new(vec![serde_json::json!({
            "id": "a1",
            "type": "message",
            "message": {
                "role": "assistant",
                "content": [{ "type": "text", "text": "aaaa bbbb cccc dddd eeee ffff gggg hhhh iiii jjjj kkkk" }]
            }
        })]),
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::new()),
        queue: None,
        ui: None,
        bitlocker: None,
        context_usage: None,
        usage: None,
        active_turn_started_ms: None,
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
        estimated_bytes: 0,
    };
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-copy-space"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    let mut engine = TuiEngine::new(40, 20);
    engine.resize_and_render(40, 20, &ctx);

    let first_idx = engine
        .conv_visible_rows()
        .iter()
        .find(|r| r.buffer.content.iter().any(|c| c.symbol() == "a"))
        .expect("first wrapped line")
        .line_idx;
    let last_idx = engine
        .conv_visible_rows()
        .iter()
        .rev()
        .find(|r| r.buffer.content.iter().any(|c| c.symbol() == "k"))
        .expect("last wrapped line")
        .line_idx;
    assert!(
        last_idx > first_idx,
        "text must wrap across multiple lines at width 40"
    );

    let _ = engine.mouse_down_conv(0, first_idx);
    engine.mouse_move_conv(39, last_idx);
    let _ = engine.release_mouse_conv(Some((39, last_idx)));
    let actions = engine.handle_key(
        TuiKey::CtrlC,
        &snap,
        Some(&session),
        Some("s-copy-space"),
        false,
        16,
    );
    let copied = actions
        .iter()
        .find_map(|a| match a {
            TuiAction::CopyToClipboard(text) => Some(text.as_str()),
            _ => None,
        })
        .expect("Ctrl+C must copy dragged conversation selection");
    assert_eq!(
        copied, "aaaa bbbb cccc dddd eeee ffff gggg hhhh iiii jjjj kkkk",
        "soft-wrapped drag copy must preserve all inter-word spaces"
    );
}

#[test]
fn tui_pinned_scroll_near_tall_runbook_stays_anchored_on_streaming_rebuild() {
    let mut entries = Vec::new();
    for i in 0..8 {
        entries.push(serde_json::json!({
            "id": format!("u-{i}"),
            "type": "message",
            "message": { "role": "user", "content": format!("第 {i} 轮排查问题") }
        }));
        entries.push(serde_json::json!({
            "id": format!("a-{i}"),
            "type": "message",
            "message": { "role": "assistant", "content": format!("第 {i} 轮排查结论正文。") }
        }));
    }
    entries.push(serde_json::json!({
        "id": "a-rb",
        "type": "message",
        "message": {
            "role": "assistant",
            "content": [{
                "type": "toolCall",
                "id": "call-rb-tall",
                "name": "runbook",
                "arguments": { "action": "plan", "title": "系统诊断与清理", "level": "safe" }
            }]
        }
    }));
    entries.push(serde_json::json!({
        "id": "tr-rb",
        "type": "message",
        "message": {
            "role": "toolResult",
            "toolCallId": "call-rb-tall",
            "toolName": "runbook",
            "details": {
                "runbook": {
                    "runbookId": "rb-tall",
                    "version": 1,
                    "title": "系统诊断与清理",
                    "level": "safe",
                    "levelLabel": "安全",
                    "action": "planned",
                    "commands": [
                        { "shell": "powershell", "admin": false, "summary": "检查磁盘", "command": "Get-PSDrive C" },
                        { "shell": "powershell", "admin": false, "summary": "检查网络", "command": "ipconfig /all" },
                        { "shell": "powershell", "admin": false, "summary": "检查服务", "command": "Get-Service wuauserv" }
                    ]
                }
            }
        }
    }));

    let mut session = SessionViewSnapshot {
        id: "s-tall-anchor".to_owned(),
        cwd: Some(r"E:\cst-pilot".to_owned()),
        revision: 1,
        event_cursor: None,
        leaf_id: Some("tr-rb".to_owned()),
        running: true,
        compacting: false,
        auto_retry: None,
        messages: Arc::new(Vec::new()),
        entries: Arc::new(entries),
        streaming_assistant: Some(serde_json::json!({
            "role": "assistant",
            "content": [{ "type": "text", "text": "正在总结结果…" }]
        })),
        active_tools: Arc::new(BTreeMap::new()),
        queue: None,
        ui: None,
        bitlocker: None,
        context_usage: None,
        usage: None,
        active_turn_started_ms: None,
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
        estimated_bytes: 0,
    };
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let mut engine = TuiEngine::new(90, 22);
    let ctx1 = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-tall-anchor"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(90, 22, &ctx1);

    // Scroll up 2.3 rows from bottom so we are pinned near the tall runbook block with sub-row offset.
    let target_pos = (engine.scroll_visual_pos_rows() - 2.3).max(0.0);
    engine.set_scroll_visual_pos_rows(target_pos);
    engine.resize_and_render(90, 22, &ctx1);
    let pos_before = engine.scroll_visual_pos_rows();

    // Streaming delta appends new text at bottom, triggering a full conversation rebuild.
    session.revision = 2;
    session.streaming_assistant = Some(serde_json::json!({
        "role": "assistant",
        "content": [{ "type": "text", "text": "正在总结结果…\n\n新增一条最终建议。" }]
    }));
    let ctx2 = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-tall-anchor"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(90, 22, &ctx2);
    let pos_after = engine.scroll_visual_pos_rows();

    assert!(
        (pos_after - pos_before).abs() < 0.25,
        "pinned visual scroll near tall runbook must stay anchored on rebuild: before={pos_before}, after={pos_after}"
    );
}

#[test]
fn tui_selection_copy_supports_tables_tools_thinking_help_errors_and_code_fences() {
    let md = "联网搜索当前不可用\n\n| 调用 | 结果 |\n|---|---|\n| web_search | 失败 |\n\n```powershell\nResolve-DnsName example.com\n```";
    let session = SessionViewSnapshot {
        id: "s-copy-all".to_owned(),
        cwd: Some(r"E:\cst-pilot".to_owned()),
        revision: 1,
        event_cursor: None,
        leaf_id: Some("a1".to_owned()),
        running: false,
        compacting: false,
        auto_retry: None,
        messages: Arc::new(Vec::new()),
        entries: Arc::new(vec![
            serde_json::json!({
                "id": "a1",
                "type": "message",
                "message": {
                    "role": "assistant",
                    "content": [
                        { "type": "thinking", "thinking": "先检查解析地址是否命中代理段" },
                        {
                            "type": "toolCall",
                            "id": "tc-1",
                            "name": "web_search",
                            "arguments": { "query": "example" }
                        },
                        { "type": "text", "text": md }
                    ],
                    "errorMessage": "网络策略禁止访问本机或内网地址"
                }
            }),
            serde_json::json!({
                "id": "tr-1",
                "type": "message",
                "message": {
                    "role": "toolResult",
                    "toolCallId": "tc-1",
                    "toolName": "web_search",
                    "isError": true,
                    "content": [{ "type": "text", "text": "网络策略禁止访问本机或内网地址" }]
                }
            }),
        ]),
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::new()),
        queue: None,
        ui: None,
        bitlocker: None,
        context_usage: None,
        usage: None,
        active_turn_started_ms: None,
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
        estimated_bytes: 0,
    };
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let mut engine = TuiEngine::new(96, 42);
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-copy-all"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(96, 42, &ctx);

    let find_row = |engine: &TuiEngine, needle: &str| -> usize {
        engine
            .conv_visible_rows()
            .iter()
            .find(|r| {
                let mut row_str = String::new();
                let mut x = 0u16;
                while x < r.buffer.area.width {
                    let sym = r.buffer[(x, 0)].symbol();
                    if !sym.is_empty() {
                        row_str.push_str(sym);
                        let w = unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                        x = x.saturating_add(w);
                    } else {
                        x = x.saturating_add(1);
                    }
                }
                row_str.contains(needle)
            })
            .unwrap_or_else(|| panic!("expected row containing {needle:?}"))
            .line_idx
    };

    let copy_lines = |engine: &mut TuiEngine, start: usize, end: usize, key: TuiKey| -> String {
        let _ = engine.mouse_down_conv(0, start);
        engine.mouse_move_conv(95, end);
        let _ = engine.release_mouse_conv(Some((95, end)));
        let actions = engine.handle_key(key, &snap, Some(&session), Some("s-copy-all"), false, 16);
        actions
            .into_iter()
            .find_map(|a| match a {
                TuiAction::CopyToClipboard(t) => Some(t),
                _ => None,
            })
            .unwrap_or_default()
    };

    // 1. Markdown table row (`copy_slice: None` fallback) keeps symmetric `│ ... │`
    let table_line = find_row(&engine, "web_search");
    let copied_table = copy_lines(&mut engine, table_line, table_line, TuiKey::CtrlC);
    assert!(
        copied_table.contains("web_search") && copied_table.contains("失败"),
        "table row copy must extract visible text: {copied_table:?}"
    );
    assert!(
        copied_table.starts_with('│') && copied_table.ends_with('│'),
        "table row copy must keep symmetric borders: {copied_table:?}"
    );

    // 2. Code block fence + body + closing fence copies cleanly without trailing copy glyph
    let fence_start = find_row(&engine, "```powershell");
    let code_body = find_row(&engine, "Resolve-DnsName");
    let copied_code = copy_lines(&mut engine, fence_start, code_body + 1, TuiKey::CtrlShiftC);
    assert_eq!(
        copied_code,
        "```powershell\nResolve-DnsName example.com\n```"
    );

    // 3. Assistant error headline + expanded raw detail copy cleanly
    let err_line = find_row(&engine, "服务响应异常");
    let copied_err = copy_lines(&mut engine, err_line, err_line, TuiKey::CtrlC);
    assert!(
        copied_err.contains("服务响应异常"),
        "assistant error headline must copy: {copied_err:?}"
    );
    let detail_toggle = find_row(&engine, "详情");
    let _ = engine.mouse_down_conv(3, detail_toggle);
    let _ = engine.release_mouse_conv(Some((3, detail_toggle)));
    engine.resize_and_render(96, 42, &ctx);
    let detail_line = find_row(&engine, "网络策略禁止访问本机或内网地址");
    let copied_detail = copy_lines(&mut engine, detail_line, detail_line, TuiKey::CtrlC);
    assert!(
        copied_detail.contains("网络策略禁止访问本机或内网地址"),
        "expanded assistant error detail must copy: {copied_detail:?}"
    );

    // 4. Expanded Process group (thinking + tool header) copies cleanly without PUA chrome
    let proc_line = find_row(&engine, "已完成 1 次工具调用");
    let _ = engine.mouse_down_conv(3, proc_line);
    let _ = engine.release_mouse_conv(Some((3, proc_line)));
    engine.resize_and_render(96, 42, &ctx);
    let think_line = find_row(&engine, "先检查解析地址是否命中代理段");
    let copied_think = copy_lines(&mut engine, think_line, think_line, TuiKey::CtrlC);
    assert_eq!(copied_think, "先检查解析地址是否命中代理段");
    let tool_line = find_row(&engine, "web_search(");
    let copied_tool = copy_lines(&mut engine, tool_line, tool_line, TuiKey::CtrlC);
    assert!(
        copied_tool.contains("web_search")
            && !copied_tool
                .chars()
                .any(|c| ('\u{E000}'..='\u{F8FF}').contains(&c)),
        "tool call header must copy cleanly without PUA glyph: {copied_tool:?}"
    );

    // 5. Local `/help` notice copies cleanly via `copy_slice`
    engine.editor.insert_str("/help");
    let _ = engine.handle_key(
        TuiKey::Enter,
        &snap,
        Some(&session),
        Some("s-copy-all"),
        false,
        16,
    );
    engine.resize_and_render(96, 42, &ctx);
    let help_line = find_row(&engine, "内置终端命令与快捷键");
    let copied_help = copy_lines(&mut engine, help_line, help_line, TuiKey::CtrlC);
    assert_eq!(copied_help, "内置终端命令与快捷键");

    // 6. `Ctrl+Shift+C` without selection must never abort a running session; `Ctrl+C` still aborts.
    let mut running_session = session.clone();
    running_session.running = true;
    let shift_c_actions = engine.handle_key(
        TuiKey::CtrlShiftC,
        &snap,
        Some(&running_session),
        Some("s-copy-all"),
        false,
        16,
    );
    assert!(
        !shift_c_actions
            .iter()
            .any(|a| matches!(a, TuiAction::AbortSession(_))),
        "Ctrl+Shift+C must never abort a running session"
    );
    let ctrl_c_actions = engine.handle_key(
        TuiKey::CtrlC,
        &snap,
        Some(&running_session),
        Some("s-copy-all"),
        false,
        16,
    );
    assert!(
        ctrl_c_actions
            .iter()
            .any(|a| matches!(a, TuiAction::AbortSession(_))),
        "Ctrl+C without selection must abort a running session"
    );
}

#[test]
fn tui_terminal_editing_shortcuts_cover_editor_popups_tree_and_secret_input() {
    let mut engine = TuiEngine::new(90, 24);
    let snap = ClientSnapshot::default();

    // 1. Main editor: Ctrl+Backspace, Ctrl+W, Ctrl+Delete, Ctrl+U, Ctrl+K, Ctrl+Home/End, Ctrl+X
    engine.editor.insert_str("alpha beta gamma");
    engine.handle_key(TuiKey::CtrlW, &snap, None, None, false, 16);
    assert_eq!(engine.editor.text(), "alpha beta ");

    engine.handle_key(TuiKey::CtrlHome, &snap, None, None, false, 16);
    assert_eq!(engine.editor.cursor_byte(), 0);
    engine.handle_key(TuiKey::CtrlDelete, &snap, None, None, false, 16);
    assert_eq!(engine.editor.text(), " beta ");

    engine.handle_key(TuiKey::CtrlEnd, &snap, None, None, false, 16);
    engine.editor.insert_str("tail\nsecond line here");
    // Ctrl+U kills only up to start of current line
    engine.handle_key(TuiKey::CtrlLeft, &snap, None, None, false, 16);
    engine.handle_key(TuiKey::CtrlU, &snap, None, None, false, 16);
    assert_eq!(engine.editor.text(), " beta tail\nhere");
    // Second Ctrl+U at column 0 removes only the preceding newline
    engine.handle_key(TuiKey::CtrlU, &snap, None, None, false, 16);
    assert_eq!(engine.editor.text(), " beta tailhere");

    // Ctrl+K kills to end of current line
    engine.handle_key(TuiKey::CtrlK, &snap, None, None, false, 16);
    assert_eq!(engine.editor.text(), " beta tail");

    // Multi-line Ctrl+Backspace at start of line 2 removes newline without eating line 1's word
    engine.editor.insert_str("\nword");
    engine.handle_key(TuiKey::CtrlBackspace, &snap, None, None, false, 16);
    assert_eq!(engine.editor.text(), " beta tail\n");
    engine.handle_key(TuiKey::CtrlBackspace, &snap, None, None, false, 16);
    assert_eq!(engine.editor.text(), " beta tail");

    // Ctrl+A + Ctrl+X cuts draft to clipboard
    engine.handle_key(TuiKey::CtrlA, &snap, None, None, false, 16);
    let cut_actions = engine.handle_key(TuiKey::CtrlX, &snap, None, None, false, 16);
    assert_eq!(engine.editor.text(), "");
    assert!(
        cut_actions
            .iter()
            .any(|a| { matches!(a, TuiAction::CopyToClipboard(t) if t == " beta tail") })
    );

    // 2. Inline completion popup supports Ctrl+W and Ctrl+U
    engine.editor.insert_str("/model foo");
    engine.popup = Some(TuiPopup::SlashCompletion {
        replace_start: 0,
        replace_end: 6,
        items: Vec::new(),
        selected: 0,
    });
    engine.handle_key(TuiKey::CtrlW, &snap, None, None, false, 16);
    assert_eq!(engine.editor.text(), "/model ");
    engine.handle_key(TuiKey::CtrlU, &snap, None, None, false, 16);
    assert_eq!(engine.editor.text(), "");

    // 3. Modal popup supports Ctrl+W and Ctrl+U
    engine.popup = Some(TuiPopup::RenameSession {
        draft_title: "network debug note".to_owned(),
    });
    engine.handle_key(TuiKey::CtrlW, &snap, None, None, false, 16);
    match &engine.popup {
        Some(TuiPopup::RenameSession { draft_title }) => {
            assert_eq!(draft_title, "network debug ");
        }
        other => panic!("unexpected popup: {other:?}"),
    }
    engine.handle_key(TuiKey::CtrlU, &snap, None, None, false, 16);
    match &engine.popup {
        Some(TuiPopup::RenameSession { draft_title }) => assert!(draft_title.is_empty()),
        other => panic!("unexpected popup: {other:?}"),
    }
    engine.popup = None;

    // 4. `/tree` search query and CustomSummaryInput support Ctrl+Backspace / Ctrl+W / Ctrl+U
    let mut panel = cst_tui::TuiTreePanel::new_loading("s-tree".to_owned());
    panel.handle_key(TuiKey::Char('f'));
    panel.handle_key(TuiKey::Char('o'));
    panel.handle_key(TuiKey::Char('o'));
    panel.handle_key(TuiKey::Char(' '));
    panel.handle_key(TuiKey::Char('b'));
    panel.handle_key(TuiKey::Char('a'));
    panel.handle_key(TuiKey::Char('r'));
    assert_eq!(panel.active_text_input(), Some("foo bar"));
    panel.handle_key(TuiKey::CtrlBackspace);
    assert_eq!(panel.active_text_input(), Some("foo "));
    panel.handle_key(TuiKey::CtrlU);
    assert_eq!(panel.active_text_input(), Some(""));

    panel.modal = cst_tui::TreeModalState::CustomSummaryInput {
        target_id: "e1".to_owned(),
        instructions: "keep error details".to_owned(),
    };
    panel.handle_key(TuiKey::CtrlW);
    assert_eq!(panel.active_text_input(), Some("keep error "));
    panel.handle_key(TuiKey::CtrlU);
    assert_eq!(panel.active_text_input(), Some(""));
}

#[test]
fn codemode_renders_as_independent_collapsible_normal_tools_inside_process_group() {
    let mut engine = TuiEngine::new(100, 40);
    let session = SessionViewSnapshot {
        id: "s-cm".into(),
        cwd: Some(r"E:\cst-pilot".into()),
        revision: 1,
        event_cursor: None,
        leaf_id: Some("e-final".into()),
        running: false,
        compacting: false,
        auto_retry: None,
        messages: Arc::new(vec![
            json!({ "role": "user", "content": "汇总磁盘和驱动日志", "timestamp": 10 }),
            json!({
                "role": "assistant",
                "timestamp": 20,
                "content": [
                    {
                        "type": "toolCall",
                        "id": "cm-1",
                        "name": "codemode",
                        "arguments": { "code": "// 采集磁盘与事件\nconst d = await tools.disk({});\nreturn d;" }
                    },
                    {
                        "type": "toolCall",
                        "id": "cm-2",
                        "name": "codemode",
                        "arguments": { "code": "// 读取截图\nconst img = await tools.read({ path: \"a.png\" });\nimage(img);" }
                    }
                ]
            }),
            json!({
                "role": "toolResult",
                "toolCallId": "cm-1",
                "toolName": "codemode",
                "timestamp": 30,
                "content": [{ "type": "text", "text": "disk ok" }],
                "details": {
                    "title": "采集磁盘与事件",
                    "lineCount": 3,
                    "elapsedMs": 1100,
                    "calls": [
                        { "id": "n1", "name": "disk", "argsPreview": "{}", "status": "ok", "durationMs": 420 }
                    ]
                }
            }),
            json!({
                "role": "toolResult",
                "toolCallId": "cm-2",
                "toolName": "codemode",
                "timestamp": 40,
                "content": [
                    { "type": "text", "text": "screenshot ready" },
                    { "type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo=" }
                ],
                "details": {
                    "title": "读取截图",
                    "lineCount": 3,
                    "elapsedMs": 320,
                    "imageCount": 1,
                    "calls": [
                        { "id": "n2", "name": "read", "argsPreview": "a.png", "status": "ok", "durationMs": 80, "imageIndices": [0] }
                    ]
                }
            }),
            json!({
                "role": "assistant",
                "timestamp": 50,
                "content": [{ "type": "text", "text": "排查完成。" }]
            }),
        ]),
        entries: Arc::new(Vec::new()),
        context_usage: None,
        usage: None,
        queue: None,
        ui: None,
        bitlocker: None,
        streaming_assistant: None,
        active_tools: Arc::new(BTreeMap::new()),
        active_turn_started_ms: None,
        runbook_executions: Arc::new(Vec::new()),
        runbook_exec_available: true,
        estimated_bytes: 0,
    };
    let mut snap = ClientSnapshot::default();
    Arc::make_mut(&mut snap.loaded_sessions).insert("s-cm".into(), Arc::new(session.clone()));
    let draft = ComposerDraft::default();
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-cm"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );

    // 1. Initial render -> click the Process group header to expand it (both codemode calls stay collapsed).
    engine.resize_and_render(100, 40, &ctx);
    let proc_hit = engine
        .hit_regions()
        .iter()
        .find(
            |h| matches!(&h.action, cst_tui::HitAction::ToggleFold(id) if id.starts_with("proc-")),
        )
        .expect("process header must be clickable")
        .rect;
    let _ = engine.mouse_down(proc_hit.x, proc_hit.y);
    let _ = engine.release_mouse(Some((proc_hit.x, proc_hit.y)));
    engine.resize_and_render(100, 40, &ctx);
    let collapsed = buffer_to_text(&engine);
    assert!(
        collapsed.contains("codemode · 采集磁盘与事件"),
        "{collapsed}"
    );
    assert!(collapsed.contains("codemode · 读取截图"), "{collapsed}");
    assert!(collapsed.contains("/gui 预览"), "{collapsed}");
    assert!(
        !collapsed.contains("const d = await tools.disk"),
        "{collapsed}"
    );

    // 2. Click the first codemode call row to expand highlighted JS source + backend nested tool rows.
    let cm_hit = engine
        .hit_regions()
        .iter()
        .find(|h| matches!(&h.action, cst_tui::HitAction::ToggleFold(id) if id == "tool-cm-1"))
        .expect("codemode tool row must be clickable")
        .rect;
    let _ = engine.mouse_down(cm_hit.x, cm_hit.y);
    let _ = engine.release_mouse(Some((cm_hit.x, cm_hit.y)));
    engine.resize_and_render(100, 40, &ctx);
    let expanded = buffer_to_text(&engine);
    assert!(expanded.contains("源码 (javascript · 3 行)"), "{expanded}");
    assert!(
        expanded.contains("const d = await tools.disk"),
        "{expanded}"
    );
    assert!(expanded.contains("调用工具 (1 次)"), "{expanded}");
    assert!(expanded.contains("disk"), "{expanded}");
    assert!(expanded.contains("420ms"), "{expanded}");
}
