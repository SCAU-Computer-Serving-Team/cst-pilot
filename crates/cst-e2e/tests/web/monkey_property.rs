use serde::Deserialize;
use serde_json::json;

use cst_e2e::monkey::sandbox::{fake_monkey_server_options, seed_fake_monkey_llm};
use cst_e2e::monkey::{MonkeyRng, MonkeyTrace, monkey_seeds, monkey_steps};

use super::*;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebTarget {
    label: String,
    x: f64,
    y: f64,
    is_text_input: bool,
    is_runbook_confirm: bool,
    is_switch_back_desktop: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebInvariantSnapshot {
    origin_ok: bool,
    body_text_len: usize,
    has_error_boundary: bool,
    xss_triggered: bool,
    open_dialog_count: usize,
    standby_active: bool,
    composer_editable: bool,
    scroll_width: f64,
    inner_width: f64,
    pathname: String,
}

const COLLECT_TARGETS_JS: &str = r#"(() => {
    const out = [];
    const selector = 'button, a[href], [role="button"], [role="tab"], [role="menuitem"], input, textarea, [contenteditable="true"], [contenteditable=""]';
    for (const el of document.querySelectorAll(selector)) {
        if (!el.getClientRects().length) continue;
        const style = getComputedStyle(el);
        if (style.visibility !== 'visible' || style.display === 'none' || style.pointerEvents === 'none') continue;
        if (el.disabled || el.getAttribute('aria-disabled') === 'true' || el.closest('[inert]')) continue;
        if (el.tagName === 'INPUT' && (el.type === 'file' || el.type === 'hidden')) continue;
        const href = el.getAttribute('href') || '';
        if (el.tagName === 'A' && (el.target === '_blank' || /^https?:|^mailto:|^javascript:/i.test(href))) continue;
        const label = (el.getAttribute('aria-label') || el.getAttribute('title') || el.innerText || el.getAttribute('placeholder') || el.id || el.localName)
            .replace(/\s+/g, ' ').trim().slice(0, 64);
        if (label.includes('截图') || label.includes('上传') || label.includes('附件') || label.includes('添加图片') || label.includes('打开内置 PowerShell 终端')) continue;
        const rect = el.getBoundingClientRect();
        if (rect.width < 4 || rect.height < 4) continue;
        if (rect.bottom < 0 || rect.top > innerHeight || rect.right < 0 || rect.left > innerWidth) continue;
        const x = Math.max(2, Math.min(innerWidth - 2, rect.left + rect.width * 0.5));
        const y = Math.max(2, Math.min(innerHeight - 2, rect.top + rect.height * 0.5));
        const hit = document.elementFromPoint(x, y);
        if (!hit || (!el.contains(hit) && !hit.contains(el))) continue;
        const isTextInput = el.isContentEditable || el.tagName === 'TEXTAREA'
            || (el.tagName === 'INPUT' && !['checkbox', 'radio', 'button', 'submit', 'reset', 'range'].includes(el.type));
        const isRunbookConfirm = label.includes('确认运行此命令');
        const isSwitchBackDesktop = label.includes('返回桌面') || label.includes('切回桌面') || label.includes('桌面端继续');
        out.push({ label, x, y, isTextInput, isRunbookConfirm, isSwitchBackDesktop });
        if (out.length >= 48) break;
    }
    return out;
})()"#;

fn inspect_state_js(expected_origin: &str) -> String {
    let origin_lit = serde_json::to_string(expected_origin).unwrap();
    format!(
        r#"(() => {{
        const bodyText = (document.body?.innerText || '').trim();
        const hasErrorBoundary = /Application Error|Unexpected Application Error|页面渲染异常|发生意外错误/.test(bodyText);
        const composer = document.querySelector('[contenteditable][aria-label="消息"]');
        const appLayout = document.querySelector('.app-layout');
        const cRect = composer ? composer.getBoundingClientRect() : null;
        const cHit = cRect ? document.elementFromPoint(cRect.left + cRect.width / 2, cRect.top + cRect.height / 2) : null;
        const composerBlockedByOverlay = Boolean(cHit && (cHit.closest('.standby-layer') || cHit.classList.contains('standby-scrim')));
        const composerEditable = Boolean(
            composer &&
            composer.getClientRects().length &&
            !composer.closest('[inert]') &&
            !appLayout?.inert &&
            !composerBlockedByOverlay &&
            getComputedStyle(composer).pointerEvents !== 'none'
        );
        return {{
            originOk: location.origin === {origin_lit},
            bodyTextLen: bodyText.length,
            hasErrorBoundary,
            xssTriggered: Boolean(window.__monkeyXssTriggered),
            openDialogCount: document.querySelectorAll('dialog[open], [role="dialog"]').length,
            standbyActive: Boolean(document.querySelector('.standby-scrim')),
            composerEditable,
            scrollWidth: document.documentElement.scrollWidth,
            innerWidth: window.innerWidth,
            pathname: location.pathname
        }};
    }})()"#
    )
}

fn unexpected_browser_errors(page: &WebPage) -> Vec<String> {
    page.errors()
        .into_iter()
        .filter(|entry| {
            // Expected 4xx client rejections (validation/conflict/rate-limit) during random fuzzing
            // are clean server refusals; uncaught JS exceptions, HTTP 5xx, failed asset loads, and
            // unexpected console errors fail immediately.
            if entry.starts_with("console.error:") || entry.starts_with("browser log (Network)") {
                let benign = entry.contains("400")
                    || entry.contains("404")
                    || entry.contains("409")
                    || entry.contains("429")
                    || (entry.contains("/api/logs/web") && entry.contains("403"))
                    || entry.contains("AbortError");
                !benign
            } else {
                true
            }
        })
        .collect()
}

fn check_web_invariants(
    page: &WebPage,
    snap: &WebInvariantSnapshot,
    viewport: (i64, i64),
    confirm_clicked: bool,
    fake_runbook_count: usize,
    trace: &MonkeyTrace,
) {
    let errors = unexpected_browser_errors(page);
    assert!(
        errors.is_empty(),
        "[Web Monkey] 浏览器出现异常日志/HTTP5xx/未捕获JS错误: {errors:?}\n{}",
        trace.replay_hint()
    );
    assert!(
        snap.origin_ok,
        "[Web Monkey] 页面跳离本地测试源 (pathname={})\n{}",
        snap.pathname,
        trace.replay_hint()
    );
    assert!(
        snap.body_text_len > 0 && !snap.has_error_boundary,
        "[Web Monkey] 页面白屏或触发 ErrorBoundary (body_len={}, boundary={})\n{}",
        snap.body_text_len,
        snap.has_error_boundary,
        trace.replay_hint()
    );
    assert!(
        !snap.xss_triggered,
        "[Web Monkey] 怪字符输入触发了脚本执行 (XSS)\n{}",
        trace.replay_hint()
    );
    assert!(
        snap.open_dialog_count <= 3,
        "[Web Monkey] 弹窗异常堆叠 (open_dialog_count={})\n{}",
        snap.open_dialog_count,
        trace.replay_hint()
    );
    if snap.standby_active {
        assert!(
            !snap.composer_editable,
            "[Web Monkey] 待机遮罩激活时消息输入框仍可交互\n{}",
            trace.replay_hint()
        );
    }
    if viewport.0 >= 1280 && !snap.standby_active {
        assert!(
            snap.scroll_width <= snap.inner_width + 8.0,
            "[Web Monkey] 桌面视口出现横向溢出 (scrollWidth={}, innerWidth={})\n{}",
            snap.scroll_width,
            snap.inner_width,
            trace.replay_hint()
        );
    }
    if fake_runbook_count > 0 {
        assert!(
            confirm_clicked,
            "[Web Monkey] confirm 级模拟 Runbook 在未点击确认按钮前已被执行！\n{}",
            trace.replay_hint()
        );
    }
}

#[tokio::test]
async fn web_bombadil_monkey_property_invariants() {
    for seed in monkey_seeds() {
        let (options, fake_runbooks) = fake_monkey_server_options();
        let case_name = format!("web_monkey_{seed:x}");
        WebBrowser::run(&case_name, options, async move |browser, server| {
            // Keep screen capture disabled during automated monkey chaos.
            server
                .fixture
                .write_config_json("capture.json", &json!({ "enabled": false }))
                .unwrap();
            seed_fake_monkey_llm(server.mock_llm(), server.fixture.root());

            let (app, _context, page) = active_page(browser, server).await;
            page.eval_json::<bool>(
                "window.__monkeyXssTriggered = false; window.alert = () => { window.__monkeyXssTriggered = true; }; true",
            )
            .await
            .unwrap();

            // Seed one rich conversation with a confirm-gated fake runbook card on screen.
            send(&page, "生成模拟命令清单").await;
            page.wait_for_text("已生成模拟命令清单，可放心乱点测试确认门控。")
                .await
                .unwrap();

            let mut rng = MonkeyRng::new(seed);
            let mut trace = MonkeyTrace::new(seed);
            let steps = monkey_steps();
            let mut viewport = (1280_i64, 820_i64);
            let mut confirm_clicked = false;
            let mut consecutive_dialog_steps = 0_usize;
            let expected_origin = server.base_url();
            let state_js = inspect_state_js(&expected_origin);

            for step_idx in 0..steps {
                browser.step(format!("monkey seed={seed:#x} step={step_idx}"));
                let targets: Vec<WebTarget> = page.eval_json(COLLECT_TARGETS_JS).await.unwrap_or_default();
                let roll = rng.range(100);

                if roll < 45 && !targets.is_empty() {
                    let t = rng.choose(&targets).unwrap();
                    if t.is_runbook_confirm {
                        confirm_clicked = true;
                    }
                    trace.push(format!("click {:?} ({:.0},{:.0})", t.label, t.x, t.y));
                    let _ = page.click_point(t.x, t.y).await;
                    if t.is_switch_back_desktop {
                        // Immediately verify standby gate then re-open Web ticket to continue chaos.
                        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                        let snap: WebInvariantSnapshot = page.eval_json(&state_js).await.unwrap();
                        check_web_invariants(
                            &page,
                            &snap,
                            viewport,
                            confirm_clicked,
                            fake_runbooks.count(),
                            &trace,
                        );
                        if snap.standby_active
                            && let Ok(ticket) = app.open_web().await
                        {
                            let _ = page.goto(&ticket.url).await;
                            let _ = page
                                .wait_for(
                                    COMPOSER,
                                    "document.querySelector('[contenteditable][aria-label=\"消息\"]')",
                                )
                                .await;
                            let _ = page
                                .eval_json::<bool>(
                                    "window.__monkeyXssTriggered = false; window.alert = () => { window.__monkeyXssTriggered = true; }; true",
                                )
                                .await;
                        }
                    }
                } else if roll < 60 && !targets.is_empty() {
                    // Rapid multi-click burst (2-3 back-to-back clicks) to expose race conditions.
                    let safe: Vec<&WebTarget> = targets
                        .iter()
                        .filter(|t| !t.is_switch_back_desktop)
                        .collect();
                    if let Some(&t) = rng.choose(&safe) {
                        if t.is_runbook_confirm {
                            confirm_clicked = true;
                        }
                        let bursts = 2 + rng.range(2);
                        trace.push(format!("rapid_click x{bursts} {:?}", t.label));
                        for _ in 0..bursts {
                            if page
                                .eval_json::<bool>(&format!(
                                    "Boolean(document.elementFromPoint({}, {})?.closest('button')?.getAttribute('aria-label')?.includes('确认运行此命令'))",
                                    t.x, t.y
                                ))
                                .await
                                .unwrap_or(false)
                            {
                                confirm_clicked = true;
                            }
                            let _ = page.click_point(t.x, t.y).await;
                        }
                    }
                } else if roll < 78 {
                    let weird = rng.weird_input();
                    let text_targets: Vec<&WebTarget> =
                        targets.iter().filter(|t| t.is_text_input).collect();
                    if let Some(&t) = rng.choose(&text_targets) {
                        trace.push(format!("input {:?} len={}", t.label, weird.chars().count()));
                        let _ = page.click_point(t.x, t.y).await;
                        let _ = page.press_key("Ctrl+a").await;
                        let _ = page.insert_text(weird).await;
                        if rng.range(2) == 0 {
                            let _ = page.press_key("Enter").await;
                        }
                    } else {
                        trace.push("key Escape (no text input)");
                        let _ = page.press_key("Escape").await;
                    }
                } else if roll < 88 {
                    let key = *rng.choose(&["Escape", "Tab", "Enter"]).unwrap();
                    if key == "Enter"
                        && page
                            .eval_json::<bool>(
                                "Boolean(document.activeElement?.getAttribute?.('aria-label')?.includes('确认运行此命令'))",
                            )
                            .await
                            .unwrap_or(false)
                    {
                        confirm_clicked = true;
                    }
                    trace.push(format!("key {key}"));
                    let _ = page.press_key(key).await;
                } else if roll < 95 {
                    let next_vp = *rng
                        .choose(&[(1280_i64, 820_i64), (1024, 640), (390, 844)])
                        .unwrap();
                    viewport = next_vp;
                    trace.push(format!("resize {}x{}", viewport.0, viewport.1));
                    let _ = page.set_viewport(viewport.0, viewport.1).await;
                } else {
                    let route = *rng.choose(&["/", "/settings", "/sessions"]).unwrap();
                    trace.push(format!("route {route}"));
                    let _ = page
                        .eval_json::<bool>(&format!(
                            "history.pushState(null, '', {lit}); window.dispatchEvent(new PopStateEvent('popstate')); true",
                            lit = serde_json::to_string(route).unwrap()
                        ))
                        .await;
                }

                tokio::time::sleep(std::time::Duration::from_millis(35)).await;
                let snap: WebInvariantSnapshot = page.eval_json(&state_js).await.unwrap();
                check_web_invariants(
                    &page,
                    &snap,
                    viewport,
                    confirm_clicked,
                    fake_runbooks.count(),
                    &trace,
                );

                // Modal recoverability invariant: never get trapped in an un-dismissable dialog/popover
                // (nested subpages like model-picker intentionally consume 1 Escape to return to main).
                if snap.open_dialog_count > 0 {
                    consecutive_dialog_steps += 1;
                    if consecutive_dialog_steps >= 4 {
                        trace.push("recover_modal Escape x2");
                        for _ in 0..2 {
                            let _ = page.press_key("Escape").await;
                            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                            let after: WebInvariantSnapshot = page.eval_json(&state_js).await.unwrap();
                            if after.open_dialog_count == 0 {
                                break;
                            }
                        }
                        let after: WebInvariantSnapshot = page.eval_json(&state_js).await.unwrap();
                        if after.open_dialog_count > 0 {
                            let _ = page
                                .eval_json::<bool>(
                                    "document.querySelector('dialog[open] button[aria-label*=\"关闭\"], dialog[open] button[aria-label*=\"取消\"], [role=\"dialog\"] button[aria-label*=\"关闭\"], [role=\"dialog\"] button[aria-label*=\"取消\"], button[aria-label=\"Dismiss\"]')?.click(); true",
                                )
                                .await;
                            tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                            let after_btn: WebInvariantSnapshot =
                                page.eval_json(&state_js).await.unwrap();
                            assert!(
                                after_btn.open_dialog_count == 0,
                                "[Web Monkey] 弹窗卡死无法通过 Esc/取消关闭\n{}",
                                trace.replay_hint()
                            );
                        }
                        consecutive_dialog_steps = 0;
                    }
                } else {
                    consecutive_dialog_steps = 0;
                }
            }

            // Final sanity check: SPA recovers to desktop viewport & session list endpoint stays healthy.
            let _ = page.set_viewport(1280, 820).await;
            let sessions_ok: bool = page
                .eval_json(
                    "(async () => { const r = await fetch('/api/sessions'); if (!r.ok) return false; const d = await r.json(); return Array.isArray(d?.sessions); })()",
                )
                .await
                .unwrap();
            assert!(
                sessions_ok,
                "[Web Monkey] 结束后 /api/sessions 状态异常\n{}",
                trace.replay_hint()
            );
            for cmd in fake_runbooks.executed_commands.lock().unwrap().iter() {
                assert!(
                    cmd.contains("FAKE-HOST-SAFE-ONLY"),
                    "意外的非模拟 Runbook 命令进入执行器: {cmd}"
                );
            }
        })
        .await;
    }
}
