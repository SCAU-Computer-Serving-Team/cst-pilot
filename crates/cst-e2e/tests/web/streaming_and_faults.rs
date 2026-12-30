use std::sync::Arc;
use std::time::Duration;

use cst_e2e::mock_llm::{MockStreamSpec, MockTurn};
use tokio::sync::Notify;

use super::*;

const STOP: &str = "button[aria-label='停止生成']";
const QUEUE: &str = "[aria-label='排队消息列表']";
const NO_QUEUE: &str = "!document.querySelector('[aria-label=\"排队消息列表\"] [role=\"option\"]')";
const ALERT: &str = ".assistant-turn .assistant-error[role=\"alert\"]";

#[tokio::test]
async fn web_streaming_queue_abort_ime_and_fault_recovery() {
    WebBrowser::run("web_streaming", Default::default(), async |browser, server| {
        let (_app, _context, page) = active_page(browser, server).await;
        let mock = server.mock_llm();

        browser.step("submit from home; render reasoning and markdown with cache usage");
        mock.enqueue(MockTurn::reasoned_text(vec!["检查模拟上下文"], vec!["**流式加粗回复**", "\n\n- 第一项", "\n\n[文档](https://example.org) [无效](javascript:void) ![外图](https://example.org/x) <img src='/ignored'>"]));
        send(&page, "从首页开启新会话").await;
        page.wait_for_selector(".assistant-turn strong").await.unwrap();
        page.wait_for_text("流式加粗回复").await.unwrap();
        page.wait_for_text("第一项").await.unwrap();
        page.wait_for("first turn finished", "Boolean(document.querySelector('.assistant-turn:not([data-live])'))").await.unwrap();
        page.wait_for("only safe links and no remote images in Markdown", r#"(() => {
            const root = document.querySelector('.assistant-turn .markdown:has(a)');
            const link = root?.querySelector('a[href^="https://example.org"]');
            return !!link && link.target === '_blank' && link.relList.contains('noopener')
                && link.relList.contains('noreferrer') && !root.querySelector('img, a[href^="javascript:" i]');
        })()"#).await.unwrap();
        if page
            .eval_json::<bool>(
                "Boolean(document.querySelector('.turn-process-head[aria-expanded=false]'))",
            )
            .await
            .unwrap()
        {
            page.click(".turn-process-head[aria-expanded='false']")
                .await
                .unwrap();
        }
        page.click(".thinking-trigger").await.unwrap();
        page.wait_for_text("检查模拟上下文").await.unwrap();
        page.wait_for_selector("button[aria-label^='上下文用量 ']").await.unwrap();
        page.click("button[aria-label^='上下文用量 ']").await.unwrap();
        page.wait_for_text("平均缓存命中率").await.unwrap();
        page.wait_for("usage includes 50% cache hit", "document.querySelector('[aria-label=\"上下文信息\"]').innerText.includes('50.0%')").await.unwrap();
        page.press_key("Escape").await.unwrap();
        page.wait_for("context meter dismissed", "document.querySelector('.context-panel').inert").await.unwrap();
        assert_eq!(mock.request_count(), 1);

        browser.step("edit a queued follow-up, cancel it, then stop the held stream");
        let hold = Arc::new(Notify::new());
        let entered = Arc::new(Notify::new());
        mock.enqueue(MockTurn::Stream(MockStreamSpec {
            content_chunks: vec!["暂停在生成中".into()],
            hold_before_finish: Some(hold.clone()),
            entered_hold: Some(entered.clone()),
            ..Default::default()
        }));
        send(&page, "开始可中止请求").await;
        tokio::time::timeout(Duration::from_secs(10), entered.notified()).await.expect("mock enters mid-stream hold");
        page.wait_for_text("暂停在生成中").await.unwrap();
        page.reload().await.unwrap();
        page.wait_for_text("暂停在生成中").await.unwrap();
        send(&page, "等待编辑的排队消息").await;
        page.wait_for_selector(QUEUE).await.unwrap();
        page.wait_for_text("等待编辑的排队消息").await.unwrap();
        page.click("button[aria-label='编辑排队消息']").await.unwrap();
        page.wait_for("queue entry restored to editor", "document.querySelector('[aria-label=消息]').innerText === '等待编辑的排队消息'").await.unwrap();
        page.wait_for("edited entry removed from queue", NO_QUEUE).await.unwrap();
        send(&page, "编辑后的排队消息").await;
        page.wait_for_text("编辑后的排队消息").await.unwrap();
        page.click("button[aria-label='删除排队消息']").await.unwrap();
        page.wait_for("queued entry canceled", NO_QUEUE).await.unwrap();
        assert_eq!(mock.request_count(), 2);
        // ADR-058: steering preempts the old stream; stop the new one only after
        // the model has received the instruction and entered its own hold.
        let steered_hold = Arc::new(Notify::new());
        let steered_entered = Arc::new(Notify::new());
        mock.enqueue(MockTurn::Stream(MockStreamSpec {
            content_chunks: vec!["转向后等待手动停止".into()],
            hold_before_finish: Some(steered_hold.clone()),
            entered_hold: Some(steered_entered.clone()),
            ..Default::default()
        }));
        send(&page, "插入新指令").await;
        page.click("button[aria-label='立即发送']").await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), steered_entered.notified()).await.expect("steered turn reaches the model");
        hold.notify_one();
        page.wait_for_text("转向后等待手动停止").await.unwrap();
        page.wait_for_text("已转向新指令").await.unwrap();
        page.wait_for("steer consumed", NO_QUEUE).await.unwrap();
        assert_eq!(mock.request_count(), 3);
        assert!(mock.recorded_requests()[2].body.to_string().contains("插入新指令"));
        page.click(STOP).await.unwrap();
        page.wait_for("stream stopped", "!document.querySelector('button[aria-label=\"停止生成\"], .assistant-turn[data-live]')").await.unwrap();
        steered_hold.notify_one();
        assert_eq!(mock.request_count(), 3);

        browser.step("composing Enter does not submit; normal Enter sends once");
        mock.enqueue(MockTurn::text("输入法后续请求成功"));
        page.fill(COMPOSER, "输入法组合消息").await.unwrap();
        let not_sent: bool = page.eval_json(r#"(() => {
            const editor = document.activeElement;
            editor.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
            editor.dispatchEvent(new KeyboardEvent('keydown', {
                key: 'Enter', code: 'Enter', isComposing: true, bubbles: true, cancelable: true
            }));
            return editor.innerText === '输入法组合消息' && !document.querySelector('.chat-outgoing');
        })()"#).await.unwrap();
        assert!(not_sent);
        assert_eq!(mock.request_count(), 3);
        let _: bool = page.eval_json("document.activeElement.dispatchEvent(new CompositionEvent('compositionend', {bubbles:true, data:'输入法组合消息'}))").await.unwrap();
        page.press_key("Enter").await.unwrap();
        page.wait_for_text("输入法后续请求成功").await.unwrap();
        assert_eq!(mock.request_count(), 4);
        assert_eq!(mock.recorded_requests()[3].body.to_string().matches("插入新指令").count(), 1);

        for (status, reason, recovered) in [(429, "rate_limit_exceeded", "限流后恢复"), (500, "server_error", "模型服务故障后恢复")] {
            browser.step(format!("inject upstream HTTP {status}; then recover"));
            let previous_alerts: usize = page.eval_json(&format!("document.querySelectorAll('{ALERT}').length")).await.unwrap();
            mock.enqueue(MockTurn::http_error(status, reason, format!("E2E upstream HTTP {status}")));
            send(&page, &format!("触发模型错误 {status}")).await;
            page.wait_for("new user-visible model error", &format!("document.querySelectorAll('{ALERT}').length > {previous_alerts}")).await.unwrap();
            assert_no_js_errors(&page);
            mock.enqueue(MockTurn::text(recovered));
            send(&page, &format!("重试模型服务 {status}")).await;
            page.wait_for_text(recovered).await.unwrap();
        }
        assert_eq!(mock.request_count(), 8);
        assert_no_js_errors(&page);
    }).await;
}
