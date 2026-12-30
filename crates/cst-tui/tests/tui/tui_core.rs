use std::collections::BTreeMap;
use std::sync::Arc;

use cst_client::{
    ClientSnapshot, ComposerDraft, OutboxItem, OutboxItemState, SessionViewSnapshot, ThemeModeDto,
};
use cst_tui::{
    ALL_THINKING_LEVELS, BRANDING_FREEZE_AT_SECS, BrandingBannerPalette, BrandingHeaderInput,
    CellModifier, FontCommandArg, ParsedSlashCommand, ResolvedTuiTheme, Rgb, StatusBarData,
    TUI_SLASH_CATALOG, TuiAction, TuiEditor, TuiEngine, TuiKey, TuiPalette, TuiPopup,
    TuiRenderContext, TuiScrollMode, TuiSecretBuffer, filter_slash_commands, parse_slash_command,
    render_branding_header, render_markdown_lines, render_status_bar, render_status_bar_with_meta,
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
        assert!(wide_text.contains("快捷引导"));
        assert!(wide_text.contains("常用引导"));
        assert!(wide_text.contains("本地系统诊断与排障终端"));
        assert!(wide_text.contains("/help"));
        assert!(wide_text.contains("Ctrl+P"));
        assert!(wide_text.contains("/tree"));
        assert!(wide_text.contains("/context"));
        assert!(!wide_text.contains("用心服务"));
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
    // 20 commands + 12 skills = 32 total entries
    assert_eq!(TUI_SLASH_CATALOG.len(), 32);
    assert_eq!(
        parse_slash_command("/context"),
        Some(ParsedSlashCommand::Context)
    );
    let mut snap =
        SessionViewSnapshot::from_http_payload(serde_json::json!({ "id": "test-ctx" }), 1).unwrap();
    snap.context_usage = Some(serde_json::json!({
        "tokens": 68_400,
        "contextWindow": 256_000,
        "percent": 26.7,
        "source": "exact"
    }));
    snap.usage = Some(serde_json::json!({
        "cacheHitRate": 0.927,
        "sessionTotals": {
            "totalTokens": 1_710_000,
            "cacheHitRate": 0.927,
            "avgOutputTokPerSec": 191.0,
            "apiCost": { "cny": 1.72, "usd": 0.0, "pricedModels": 1, "totalModels": 1 },
            "cstoaUsed": true,
            "cstoaPoints": 680,
            "compactionCount": 1
        }
    }));
    let out = cst_tui::build_context_command_output(Some(&snap));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines.len(),
        2,
        "/context must render strictly 2 lines: {out}"
    );
    assert!(lines[0].contains("68.4k / 256.0k (26.7%)"));
    assert!(lines[1].contains("计费 1.71M"));
    assert!(lines[1].contains("缓存命中 92.7%"));
    assert!(lines[1].contains("API计费 ¥1.72"));
    assert!(lines[1].contains("CSTOA 680 积分"));
    assert!(lines[1].contains("压缩 1 次"));
    // Zero cstoa usage must omit CSTOA segment
    snap.usage = Some(serde_json::json!({
        "sessionTotals": {
            "totalTokens": 5000,
            "cacheHitRate": 0.5,
            "apiCost": { "cny": 0.0, "usd": 0.05, "pricedModels": 1, "totalModels": 1 },
            "cstoaUsed": false,
            "cstoaPoints": 0,
            "compactionCount": 0
        }
    }));
    let out_no_oa = cst_tui::build_context_command_output(Some(&snap));
    assert!(!out_no_oa.contains("CSTOA"));
    assert!(out_no_oa.contains("API计费 $0.05"));

    // R4-P1-04 & R4-P2-02: local fallback scans compactionSummary snapshots, skips error/aborted,
    // falls back to component sum when totalTokens==0, never confuses last-turn hit rate with
    // cumulative average, shows `未知` for unknown billing/CSTOA, and stays strictly 2 rows at 80 cols.
    let mut fb_snap = SessionViewSnapshot::from_http_payload(
        serde_json::json!({
            "id": "test-ctx-fallback",
            "entries": [
                {
                    "id": "e1",
                    "message": {
                        "role": "assistant",
                        "provider": "cstoa",
                        "stopReason": "stop",
                        "usage": { "input": 1000, "output": 200, "cacheRead": 4000, "cacheWrite": 0, "totalTokens": 0 }
                    }
                },
                {
                    "id": "e2",
                    "message": {
                        "role": "assistant",
                        "provider": "openai",
                        "stopReason": "error",
                        "usage": { "input": 9999, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 9999 }
                    }
                },
                {
                    "id": "e3",
                    "message": {
                        "role": "compactionSummary",
                        "summary": "压缩摘要"
                    }
                }
            ]
        }),
        2,
    )
    .unwrap();
    fb_snap.context_usage = Some(serde_json::json!({
        "tokens": 42_000,
        "contextWindow": 200_000,
        "percent": 21.0,
        "source": "hybrid"
    }));
    // Last-turn cacheHitRate is 10%, while cumulative entries have 4000/(1000+4000) = 80.0%.
    fb_snap.usage = Some(serde_json::json!({ "cacheHitRate": 0.1 }));
    let fb_out = cst_tui::build_context_command_output(Some(&fb_snap));
    let fb_lines: Vec<&str> = fb_out.lines().collect();
    assert_eq!(fb_lines.len(), 2);
    assert!(
        fb_lines[1].contains("计费 5.2k"),
        "expected component sum 5.2k, got: {fb_out}"
    );
    assert!(
        fb_lines[1].contains("缓存命中 80.0%"),
        "must not use last-turn 10%: {fb_out}"
    );
    assert!(
        fb_lines[1].contains("API计费 未知"),
        "must not fake ¥0.00: {fb_out}"
    );
    assert!(
        fb_lines[1].contains("CSTOA 未知"),
        "must surface CSTOA usage as unknown: {fb_out}"
    );
    assert!(
        fb_lines[1].contains("压缩 1 次"),
        "must count compactionSummary snapshot: {fb_out}"
    );

    // 80-col width budget with dual currency + speed + CSTOA + compaction must stay <= 80 cols per row.
    let mut dense_snap = snap.clone();
    dense_snap.usage = Some(serde_json::json!({
        "sessionTotals": {
            "totalTokens": 12_340_000,
            "cacheHitRate": 0.927,
            "avgOutputTokPerSec": 191.0,
            "apiCost": { "cny": 12.34, "usd": 3.45, "pricedModels": 2, "totalModels": 2 },
            "cstoaUsed": true,
            "cstoaPoints": 1680,
            "compactionCount": 4
        }
    }));
    let narrow_out = cst_tui::build_context_command_output_for_width(Some(&dense_snap), 80);
    let narrow_lines: Vec<&str> = narrow_out.lines().collect();
    assert_eq!(narrow_lines.len(), 2);
    for row in &narrow_lines {
        assert!(
            row.width() <= 80,
            "row exceeded 80 cols (width={}): {row}",
            row.width()
        );
    }
    // R4-P2-05: Failed-only CSTOA attempt must still surface "CSTOA 未知" in fallback mode.
    let mut failed_cstoa_snap = snap.clone();
    failed_cstoa_snap.usage = None;
    failed_cstoa_snap.entries = std::sync::Arc::new(vec![serde_json::json!({
        "type": "message",
        "message": {
            "role": "assistant",
            "provider": "cstoa",
            "model": "k3-256k",
            "stopReason": "error",
            "usage": { "input": 100, "output": 0, "totalTokens": 100 }
        }
    })]);
    let failed_out = cst_tui::build_context_command_output(Some(&failed_cstoa_snap));
    assert!(
        failed_out.contains("CSTOA 未知"),
        "failed-only CSTOA attempt must display CSTOA 未知: {failed_out}"
    );
    // R4-P2-02: Rendered conversation grid for `/context` local notice must remain strictly 2 rows at 80 cols.
    let empty_runbooks = std::collections::BTreeMap::new();
    let empty_folds = std::collections::BTreeSet::new();
    let conv_out = cst_tui::conversation::build_conversation_lines(
        &cst_tui::conversation::ConversationBuildInput {
            width: 80,
            palette: cst_tui::TuiPalette::dark(),
            branding: cst_tui::BrandingHeaderInput {
                version: "0.0.0",
                model_label: "k3-256k",
                thinking_label: "high",
                cwd: ".",
                elapsed_secs: Some(0.0),
            },
            session: None,
            outbox_items: &[],
            pending_echo: None,
            exported_runbooks: &empty_runbooks,
            active_copied_key: None,
            expanded_folds: &empty_folds,
            collapsed_active_folds: &empty_folds,
            local_notices: std::slice::from_ref(&narrow_out),
            secret_buffer: None,
            secret_focused: false,
            spinner_frame: 0,
        },
    );
    let notice_lines: Vec<_> = conv_out
        .lines
        .iter()
        .filter(|l| l.block_id == "local-notice-0")
        .collect();
    assert_eq!(
        notice_lines.len(),
        2,
        "rendered `/context` notice must stay strictly 2 ConvLines at 80 cols"
    );
    for l in &notice_lines {
        assert!(l.line.width() <= 80, "rendered line exceeded 80 cols");
    }
    assert!(
        filter_slash_commands("/shell")
            .iter()
            .any(|s| s.command == "/shell")
    );
    assert_eq!(
        parse_slash_command("/shell"),
        Some(ParsedSlashCommand::Shell)
    );
    assert_eq!(
        parse_slash_command("/shell extra"),
        Some(ParsedSlashCommand::ShellInvalid("extra".to_owned()))
    );
    assert!(
        filter_slash_commands("/skill:codemode")
            .iter()
            .any(|s| s.command == "/skill:codemode")
    );
    assert!(
        filter_slash_commands("/skill:pwsh")
            .iter()
            .any(|s| s.command == "/skill:pwsh")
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
fn mixed_chinese_cards_render_before_and_after_expansion_at_narrow_widths() {
    let session = SessionViewSnapshot::from_http_payload(json!({
        "id": "mixed-cards",
        "messages": [
            {"role": "user", "content": "检查系统"},
            {"role": "assistant", "content": [
                {"type": "toolCall", "id": "disk", "name": "disk", "arguments": {"scope": "space"}},
                {"type": "toolCall", "id": "plan", "name": "runbook", "arguments": {"action": "plan", "title": "网络与系统修复命令"}}
            ]},
            {"role": "toolResult", "toolCallId": "disk", "toolName": "disk", "isError": false,
             "content": [{"type": "text", "text": "已检查系统磁盘"}], "details": {"scope": "space"}},
            {"role": "toolResult", "toolCallId": "plan", "toolName": "runbook", "isError": false,
             "content": [{"type": "text", "text": "已生成命令清单"}], "details": {"runbook": {
                 "action": "planned", "title": "网络与系统修复命令", "levelLabel": "较安全",
                 "commands": [{"shell": "powershell", "summary": "查看系统网络状态", "command": "Get-NetRoute"}]
             }}}
        ]
    }), 1).unwrap();
    let (snap, draft) = (ClientSnapshot::default(), ComposerDraft::default());
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some(&session.id),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    for width in [20, 92] {
        let mut engine = TuiEngine::new(width, 40);
        engine.resize_and_render(width, 40, &ctx);
        let collapsed = buffer_to_text(&engine);
        assert!(
            collapsed.contains("网络") && !collapsed.contains("disk("),
            "{width}:\n{collapsed}"
        );
        let header = collapsed
            .lines()
            .position(|line| {
                line.trim_start()
                    .starts_with(cst_tui::icons::COD_CHEVRON_RIGHT)
            })
            .expect("collapsed process header") as u16;
        engine.mouse_down(4, header);
        engine.release_mouse(Some((4, header)));
        engine.resize_and_render(width, 40, &ctx);
        let expanded = buffer_to_text(&engine);
        assert!(
            expanded.contains("网络") && expanded.contains("disk("),
            "{width}:\n{expanded}"
        );
    }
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
        !screen.contains('\u{EA77}') && screen.contains("压缩中"),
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
fn pwsh_completion_requires_the_server_capability() {
    let mut engine = TuiEngine::new(100, 30);
    let mut snapshot = ClientSnapshot::default();
    engine.editor.insert_str("/skill:pwsh");
    engine.refresh_inline_completion(&snapshot, None, &mut Vec::new());
    assert!(engine.popup.is_none());

    snapshot.commands = std::sync::Arc::new(vec!["/skill:pwsh".into()]);
    engine.refresh_inline_completion(&snapshot, None, &mut Vec::new());
    assert!(matches!(
        engine.popup,
        Some(TuiPopup::SlashCompletion { items, .. }) if items.iter().any(|item| item.command == "/skill:pwsh")
    ));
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
        !early_text.contains("本地系统诊断与排障终端"),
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
fn t01_markdown_h1_to_h3_reserve_three_height_units_and_keep_scroll_contiguous() {
    let md = "# 一级诊断标题\n\n## 二级存储分析\n\n### 三级建议项\n\n#### 四级小节\n\n###### 六级注脚\n\n普通正文段落。";
    let session = SessionViewSnapshot::from_http_payload(
        json!({
            "id": "s-t01",
            "entries": [
                {
                    "id": "u-1",
                    "type": "message",
                    "message": { "role": "user", "content": [{ "type": "text", "text": "检查系统" }] }
                },
                {
                    "id": "a-1",
                    "type": "message",
                    "message": { "role": "assistant", "content": [{ "type": "text", "text": md }] }
                }
            ]
        }),
        1,
    )
    .expect("session payload");

    let empty_runbooks = BTreeMap::new();
    let empty_folds = std::collections::BTreeSet::new();
    let conv = cst_tui::build_conversation_lines(&cst_tui::ConversationBuildInput {
        width: 96,
        palette: TuiPalette::dark(),
        branding: cst_tui::BrandingHeaderInput {
            version: "0.0.0",
            model_label: "k3-256k",
            thinking_label: "high",
            cwd: ".",
            elapsed_secs: None,
        },
        session: Some(&session),
        outbox_items: &[],
        pending_echo: None,
        exported_runbooks: &empty_runbooks,
        active_copied_key: None,
        expanded_folds: &empty_folds,
        collapsed_active_folds: &empty_folds,
        local_notices: &[],
        secret_buffer: None,
        secret_focused: false,
        spinner_frame: 0,
    });

    for level in [1u8, 2, 3] {
        let row = conv
            .lines
            .iter()
            .find(|l| l.heading_level == Some(level))
            .unwrap_or_else(|| panic!("expected heading level {level}"));
        assert_eq!(
            row.height_units, 3,
            "H{level} must reserve 3 half-row units (36px at 16px base) to prevent clipping"
        );
    }
    for level in [4u8, 6] {
        let row = conv
            .lines
            .iter()
            .find(|l| l.heading_level == Some(level))
            .unwrap_or_else(|| panic!("expected heading level {level}"));
        assert_eq!(
            row.height_units, 2,
            "H{level} keeps standard 2 half-row units"
        );
    }

    // Verify engine `conv_visible_rows()` keeps height_units and vertical contiguity synced.
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-t01"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    let mut engine = TuiEngine::new(96, 28);
    engine.resize_and_render(96, 28, &ctx);
    let vis = engine.conv_visible_rows();
    for pair in vis.windows(2) {
        let expected_next = pair[0].y_units_rel + f32::from(pair[0].height_units);
        assert!(
            (pair[1].y_units_rel - expected_next).abs() < 0.01,
            "H1-H3 scaled rows must remain strictly contiguous with neighbors"
        );
    }
    assert!(
        vis.iter()
            .any(|r| r.meta.heading_level == Some(1) && r.height_units == 3),
        "visible H1 row must propagate height_units=3"
    );
}

#[test]
fn t02_t03_steering_label_and_queue_header_hints_match_ojg3k_contract() {
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();

    // 1. T-02: Steering item renders `[steering]` in `#FFED8A` (dark) / `#8C5A00` (light).
    let mut steer_session = SessionViewSnapshot::from_http_payload(
        json!({
            "id": "s-steer",
            "entries": [{
                "id": "u-1",
                "type": "message",
                "message": { "role": "user", "content": [{ "type": "text", "text": "清理磁盘" }] }
            }]
        }),
        1,
    )
    .expect("steer session");
    steer_session.queue = Some(json!({
        "version": 1,
        "items": [{
            "id": "q-steer",
            "text": "先停下清理，只核对蓝屏 Minidump 路径",
            "delivery": "steer",
            "status": "pending"
        }]
    }));

    for mode in [ResolvedTuiTheme::Dark, ResolvedTuiTheme::Light] {
        let palette = TuiPalette::for_mode(mode);
        let ctx = make_render_ctx(
            &snap,
            Some(&steer_session),
            Some("s-steer"),
            &draft,
            &[],
            mode,
        );
        let mut engine = TuiEngine::new(108, 28);
        engine.resize_and_render(108, 28, &ctx);
        let screen = buffer_to_text(&engine);
        assert!(
            screen.contains("[steering]"),
            "steering row must render [steering] in {mode:?}:\n{screen}"
        );
        assert!(
            !screen.contains("↪ [打断中]"),
            "legacy blue steering tag must be removed:\n{screen}"
        );

        let buf = engine.buffer();
        let mut found_tag_fg = None;
        for y in 0..buf.area.height {
            let row_str: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
            if let Some(byte_idx) = row_str.find("[steering]") {
                let col = row_str[..byte_idx].width() as u16;
                found_tag_fg = Some(buf[(col, y)].fg);
                break;
            }
        }
        assert_eq!(
            found_tag_fg,
            Some(palette.steering_tag_fg.to_ratatui()),
            "[steering] tag color must match palette.steering_tag_fg in {mode:?}"
        );
    }

    // 2. T-03: Queue header hints for unselected vs selected queue items.
    let mut queue_session = SessionViewSnapshot::from_http_payload(
        json!({
            "id": "s-queue",
            "entries": [{
                "id": "u-1",
                "type": "message",
                "message": { "role": "user", "content": [{ "type": "text", "text": "排查蓝屏" }] }
            }]
        }),
        1,
    )
    .expect("queue session");
    queue_session.queue = Some(json!({
        "version": 2,
        "items": [
            { "id": "q-1", "text": "查最近 7 天系统事件日志里的蓝屏记录", "delivery": "queue", "status": "pending" },
            { "id": "q-2", "text": "整理清理命令清单并标注管理员权限项", "delivery": "queue", "status": "pending" }
        ]
    }));
    let mut snap_with_q = ClientSnapshot::default();
    Arc::make_mut(&mut snap_with_q.loaded_sessions)
        .insert("s-queue".to_owned(), Arc::new(queue_session.clone()));
    let ctx = make_render_ctx(
        &snap_with_q,
        Some(&queue_session),
        Some("s-queue"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    let mut engine = TuiEngine::new(108, 28);
    engine.resize_and_render(108, 28, &ctx);
    let unselected_screen = buffer_to_text(&engine);
    assert!(
        unselected_screen.contains("Ctrl+↑ 选中排队项"),
        "unselected queue header must render `Ctrl+↑ 选中排队项`:\n{unselected_screen}"
    );
    assert!(
        !unselected_screen.contains("消息队列 · "),
        "unselected queue header must drop redundant `消息队列 · ` prefix:\n{unselected_screen}"
    );

    // Select a queue item via Ctrl+Up -> header hint switches to `Alt+Q 覆盖编辑 · Alt+↑↓ 排序 · Ctrl+Enter 发送`.
    engine.handle_key(
        TuiKey::CtrlUp,
        &snap_with_q,
        Some(&queue_session),
        Some("s-queue"),
        false,
        16,
    );
    engine.resize_and_render(108, 28, &ctx);
    let selected_screen = buffer_to_text(&engine);
    assert!(
        selected_screen.contains("Alt+Q 覆盖编辑 · Alt+↑↓ 排序 · Ctrl+Enter 发送"),
        "selected queue header must match ddRPU copy:\n{selected_screen}"
    );
    assert!(
        !selected_screen.contains("Alt+Q 取回"),
        "legacy `Alt+Q 取回` copy must be replaced:\n{selected_screen}"
    );
}

#[test]
fn t04_composer_inlines_skill_badge_image_path_and_body_with_aligned_caret_and_ime() {
    let snap = ClientSnapshot::default();
    let pool = cst_client::ImageBudgetPool::with_budget(4 * 1024 * 1024);
    // Minimal valid 1x1 RGBA PNG header + IHDR + IDAT + IEND so ImageBudgetPool admits it.
    const ONE_BY_ONE_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let handle = pool
        .admit_image(
            ONE_BY_ONE_PNG.to_vec(),
            Some(r"C:\Users\Tim\bsod.png".to_owned()),
        )
        .expect("admit draft image");

    let mut draft = ComposerDraft::default();
    draft.images.push(handle);

    let mut engine = TuiEngine::new(100, 28);
    engine
        .editor
        .set_skill_token(Some(cst_client::InlineToken::Command {
            raw: "/skill:disk".to_owned(),
            name: "/skill:disk".to_owned(),
        }));
    engine
        .editor
        .set_text_and_cursor_char("核对夹".to_owned(), 2);
    engine.editor.mark_utf16(None, "wenjian", Some(7..7));

    let ctx = make_render_ctx(&snap, None, None, &draft, &[], ResolvedTuiTheme::Dark);
    engine.resize_and_render(100, 28, &ctx);

    // Must occupy 1 inline content row (editor_rect.height == 2), NOT 3 separate rows.
    assert_eq!(engine.editor_inner_rect().height, 1);
    assert_eq!(engine.editor_rect().height, 2);

    let inner = engine.editor_inner_rect();
    let buf = engine.buffer();
    let mut row_text = String::new();
    let mut x = inner.x;
    while x < inner.right() {
        let sym = buf[(x, inner.y)].symbol();
        row_text.push_str(sym);
        x = x.saturating_add(sym.width().max(1) as u16);
    }
    let trimmed = row_text.trim_end();
    assert_eq!(
        trimmed, r"[/skill:disk] C:\Users\Tim\bsod.png 核对wenjian夹",
        "skill badge, image path, body text, and IME preedit must share one inline flow"
    );

    // Verify per-token colors on the inline row.
    let dark = TuiPalette::dark();
    assert_eq!(buf[(inner.x, inner.y)].fg, dark.accent_ink.to_ratatui());
    let img_col = inner.x + "[/skill:disk] ".width() as u16;
    assert_eq!(buf[(img_col, inner.y)].fg, dark.text_secondary.to_ratatui());
    let body_col = img_col + r"C:\Users\Tim\bsod.png ".width() as u16;
    assert_eq!(buf[(body_col, inner.y)].fg, dark.text_primary.to_ratatui());

    // Caret must sit directly on `夹` (after prefix + `核对` + `wenjian`).
    let expected_caret_col = body_col + "核对wenjian".width() as u16;
    assert_eq!(engine.cursor_position().y, inner.y);
    assert_eq!(engine.cursor_position().x, expected_caret_col);
    assert_eq!(buf[(expected_caret_col, inner.y)].symbol(), "夹");

    // IME position & hit-test roundtrip must align with the inline prefix offset.
    let ime_pos = engine.ime_position(2).expect("ime position at offset 2");
    assert_eq!(ime_pos.y, inner.y);
    assert_eq!(ime_pos.x, body_col + "核对".width() as u16);
    assert_eq!(engine.ime_index_at_cell(body_col, inner.y), Some(0));

    // Clicking on `夹` places caret right before `夹`; clicking inside `[/skill:disk]` snaps to byte 0.
    engine.editor.cancel_preedit();
    engine.resize_and_render(100, 28, &ctx);
    let jia_col = body_col + "核对".width() as u16;
    engine.mouse_down(jia_col, inner.y);
    assert_eq!(engine.editor.cursor_char_offset(), 2);
    engine.mouse_down(inner.x + 2, inner.y);
    assert_eq!(engine.editor.cursor_char_offset(), 0);

    // Narrow viewport wraps inline prefix + body text naturally and keeps Up/Down working.
    engine.resize_and_render(36, 28, &ctx);
    assert!(
        engine.editor_inner_rect().height >= 2,
        "narrow viewport must naturally wrap inline prefix + body text"
    );
}

#[test]
fn t05_context_command_renders_8_color_bar_reclaim_suffix_and_fjvl8_rounded_card() {
    // 13 assistant messages + 1 compaction at step 14 reclaiming 148k tokens.
    let mut entries = Vec::new();
    for i in 1..=13 {
        entries.push(json!({
            "id": format!("a-{i}"),
            "type": "message",
            "message": {
                "role": "assistant",
                "stopReason": "stop",
                "content": [{ "type": "text", "text": format!("步骤 {i}") }]
            }
        }));
    }
    entries.push(json!({
        "id": "c-14",
        "type": "compaction",
        "summary": "已整理早期记录",
        "tokensBefore": 150_000,
        "tokensAfter": 2_000
    }));

    let mut session = SessionViewSnapshot::from_http_payload(
        json!({ "id": "s-ctx-fjvl8", "entries": entries }),
        1,
    )
    .expect("ctx session");
    session.context_usage = Some(json!({
        "tokens": 68_400,
        "contextWindow": 256_000,
        "percent": 26.7,
        "source": "exact",
        "reserveCompactTokens": 16_384,
        "reserveOutputTokens": 32_768,
        "breakdown": {
            "toolResults": 22_000,
            "toolCalls": 8_000,
            "messages": 14_000,
            "thinking": 5_000,
            "system": 4_000,
            "toolDefinitions": 6_000,
            "skills": 4_500,
            "hooks": 2_500,
            "compactionSummary": 2_400,
            "branchSummary": 0,
            "streamingDelta": 0
        }
    }));
    session.usage = Some(json!({
        "sessionTotals": {
            "totalTokens": 1_710_000,
            "cacheHitRate": 0.927,
            "avgOutputTokPerSec": 191.0,
            "apiCost": { "cny": 1.72, "usd": 0.0 },
            "cstoaUsed": true,
            "cstoaPoints": 680,
            "compactionCount": 1
        }
    }));

    let mut snap = ClientSnapshot::default();
    Arc::make_mut(&mut snap.loaded_sessions)
        .insert("s-ctx-fjvl8".to_owned(), Arc::new(session.clone()));
    let draft = ComposerDraft::default();

    for mode in [ResolvedTuiTheme::Dark, ResolvedTuiTheme::Light] {
        let palette = TuiPalette::for_mode(mode);
        let mut engine = TuiEngine::new(136, 30);
        let ctx = make_render_ctx(
            &snap,
            Some(&session),
            Some("s-ctx-fjvl8"),
            &draft,
            &[],
            mode,
        );
        engine.resize_and_render(136, 30, &ctx);

        engine
            .editor
            .set_text_and_cursor_char("/context".to_owned(), 8);
        engine.handle_key(
            TuiKey::Enter,
            &snap,
            Some(&session),
            Some("s-ctx-fjvl8"),
            false,
            16,
        );
        engine.resize_and_render(136, 30, &ctx);

        let vis = engine.conv_visible_rows();
        let card_rows: Vec<_> = vis
            .iter()
            .filter(|r| {
                r.meta
                    .card_border
                    .is_some_and(|cb| cb.corner_radius_px == 8)
            })
            .collect();
        assert_eq!(
            card_rows.len(),
            2,
            "/context must render strictly 2 rounded FJvL8 card rows in {mode:?}"
        );

        let r0 = card_rows[0];
        let r1 = card_rows[1];
        assert!(r0.meta.compact_text && r1.meta.compact_text);
        assert_eq!(r0.height_units, 3);
        assert_eq!(r1.height_units, 3);

        let cb0 = r0.meta.card_border.unwrap();
        let cb1 = r1.meta.card_border.unwrap();
        assert_eq!(cb0.fill, Some(palette.bg_shell));
        assert_eq!(cb0.color, palette.border_strong);
        assert!(cb0.top && !cb0.bottom);
        assert!(!cb1.top && cb1.bottom);

        // Verify all 8 semantic colors are present in `ContextBarMeta`.
        let bar = r0
            .meta
            .context_bar
            .expect("Row 0 must carry 8-segment ContextBarMeta");
        assert_eq!(bar.count, 8, "all 8 context segments must be populated");
        let expected_colors = palette.context_segment_colors();
        for (i, expected_rgb) in expected_colors.iter().enumerate() {
            assert_eq!(
                bar.segments[i].color, *expected_rgb,
                "segment {i} color mismatch in {mode:?}"
            );
            assert!(
                bar.segments[i].weight > 0,
                "segment {i} must have positive weight"
            );
        }

        // Verify Row 0 text hierarchy (`当前上下文 ` secondary, stats primary) & Row 1 (`text_secondary` + reclaim suffix).
        let read_row_text = |row_buf: &cst_tui::CellBuffer| -> String {
            let mut s = String::new();
            let mut x = 0u16;
            while x < row_buf.area.width {
                let sym = row_buf[(x, 0)].symbol();
                if !sym.is_empty() {
                    s.push_str(sym);
                    x = x.saturating_add(sym.width().max(1) as u16);
                } else {
                    x = x.saturating_add(1);
                }
            }
            s
        };
        let row0_str = read_row_text(&r0.buffer);
        let row1_str = read_row_text(&r1.buffer);
        assert!(row0_str.contains("当前上下文 "), "row0={row0_str}");
        assert!(
            row0_str.contains("68.4k / 256.0k (26.7%)"),
            "row0={row0_str}"
        );
        assert!(
            row1_str.contains("压缩 1 次（-148k @步14）"),
            "Row 1 must include compaction reclaim suffix in {mode:?}: {row1_str}"
        );

        let prefix_col = row0_str[..row0_str.find("当前上下文").unwrap()].width() as u16;
        assert_eq!(
            r0.buffer[(prefix_col, 0)].fg,
            palette.text_secondary.to_ratatui(),
            "Row 0 `当前上下文` label must use text_secondary"
        );
        let stats_col = row0_str[..row0_str.find("68.4k").unwrap()].width() as u16;
        assert_eq!(
            r0.buffer[(stats_col, 0)].fg,
            palette.text_primary.to_ratatui(),
            "Row 0 capacity figures must use text_primary"
        );
        let line2_col = row1_str[..row1_str.find("会话累计").unwrap()].width() as u16;
        assert_eq!(
            r1.buffer[(line2_col, 0)].fg,
            palette.text_secondary.to_ratatui(),
            "Row 1 summary must use text_secondary (no longer dimmed to text_muted)"
        );
    }
}

#[test]
fn t06_light_theme_text_muted_separates_from_text_secondary() {
    let light = TuiPalette::light();
    assert_eq!(light.text_secondary, Rgb::from_hex(0x6B6B6B));
    assert_eq!(light.text_muted, Rgb::from_hex(0x8A8A8E));
    assert_ne!(light.text_muted, light.text_secondary);
}

#[test]
fn t12_t13_expanded_tool_spacers_detail_top_gap_and_fixed_56px_key_column() {
    let session = SessionViewSnapshot::from_http_payload(
        json!({
            "id": "s-t12-t13",
            "entries": [
                {
                    "id": "u-1",
                    "type": "message",
                    "message": { "role": "user", "content": [{ "type": "text", "text": "检查磁盘和系统" }] }
                },
                {
                    "id": "a-1",
                    "type": "message",
                    "message": {
                        "role": "assistant",
                        "content": [
                            { "type": "thinking", "thinking": "先核对系统磁盘与配置" },
                            { "type": "toolCall", "id": "tc-1", "name": "ls", "arguments": { "path": "C:\\", "top": 20 } },
                            { "type": "toolCall", "id": "tc-2", "name": "sys", "arguments": { "scope": "summary" } }
                        ]
                    }
                },
                {
                    "id": "tr-1",
                    "type": "message",
                    "message": {
                        "role": "toolResult",
                        "toolCallId": "tc-1",
                        "toolName": "ls",
                        "details": {
                            "path": "C:\\Work",
                            "totalSize": "147.29 GB",
                            "totalChildren": 42
                        },
                        "content": [{
                            "type": "text",
                            "text": "ok"
                        }]
                    }
                },
                {
                    "id": "tr-2",
                    "type": "message",
                    "message": {
                        "role": "toolResult",
                        "toolCallId": "tc-2",
                        "toolName": "sys",
                        "content": [{
                            "type": "text",
                            "text": json!({
                                "machine": { "manufacturer": "Lenovo", "model": "ThinkPad X1", "cpu": "i7-13700H" },
                                "logicalCores": 14
                            }).to_string()
                        }]
                    }
                }
            ]
        }),
        1,
    )
    .expect("session");

    let empty_runbooks = BTreeMap::new();
    let mut expanded_folds = std::collections::BTreeSet::new();
    expanded_folds.insert("proc-t1-g1".to_owned());
    expanded_folds.insert("tool-tc-1".to_owned());
    expanded_folds.insert("tool-tc-2".to_owned());
    let empty_collapsed = std::collections::BTreeSet::new();

    let conv = cst_tui::build_conversation_lines(&cst_tui::ConversationBuildInput {
        width: 96,
        palette: TuiPalette::dark(),
        branding: cst_tui::BrandingHeaderInput {
            version: "0.0.0",
            model_label: "k3-256k",
            thinking_label: "high",
            cwd: ".",
            elapsed_secs: None,
        },
        session: Some(&session),
        outbox_items: &[],
        pending_echo: None,
        exported_runbooks: &empty_runbooks,
        active_copied_key: None,
        expanded_folds: &expanded_folds,
        collapsed_active_folds: &empty_collapsed,
        local_notices: &[],
        secret_buffer: None,
        secret_focused: false,
        spinner_frame: 0,
    });

    // T-12: Process head-gap and entry-gaps reserve full 2 half-row units (24px breathing space).
    let head_gap = conv
        .lines
        .iter()
        .find(|l| l.block_id == "proc-t1-g1-head-gap")
        .expect("process head gap");
    assert_eq!(head_gap.height_units, 2);
    let entry_gap_0 = conv
        .lines
        .iter()
        .find(|l| l.block_id == "proc-t1-g1-entry-gap-0")
        .expect("entry gap 0");
    assert_eq!(entry_gap_0.height_units, 2);

    // T-13: Expanded tool emits a detail-gap spacer with continuous guide rail directly below Done.
    let detail_gap = conv
        .lines
        .iter()
        .find(|l| l.block_id == "tool-tc-1-detail-gap")
        .expect("tool detail top gap spacer");
    assert!(detail_gap.compact_spacer);
    assert_eq!(detail_gap.guide_rail_col, Some(2));

    // T-13: Key-value detail rows (after `detail-gap`) lock values to the same fixed 56px (~6+1 col)
    // alignment spine across 4-col (`路径`), 6-col (`总大小`), and >6-col (`直接子项总数`) labels.
    let detail_gap_idx = conv
        .lines
        .iter()
        .position(|l| l.block_id == "tool-tc-1-detail-gap")
        .expect("detail gap index");
    let mut value_cols = Vec::new();
    for line in &conv.lines[(detail_gap_idx + 1)..] {
        if line.block_id != "tool-tc-1" {
            break;
        }
        let text: String = line.line.spans.iter().map(|s| s.content.as_ref()).collect();
        for needle in ["C:\\Work", "147.29 GB", "42"] {
            if let Some(pos) = text.find(needle) {
                value_cols.push((needle, text[..pos].width()));
            }
        }
    }
    assert_eq!(
        value_cols.len(),
        3,
        "expected 3 tool detail key-value rows (路径/总大小/直接子项总数): {value_cols:?}"
    );
    let first_col = value_cols[0].1;
    // inset(2) + detail_indent(4) + fixed_key(6) + gap(1) = 13 cols
    assert_eq!(
        first_col, 13,
        "value column must align to fixed 56px key column spine: {value_cols:?}"
    );
    for (needle, col) in &value_cols {
        assert_eq!(
            *col, first_col,
            "value {needle:?} drifted from fixed key spine: {value_cols:?}"
        );
    }
}

#[test]
fn t18_completion_footer_and_file_metadata_use_14px_compact_scale() {
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let ctx = make_render_ctx(&snap, None, None, &draft, &[], ResolvedTuiTheme::Dark);
    let mut engine = TuiEngine::new(96, 28);
    engine.popup = Some(TuiPopup::FileCompletion {
        request_id: 1,
        replace_start: 0,
        replace_end: 1,
        query: String::new(),
        items: vec!["crates/".to_owned(), "Cargo.toml".to_owned()],
        selected: 0,
    });
    engine.resize_and_render(96, 28, &ctx);

    let comp = engine.completion_rect();
    assert!(comp.height >= 3, "expected file completion rows + footer");
    // Item 0 ("crates/") has right-aligned "目录  " marked with compact_text_from_col.
    let item0_meta = engine.row_meta(comp.y);
    assert!(
        !item0_meta.compact_text,
        "completion item path must stay 16px"
    );
    assert!(
        item0_meta.compact_text_from_col.is_some(),
        "completion item right metadata must drop to 14px via compact_text_from_col"
    );
    // Footer hint row uses full-row compact_text (14px).
    let footer_y = comp.bottom().saturating_sub(1);
    assert!(
        engine.row_meta(footer_y).compact_text,
        "completion footer hint row must render at 14px"
    );
}

#[test]
fn t20_tree_panel_renders_5px_dots_tab_underline_search_hint_and_normative_scale() {
    let mut engine = TuiEngine::new(96, 26);
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    engine.editor.insert_str("/tree");
    engine.handle_key(TuiKey::Enter, &snap, None, Some("s-tree-t20"), false, 16);

    let payload = serde_json::json!({
        "leafId": "a2",
        "entries": [
            { "entry": { "id": "u1", "parentId": null, "type": "message", "message": { "role": "user", "content": "首问" } } },
            { "entry": { "id": "a1", "parentId": "u1", "type": "message", "message": { "role": "assistant", "content": "首答" } } },
            { "entry": { "id": "u2", "parentId": "a1", "type": "message", "message": { "role": "user", "content": "活跃分支" } } },
            { "entry": { "id": "a2", "parentId": "u2", "type": "message", "message": { "role": "assistant", "content": "当前叶" } } },
            { "entry": { "id": "u3", "parentId": "a1", "type": "message", "message": { "role": "user", "content": "旁路分支" } } },
            { "entry": { "id": "bs1", "parentId": "a1", "type": "branch_summary", "summary": "旁路摘要" } }
        ]
    });
    engine.apply_session_tree("s-tree-t20", &payload);

    let ctx = make_render_ctx(
        &snap,
        None,
        Some("s-tree-t20"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    engine.resize_and_render(96, 26, &ctx);

    let tree_rect = engine.tree_rect().expect("tree_rect");
    // Header row is 14px (compact_text, !caption_text) and carries 2px active filter underline.
    let hdr_meta = engine.row_meta(tree_rect.y);
    assert!(hdr_meta.compact_text && !hdr_meta.caption_text);
    assert!(
        hdr_meta.active_tab_underline.is_some(),
        "active filter tab must carry 2px blue bottom underline"
    );

    // Search row uses 12px caption_text, standard VbaPz hint copy, and thin bar cursor.
    let search_y = tree_rect.y + 1;
    assert!(engine.row_meta(search_y).caption_text);
    assert!(
        engine.cursor_hint().thin_bar,
        "/tree search cursor must use thin vertical bar (2x14)"
    );
    let screen = buffer_to_text(&engine);
    assert!(
        screen.contains("任意输入过滤 · Esc 清空"),
        "search bar must use standard VbaPz hint copy:\n{screen}"
    );
    assert!(
        !screen.contains("Esc 关闭") && !screen.contains("• "),
        "/tree must not use legacy hint copy or ASCII bullet glyphs:\n{screen}"
    );

    // ALL expanded non-summary nodes (including inactive branch `u3`) emit geometric 5x5px `tree_dot`,
    // while `branch_summary` does not.
    let mut dot_rows = 0usize;
    let mut inactive_branch_has_dot = false;
    let mut summary_has_dot = false;
    let screen_lines: Vec<&str> = screen.lines().collect();
    for y in (tree_rect.y + 2)..tree_rect.bottom().saturating_sub(1) {
        let row_str = screen_lines.get(y as usize).copied().unwrap_or("");
        let has_dot = engine.row_meta(y).tree_dot.is_some();
        if has_dot {
            dot_rows += 1;
        }
        if row_str.contains("旁路分支") {
            inactive_branch_has_dot = has_dot;
        }
        if row_str.contains("[分支摘要]") {
            summary_has_dot = has_dot;
        }
    }
    assert!(
        dot_rows >= 5 && inactive_branch_has_dot,
        "all expanded nodes including non-active branch must carry 5x5px blue dot (dot_rows={dot_rows}, inactive={inactive_branch_has_dot})"
    );
    assert!(
        !summary_has_dot,
        "branch_summary node must not carry conn_dot"
    );
}

#[test]
fn t21_t22_runbook_pwsh_env_label_and_inset_alignment() {
    let session = SessionViewSnapshot::from_http_payload(
        json!({
            "id": "s-rb-t21-t22",
            "entries": [
                {
                    "id": "u-1",
                    "type": "message",
                    "message": { "role": "user", "content": [{ "type": "text", "text": "整理命令清单" }] }
                },
                {
                    "id": "a-1",
                    "type": "message",
                    "message": {
                        "role": "assistant",
                        "content": [
                            { "type": "text", "text": "以下是操作步骤：" },
                            {
                                "type": "toolCall",
                                "id": "rb-t21",
                                "name": "runbook",
                                "arguments": { "title": "系统清理命令" }
                            }
                        ]
                    }
                },
                {
                    "id": "tr-1",
                    "type": "message",
                    "message": {
                        "role": "toolResult",
                        "toolCallId": "rb-t21",
                        "toolName": "runbook",
                        "isError": false,
                        "content": [{"type": "text", "text": "ok"}],
                        "details": {
                            "runbook": {
                                "action": "planned",
                                "title": "系统清理命令",
                                "levelLabel": "安全",
                                "commands": [
                                    {
                                        "shell": "powershell",
                                        "admin": false,
                                        "summary": "查看 C 盘空间",
                                        "command": "Get-PSDrive C"
                                    },
                                    {
                                        "shell": "pwsh",
                                        "admin": true,
                                        "summary": "重启更新服务",
                                        "command": "Restart-Service wuauserv"
                                    }
                                ]
                            }
                        }
                    }
                }
            ]
        }),
        1,
    )
    .expect("session");

    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-rb-t21-t22"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    let mut engine = TuiEngine::new(92, 34);
    engine.resize_and_render(92, 34, &ctx);
    let screen = buffer_to_text(&engine);

    // T-21: Pwsh env line shows concise `内置 Pwsh 7` / `内置 Pwsh 7 · 管理员` without redundant suffix.
    assert!(
        screen.contains("内置 Pwsh 7"),
        "Pwsh step must display 内置 Pwsh 7:\n{screen}"
    );
    assert!(
        screen.contains("内置 Pwsh 7 · 管理员"),
        "Admin Pwsh step must display 内置 Pwsh 7 · 管理员:\n{screen}"
    );
    assert!(
        !screen.contains("复制后 /shell 运行"),
        "Pwsh step must NOT include redundant `/shell` suffix:\n{screen}"
    );

    // T-22: Runbook card borders align strictly to `inset = 2` (`2..90`) matching prose above.
    let card_borders: Vec<_> = engine
        .conv_visible_rows()
        .iter()
        .filter_map(|r| r.meta.card_border)
        .collect();
    assert!(!card_borders.is_empty());
    for cb in &card_borders {
        assert_eq!(
            cb.left_col, 2,
            "runbook card left border must align to inset=2"
        );
        assert_eq!(
            cb.right_col, 90,
            "runbook card right border must align to width-inset=90"
        );
    }
    let palette = TuiPalette::dark();
    for row in engine.conv_visible_rows() {
        if row.meta.card_border.is_some() {
            assert_eq!(
                row.buffer[(0, 0)].bg,
                palette.bg_workspace.to_ratatui(),
                "outer left inset margin must remain workspace background"
            );
            assert_eq!(
                row.buffer[(1, 0)].bg,
                palette.bg_workspace.to_ratatui(),
                "outer left inset margin must remain workspace background"
            );
        }
    }
}

#[test]
fn t25_t26_markdown_table_padding_and_compact_thematic_break_sync_scroll_and_copy() {
    let md = "第一段正文。\n\n\
        ---\n\n\
        | 路径 | 体积 | 处理建议 |\n\
        |---|---|---|\n\
        | C:\\hiberfil.sys | 25.4 GB | 关闭休眠即可整块释放 |\n\
        | C:\\Users\\Tim2354\\AppData | 64.8 GB | 按子目录核查 |\n\n\
        收尾段落。";
    let palette = TuiPalette::dark();

    // T-25 & T-26 markdown layout contract: compact_rule on `---` and table rules, table_header on header row.
    let rendered = render_markdown_lines(md, 96, palette);
    let hr_line = rendered
        .iter()
        .find(|l| {
            let s = l.line.to_string();
            s.contains('─') && !s.contains('┌') && !s.contains('├') && !s.contains('└')
        })
        .expect("thematic break line");
    assert!(
        hr_line.compact_rule,
        "Markdown `---` must emit compact_rule"
    );
    assert!(!hr_line.table_header);
    assert_eq!(hr_line.line.to_string().width(), 96);

    let table_rules: Vec<_> = rendered
        .iter()
        .filter(|l| {
            let s = l.line.to_string();
            s.starts_with('┌') || s.starts_with('├') || s.starts_with('└')
        })
        .collect();
    assert_eq!(table_rules.len(), 4, "top + 2 inner + bottom table rules");
    for rule in &table_rules {
        assert!(
            rule.compact_rule,
            "table border rule must use compact_rule (12px -> 6px top/bottom cell padding)"
        );
    }

    let header_row = rendered
        .iter()
        .find(|l| l.line.to_string().contains("路径") && l.line.to_string().contains("体积"))
        .expect("table header row");
    assert!(
        header_row.table_header && !header_row.compact_rule,
        "table header row must carry table_header=true"
    );
    // Wide table grants breathing columns to non-last columns (`体积` cell wider than min `25.4 GB`).
    let header_text = header_row.line.to_string();
    let cols_parts: Vec<&str> = header_text.split('│').collect();
    assert_eq!(cols_parts.len(), 5, "3-col bordered table keeps │ walls");
    assert!(
        cols_parts[2].width() >= " 25.4 GB ".width() + 2,
        "short middle column should gain breathing slack on wide viewport: {header_text:?}"
    );

    // Narrow viewports stay strictly within bounds.
    for narrow_w in [20usize, 40, 60] {
        for line in render_markdown_lines(md, narrow_w, palette) {
            assert!(
                line.line.to_string().width() <= narrow_w,
                "table/hr overflowed {narrow_w} cols: {:?}",
                line.line.to_string()
            );
        }
    }

    // End-to-end conversation + scroll contiguity + drag-selection copy across `---` & table.
    let session = SessionViewSnapshot::from_http_payload(
        json!({
            "id": "s-t25-t26",
            "entries": [{
                "id": "a-1",
                "type": "message",
                "message": { "role": "assistant", "content": [{ "type": "text", "text": md }] }
            }]
        }),
        1,
    )
    .expect("session");
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-t25-t26"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    let mut engine = TuiEngine::new(96, 36);
    engine.resize_and_render(96, 36, &ctx);

    let vis = engine.conv_visible_rows();
    for pair in vis.windows(2) {
        let expected_next = pair[0].y_units_rel + f32::from(pair[0].height_units);
        assert!(
            (pair[1].y_units_rel - expected_next).abs() < 0.01,
            "compact rule rows must stay strictly contiguous in visual-unit scroll space"
        );
    }

    let read_row = |row: &cst_tui::ConvVisibleRow| -> String {
        let mut s = String::new();
        let mut x = 0u16;
        while x < row.buffer.area.width {
            let sym = row.buffer[(x, 0)].symbol();
            if !sym.is_empty() {
                s.push_str(sym);
                x = x.saturating_add(sym.width().max(1) as u16);
            } else {
                x = x.saturating_add(1);
            }
        }
        s
    };

    let first_para_idx = vis
        .iter()
        .find(|r| read_row(r).contains("第一段正文"))
        .expect("first para")
        .line_idx;
    let hr_vis = vis
        .iter()
        .find(|r| {
            let s = read_row(r);
            r.line_idx > first_para_idx
                && s.contains('─')
                && !s.contains('│')
                && !s.contains('┌')
                && !s.contains('├')
                && !s.contains('└')
        })
        .expect("visible thematic break row");
    assert_eq!(
        hr_vis.height_units, 1,
        "--- must occupy 1 half-row unit (12px)"
    );
    assert!(
        !hr_vis.meta.compact_spacer,
        "--- must NOT be marked compact_spacer so GPUI paints its 1px centered rule"
    );

    let vis_table_rules: Vec<_> = vis
        .iter()
        .filter(|r| {
            let s = read_row(r);
            r.line_idx > first_para_idx && (s.contains('┌') || s.contains('├') || s.contains('└'))
        })
        .collect();
    assert_eq!(
        vis_table_rules.len(),
        4,
        "all 4 visible table border rules must be present"
    );
    for rule in vis_table_rules {
        assert_eq!(
            rule.height_units, 1,
            "table border rule must occupy 1 half-row unit (12px -> 6px padding)"
        );
    }

    let hdr_vis = vis
        .iter()
        .find(|r| read_row(r).contains("路径") && read_row(r).contains("体积"))
        .expect("visible table header row");
    assert!(hdr_vis.meta.table_header);
    assert_eq!(hdr_vis.height_units, 2);

    let body_row_idx = vis
        .iter()
        .find(|r| read_row(r).contains("25.4 GB"))
        .expect("table body row")
        .line_idx;
    let _ = engine.mouse_down_conv(0, first_para_idx);
    engine.mouse_move_conv(95, body_row_idx);
    let _ = engine.release_mouse_conv(Some((95, body_row_idx)));
    let actions = engine.handle_key(
        TuiKey::CtrlC,
        &snap,
        Some(&session),
        Some("s-t25-t26"),
        false,
        16,
    );
    let copied = actions
        .into_iter()
        .find_map(|a| match a {
            TuiAction::CopyToClipboard(t) => Some(t),
            _ => None,
        })
        .expect("Ctrl+C copy across --- and table");
    assert!(
        copied.contains("第一段正文。") && copied.contains('─') && copied.contains("25.4 GB"),
        "selection copy across compact --- and table must stay synchronized: {copied:?}"
    );
}

#[test]
fn t27_status_bar_emits_capacity_rail_and_metrics_meta_keeping_thinking_bold() {
    let palette = TuiPalette::dark();
    let data = StatusBarData {
        cwd: r"E:\cst-pilot".into(),
        running: true,
        status_elapsed_label: Some("3.1s".into()),
        context_used_tokens: Some(420_000),
        context_window_tokens: Some(1_000_000),
        model_provider: "cstoa".into(),
        model_id: "deepseek-flash".into(),
        thinking_level: "high".into(),
        ..Default::default()
    };

    // Wide status bar (>= 88 cols): emits icon + 8-cell rail + flush-right metrics meta.
    let (wide_lines, wide_meta) = render_status_bar_with_meta(100, &data, palette);
    let cap = wide_meta.expect("wide status bar must emit StatusCapacityMeta");
    assert_eq!(cap.rail_start_col, cap.icon_col + 2);
    assert_eq!(cap.rail_end_col - cap.rail_start_col, 8);
    assert_eq!(cap.metrics_start_col, cap.rail_end_col);
    assert_eq!(cap.metrics_end_col, 100);

    // T-17 thinking level remains bold on Row 2.
    let high_span = wide_lines[1]
        .spans
        .iter()
        .find(|s| s.content.as_ref() == "high")
        .expect("thinking level span");
    assert!(
        high_span.style.add_modifier.contains(CellModifier::BOLD),
        "T-17 thinking level must stay bold"
    );

    // Narrow status bar (< 88 cols): omits 8-cell rail while keeping icon + metrics meta.
    let (_, narrow_meta) = render_status_bar_with_meta(72, &data, palette);
    let narrow_cap = narrow_meta.expect("narrow status bar must emit StatusCapacityMeta");
    assert_eq!(narrow_cap.rail_start_col, narrow_cap.rail_end_col);
    assert_eq!(narrow_cap.metrics_end_col, 72);

    // Engine propagates `status_capacity` exclusively on footer Row 1 (`RowRenderMeta`).
    let mut session =
        SessionViewSnapshot::from_http_payload(json!({ "id": "s-t27", "entries": [] }), 1)
            .expect("session");
    session.context_usage = Some(json!({ "tokens": 420_000, "contextWindow": 1_000_000 }));
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-t27"),
        &draft,
        &[],
        ResolvedTuiTheme::Dark,
    );
    let mut engine = TuiEngine::new(100, 26);
    engine.resize_and_render(100, 26, &ctx);

    let footer_y = engine.footer_rect().y;
    let footer_cap = engine
        .row_meta(footer_y)
        .status_capacity
        .expect("footer Row 1 must carry status_capacity metadata");
    assert_eq!(footer_cap.rail_end_col - footer_cap.rail_start_col, 8);
    assert_eq!(footer_cap.metrics_end_col, 100);
    assert!(
        engine.row_meta(footer_y + 1).status_capacity.is_none(),
        "footer Row 2 must not carry status_capacity metadata"
    );
    assert!(
        engine.row_meta(0).status_capacity.is_none(),
        "main grid rows must never carry status_capacity metadata"
    );
}

#[test]
fn t28_slash_completion_follows_command_with_two_space_gap_instead_of_fixed_18_cols() {
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let ctx = make_render_ctx(&snap, None, None, &draft, &[], ResolvedTuiTheme::Dark);
    let mut engine = TuiEngine::new(100, 28);

    for ch in "/n".chars() {
        engine.handle_key(TuiKey::Char(ch), &snap, None, None, false, 16);
    }
    assert!(matches!(
        engine.popup,
        Some(TuiPopup::SlashCompletion { .. })
    ));
    engine.resize_and_render(100, 28, &ctx);

    let comp = engine.completion_rect();
    assert!(comp.height >= 3, "expected /new and /name rows + footer");

    let buf = engine.buffer();
    let read_buf_row = |y: u16| -> String {
        let mut s = String::new();
        let mut x = comp.x;
        while x < comp.right() {
            let sym = buf[(x, y)].symbol();
            if !sym.is_empty() {
                s.push_str(sym);
                x = x.saturating_add(sym.width().max(1) as u16);
            } else {
                x = x.saturating_add(1);
            }
        }
        s
    };

    let rows: Vec<String> = (comp.y..comp.bottom().saturating_sub(1))
        .map(read_buf_row)
        .collect();
    let new_row = rows
        .iter()
        .find(|r| r.contains("/new"))
        .expect("/new completion row");
    assert!(
        new_row.starts_with("  /new  新建空白对话"),
        "description must follow command after fixed 2-col gap (not padded to 18 cols): {new_row:?}"
    );
    let name_row = rows
        .iter()
        .find(|r| r.contains("/name"))
        .expect("/name completion row");
    assert!(
        name_row.starts_with("  /name  重命名当前会话"),
        "description must follow /name after fixed 2-col gap: {name_row:?}"
    );
}

#[test]
fn t30_branding_banner_palette_centralizes_dual_theme_colors_with_identical_render() {
    let dark = TuiPalette::dark();
    let light = TuiPalette::light();
    let dark_banner = dark.branding_banner();
    let light_banner = light.branding_banner();

    assert_eq!(dark_banner, BrandingBannerPalette::dark());
    assert_eq!(light_banner, BrandingBannerPalette::light());
    assert_ne!(dark_banner.solid_stops, light_banner.solid_stops);
    assert_eq!(dark_banner.solid_stops[0].1, Rgb::from_hex(0x0D47A1));
    assert_eq!(dark_banner.solid_stops[3].1, Rgb::from_hex(0xF8FBFF));
    assert_eq!(light_banner.solid_stops[0].1, Rgb::from_hex(0x0C3378));
    assert_eq!(light_banner.solid_stops[3].1, Rgb::from_hex(0x2563EB));
    assert_eq!(dark_banner.art_star, Rgb::from_hex(0x22D3EE));
    assert_eq!(light_banner.art_star, Rgb::from_hex(0x0284C7));
    assert_eq!(dark_banner.sweep_ramp[0], Rgb::from_hex(0xF8FBFF));
    assert_eq!(light_banner.sweep_ramp[0], Rgb::from_hex(0x38BDF8));

    for (palette, elapsed) in [
        (dark, None),
        (dark, Some(2.6)),
        (dark, Some(6.0)),
        (light, None),
        (light, Some(2.6)),
        (light, Some(6.0)),
    ] {
        let lines = render_branding_header(
            110,
            &BrandingHeaderInput {
                version: "0.9.4",
                model_label: "cstoa/deepseek-flash",
                thinking_label: "high",
                cwd: r"E:\cst-pilot",
                elapsed_secs: elapsed,
            },
            palette,
        );
        assert!(lines.len() >= 10);
        assert!(
            lines
                .iter()
                .any(|l| l.spans.iter().any(|s| s.content.contains('█'))),
            "banner must render ASCII shadow art blocks for {:?} elapsed={elapsed:?}",
            palette.mode
        );
    }
}

#[test]
fn t32_compaction_summary_expanded_emits_detail_gap_with_guide_rail() {
    let session = SessionViewSnapshot::from_http_payload(
        json!({
            "id": "s-t32",
            "entries": [
                {
                    "id": "u-1",
                    "type": "message",
                    "message": { "role": "user", "content": "排查磁盘" }
                },
                {
                    "id": "c-1",
                    "type": "message",
                    "message": {
                        "role": "compactionSummary",
                        "summary": "- 已完成 C 盘空间与休眠排查，释放 18.4 GB\n- 待执行：`runbook` 驱动修复",
                        "tokensBefore": 148_000
                    }
                }
            ]
        }),
        1,
    )
    .expect("session");

    let empty_runbooks = BTreeMap::new();
    let mut expanded_folds = std::collections::BTreeSet::new();
    expanded_folds.insert("compact-c-1".to_owned());
    let empty_collapsed = std::collections::BTreeSet::new();

    let conv = cst_tui::build_conversation_lines(&cst_tui::ConversationBuildInput {
        width: 96,
        palette: TuiPalette::dark(),
        branding: BrandingHeaderInput {
            version: "0.9.4",
            model_label: "cstoa/deepseek-flash",
            thinking_label: "high",
            cwd: ".",
            elapsed_secs: None,
        },
        session: Some(&session),
        outbox_items: &[],
        pending_echo: None,
        exported_runbooks: &empty_runbooks,
        active_copied_key: None,
        expanded_folds: &expanded_folds,
        collapsed_active_folds: &empty_collapsed,
        local_notices: &[],
        secret_buffer: None,
        secret_focused: false,
        spinner_frame: 0,
    });

    let done_idx = conv
        .lines
        .iter()
        .position(|l| l.line.to_string().contains("已完成 · 较早对话已整理为摘要"))
        .expect("compaction 已完成 row");
    let gap_idx = conv
        .lines
        .iter()
        .position(|l| l.block_id == "compact-c-1-detail-gap")
        .expect("compaction detail-gap spacer");
    let body_idx = conv
        .lines
        .iter()
        .position(|l| l.block_id == "compact-c-1-body")
        .expect("compaction body row");

    assert_eq!(
        gap_idx,
        done_idx + 1,
        "detail-gap spacer must sit immediately after the Done row"
    );
    assert_eq!(
        body_idx,
        gap_idx + 1,
        "summary body must follow immediately after the detail-gap spacer"
    );
    let gap = &conv.lines[gap_idx];
    assert!(gap.compact_spacer);
    assert_eq!(gap.height_units, 1);
    assert_eq!(
        gap.guide_rail_col,
        Some(2),
        "detail-gap spacer must preserve continuous 1px left guide rail"
    );
}

#[test]
fn t33_tree_panel_active_renders_footer_top_subtle_divider_and_clears_on_close() {
    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let payload = json!({
        "leafId": "a1",
        "entries": [
            { "entry": { "id": "u1", "parentId": null, "type": "message", "message": { "role": "user", "content": "首问" } } },
            { "entry": { "id": "a1", "parentId": "u1", "type": "message", "message": { "role": "assistant", "content": "首答" } } }
        ]
    });

    for mode in [ResolvedTuiTheme::Dark, ResolvedTuiTheme::Light] {
        let palette = TuiPalette::for_mode(mode);
        let mut engine = TuiEngine::new(96, 26);
        engine.editor.insert_str("/tree");
        engine.handle_key(TuiKey::Enter, &snap, None, Some("s-t33"), false, 16);
        engine.apply_session_tree("s-t33", &payload);

        let ctx = make_render_ctx(&snap, None, Some("s-t33"), &draft, &[], mode);
        engine.resize_and_render(96, 26, &ctx);

        let footer = engine.footer_rect();
        assert_eq!(footer.y, 24);
        assert_eq!(footer.height, 2);
        let divider_meta = engine.row_meta(footer.y - 1);
        assert_eq!(
            divider_meta.bottom_rule,
            Some((footer.x, footer.right(), palette.border_subtle)),
            "active /tree must paint 1px $border-subtle divider above footer_rect in {mode:?}"
        );
        assert_eq!(
            divider_meta.bottom_rule_inset_px, 10,
            "when gap row exists, footer divider lifts 10px above footer_rect (`r5xMNz` padding top)"
        );

        // Compact terminal height (h < 12 -> footer_gap_h = 0): divider rests flush with inset 0.
        engine.resize_and_render(96, 10, &ctx);
        let compact_footer = engine.footer_rect();
        assert_eq!(compact_footer.y, 8);
        let compact_meta = engine.row_meta(compact_footer.y - 1);
        assert_eq!(
            compact_meta.bottom_rule,
            Some((
                compact_footer.x,
                compact_footer.right(),
                palette.border_subtle
            ))
        );
        assert_eq!(compact_meta.bottom_rule_inset_px, 0);

        // Closing `/tree` removes the footer top divider cleanly.
        engine.handle_key(TuiKey::Escape, &snap, None, Some("s-t33"), false, 16);
        assert!(!engine.has_tree_panel());
        engine.resize_and_render(96, 26, &ctx);
        let closed_meta = engine.row_meta(engine.footer_rect().y - 1);
        assert!(
            closed_meta.bottom_rule.is_none(),
            "closing /tree must clear footer top divider"
        );
        assert_eq!(closed_meta.bottom_rule_inset_px, 0);
    }
}

#[test]
fn q12_tui_readability_order_and_insights_palette_contract() {
    let light = TuiPalette::light();
    let dark = TuiPalette::dark();

    // 1. Light user message band uses readable tint (#EEF2FF) + dark ink (#111111) + left accent bar.
    assert_eq!(light.user_msg_bg, Rgb::from_hex(0xEEF2FF));
    assert_eq!(light.user_msg_fg, Rgb::from_hex(0x111111));

    let snap = ClientSnapshot::default();
    let draft = ComposerDraft::default();
    let session = SessionViewSnapshot::from_http_payload(
        json!({
            "id": "s-q12",
            "entries": [
                {
                    "id": "u-1",
                    "type": "message",
                    "message": { "role": "user", "content": [{ "type": "text", "text": "浅色可读性检查" }] }
                },
                {
                    "id": "a-1",
                    "type": "message",
                    "message": {
                        "role": "assistant",
                        "content": [{ "type": "text", "text": "| 项 | 值 |\n|---|---|\n| 盘 | C: |" }]
                    }
                }
            ]
        }),
        1,
    )
    .expect("session");
    let ctx = make_render_ctx(
        &snap,
        Some(&session),
        Some("s-q12"),
        &draft,
        &[],
        ResolvedTuiTheme::Light,
    );
    let mut engine = TuiEngine::new(96, 36);
    engine.resize_and_render(96, 36, &ctx);
    let buf = engine.buffer();
    let user_y = (0..36)
        .find(|&y| buf[(2, y)].symbol() == "浅")
        .expect("light user message text starts at col 2");
    assert_eq!(buf[(0, user_y)].symbol(), "▌");
    assert_eq!(buf[(0, user_y)].fg, light.accent_solid.to_ratatui());
    assert_eq!(buf[(0, user_y)].bg, light.user_msg_bg.to_ratatui());

    // 2. Markdown table rules use neutral border_strong instead of primary ink.
    let md_lines = render_markdown_lines("| A | B |\n|---|---|\n| 1 | 2 |", 40, light);
    let top_rule = md_lines
        .iter()
        .find(|l| l.line.to_string().starts_with('┌'))
        .expect("table top rule");
    assert!(
        top_rule
            .line
            .spans
            .iter()
            .any(|s| s.style.fg == Some(light.border_strong.to_ratatui())),
        "table rule must use border_strong"
    );

    // 3. `/tree` removes left blue rail on selected row while keeping `›` + Chinese action labels.
    engine.editor.insert_str("/tree");
    engine.handle_key(
        TuiKey::Enter,
        &snap,
        Some(&session),
        Some("s-q12"),
        false,
        16,
    );
    engine.apply_session_tree(
        "s-q12",
        &json!({
            "leafId": "a-1",
            "entries": [
                { "entry": { "id": "u-1", "parentId": null, "type": "message", "message": { "role": "user", "content": "问题" } } },
                { "entry": { "id": "a-1", "parentId": "u-1", "type": "message", "message": { "role": "assistant", "content": "答复" } } }
            ]
        }),
    );
    engine.resize_and_render(96, 36, &ctx);
    assert!(
        engine.left_rails().is_empty(),
        "/tree must not emit left blue rail on selected row: {:?}",
        engine.left_rails()
    );
    let tree_screen = buffer_to_text(&engine);
    assert!(tree_screen.contains("Enter 切换分支"));

    // 4. Status bar uses localized Chinese state words.
    let status = render_status_bar(
        96,
        &StatusBarData {
            cwd: r"E:\cst-pilot".into(),
            status_elapsed_label: Some("1.2s".into()),
            ..Default::default()
        },
        light,
    );
    let status_row0: String = status[0].spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(status_row0.contains("已完成 1.2s"), "got {status_row0}");

    // 5. `/context` palette matches insightsPalette (cyan-teal skill + amber summary).
    let light_ctx = light.context_segment_colors();
    let dark_ctx = dark.context_segment_colors();
    assert_eq!(light_ctx[3], Rgb::from_hex(0x0F766E));
    assert_eq!(dark_ctx[3], Rgb::from_hex(0x2DD4BF));
    assert_eq!(light_ctx[4], Rgb::from_hex(0xB45309));
    assert_eq!(dark_ctx[4], Rgb::from_hex(0xE4A247));
}
