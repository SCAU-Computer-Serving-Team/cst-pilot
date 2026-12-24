//! Real Chromium CDP driver. A case owns a process; a journey owns a browser context.

mod diagnostics;

use std::future::Future;
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::cdp::browser_protocol::browser::BrowserContextId;
use chromiumoxide::cdp::browser_protocol::network::Cookie;
use chromiumoxide::cdp::browser_protocol::{emulation, input, network, target};
use chromiumoxide::cdp::js_protocol::runtime;
use chromiumoxide::page::{Page, ScreenshotParams};
use cst_server::exports::browser::resolve_browser_candidates;
use futures_util::{FutureExt, StreamExt};
use serde::de::DeserializeOwned;
use tokio::task::JoinHandle;
use tokio::time::{Instant, interval, timeout, timeout_at};
use uuid::Uuid;

use self::diagnostics::PageDiagnostics;

use crate::driver::UiSnapshot;
use crate::failure_bundle::{FailureBundle, FailureBundleInput, case_failure_dir};
use crate::fixture::{e2e_work_root, repo_web_static_dir};
use crate::server_harness::{E2eServerHarness, ServerHarnessOptions};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const UI_TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(40);
const DIAGNOSTICS_TIMEOUT: Duration = Duration::from_secs(2);

pub struct WebBrowser {
    browser: Browser,
    handler: Option<JoinHandle<()>>,
    profile: PathBuf,
    #[cfg(windows)]
    pid: Option<u32>,
    shut_down: bool,
    pages: Vec<WebPage>,
    steps: Vec<String>,
}

impl WebBrowser {
    pub async fn launch() -> Result<Self> {
        let mut last_error = None;
        for executable in resolve_browser_candidates(None).map_err(|error| format!("{error:?}"))? {
            let profile = e2e_work_root()
                .join("browsers")
                .join(Uuid::new_v4().simple().to_string());
            tokio::fs::create_dir_all(&profile).await?;
            let config = BrowserConfig::builder()
                .chrome_executable(&executable)
                .user_data_dir(&profile)
                .new_headless_mode()
                .launch_timeout(Duration::from_secs(15))
                .request_timeout(Duration::from_secs(30))
                .args([
                    "disable-component-update",
                    "disable-background-networking",
                    "no-first-run",
                    "no-proxy-server",
                ])
                .build();
            let error = match config {
                Ok(config) => match Browser::launch(config).await {
                    Ok((browser, mut events)) => {
                        #[cfg(windows)]
                        let mut browser = browser;
                        #[cfg(windows)]
                        let pid = browser
                            .get_mut_child()
                            .and_then(|child| child.as_mut_inner().id());
                        let handler = tokio::spawn(async move {
                            while let Some(item) = events.next().await {
                                if item.is_err() {
                                    break;
                                }
                            }
                        });
                        return Ok(Self {
                            browser,
                            handler: Some(handler),
                            profile,
                            #[cfg(windows)]
                            pid,
                            shut_down: false,
                            pages: vec![],
                            steps: vec![],
                        });
                    }
                    Err(error) => error.to_string(),
                },
                Err(error) => error,
            };
            let _ = remove_profile(&profile).await;
            last_error = Some(format!("{}: {error}", executable.display()));
        }
        Err(last_error
            .unwrap_or_else(|| "No local Chromium browser found".into())
            .into())
    }

    pub async fn context(&self) -> Result<WebContext> {
        let id = self
            .browser
            .create_browser_context(target::CreateBrowserContextParams::default())
            .await?;
        Ok(WebContext { id })
    }

    pub async fn page(&mut self, context: &WebContext) -> Result<WebPage> {
        let params = target::CreateTargetParams::builder()
            .url("about:blank")
            .browser_context_id(context.id.clone())
            .build()?;
        let page = self.browser.new_page(params).await?;
        let page = WebPage::configure(page).await?;
        self.pages.push(page.clone());
        Ok(page)
    }

    pub async fn shared_worker_count(&self, origin: &str) -> Result<usize> {
        let targets = self
            .browser
            .execute(target::GetTargetsParams::default())
            .await?;
        Ok(targets
            .result
            .target_infos
            .iter()
            .filter(|info| {
                info.r#type == "shared_worker" && info.url.starts_with(&format!("{origin}/"))
            })
            .count())
    }

    pub fn step(&mut self, description: impl Into<String>) {
        self.steps.push(description.into());
    }

    pub async fn shutdown(mut self) -> Result<()> {
        #[cfg(windows)]
        let pid = self.pid.or_else(|| {
            self.browser
                .get_mut_child()
                .and_then(|child| child.as_mut_inner().id())
        });
        let graceful = timeout(Duration::from_secs(2), async {
            self.browser.close().await?;
            self.browser.wait().await?;
            Result::Ok(())
        })
        .await;
        let mut forced = Ok(());
        if !matches!(graceful, Ok(Ok(()))) {
            #[cfg(windows)]
            if let Some(pid) = pid {
                let mut command = tokio::process::Command::new("taskkill.exe");
                command
                    .args(["/pid", &pid.to_string(), "/t", "/f"])
                    .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                    .kill_on_drop(true);
                let _ = timeout(Duration::from_secs(2), command.output()).await;
            }
            forced = match self.browser.try_wait() {
                Ok(Some(_)) => Ok(()),
                _ => self.browser.kill().await.transpose().map(|_| ()),
            };
        }
        if let Some(handler) = self.handler.take() {
            handler.abort();
            let _ = handler.await;
        }
        // Keep Drop armed if shutdown is cancelled while awaiting Chromium.
        self.shut_down = forced.is_ok();
        remove_profile(&self.profile).await?;
        forced?;
        Ok(())
    }

    /// Run one case with a real server, preserving the original assertion after diagnostics and teardown.
    pub async fn run(
        case: &str,
        options: ServerHarnessOptions,
        journey: impl AsyncFnOnce(&mut Self, &E2eServerHarness),
    ) {
        assert!(
            options.mount_web_static
                && (options.custom_static_dir.is_some() || repo_web_static_dir().is_some()),
            "Build the real Web SPA with npm run build --prefix src/web/frontend"
        );
        let server = E2eServerHarness::start_with_options(
            case,
            ServerHarnessOptions {
                include_web_fonts: true,
                ..options
            },
        )
        .await
        .expect("start E2E server");
        let mut browser = match Self::launch().await {
            Ok(browser) => browser,
            Err(error) => {
                server.shutdown().await;
                panic!("launch E2E browser: {error}");
            }
        };
        let outcome = AssertUnwindSafe(journey(&mut browser, &server))
            .catch_unwind()
            .await;
        if let Err(payload) = &outcome {
            let message = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("non-string panic");
            let _ = AssertUnwindSafe(browser.write_failure(case, message, &server))
                .catch_unwind()
                .await;
        }
        let shutdown = browser.shutdown().await;
        server.shutdown().await;
        if let Err(payload) = outcome {
            if let Err(error) = shutdown {
                eprintln!("{case}: browser teardown: {error}");
            }
            resume_unwind(payload);
        }
        shutdown.expect("shut down E2E browser and remove its profile");
    }

    async fn write_failure(&self, case: &str, message: &str, server: &E2eServerHarness) {
        let mut snapshot = UiSnapshot {
            surface: "web".into(),
            ..Default::default()
        };
        let mut screenshot_path = None;
        if let Some(page) = self.pages.last() {
            snapshot = timeout(DIAGNOSTICS_TIMEOUT, page.snapshot())
                .await
                .unwrap_or_else(|_| UiSnapshot {
                    console_errors: page.errors(),
                    ..snapshot
                });
            let path = case_failure_dir(case).join("screenshot.png");
            if matches!(
                timeout(DIAGNOSTICS_TIMEOUT, page.capture_screenshot(&path)).await,
                Ok(Ok(()))
            ) {
                screenshot_path = Some(path.display().to_string());
            }
        }
        let events = server.recent_events(20);
        let frames = server
            .mock_llm
            .as_ref()
            .map_or_else(Vec::new, |mock| mock.recent_sse_frames(15));
        let bundle = FailureBundle::build(FailureBundleInput {
            case_name: case,
            surface: "web",
            failed_step: self
                .steps
                .last()
                .map_or("initialize browser journey", String::as_str),
            assertion_message: message,
            step_trail: self.steps.clone(),
            ui_snapshot: snapshot,
            collected_events: &events,
            sse_frames: &frames,
            screenshot_path,
        });
        match bundle.write_to_disk() {
            Ok(path) => eprintln!("{case}: failure bundle: {}", path.display()),
            Err(error) => eprintln!("{case}: failure bundle: {error}"),
        }
    }
}

impl Drop for WebBrowser {
    fn drop(&mut self) {
        if self.shut_down {
            return;
        }
        // Non-blocking fallback when an async task is canceled before `shutdown().await`.
        if let Some(handler) = self.handler.take() {
            handler.abort();
        }
        #[cfg(windows)]
        if let Some(pid) = self.pid
            && !matches!(self.browser.try_wait(), Ok(Some(_)))
        {
            use std::os::windows::process::CommandExt;
            let _ = std::process::Command::new("taskkill.exe")
                .args(["/pid", &pid.to_string(), "/t", "/f"])
                .creation_flags(0x0800_0000)
                .spawn();
        }
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

async fn remove_profile(profile: &Path) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut ticks = interval(POLL);
    loop {
        match tokio::fs::remove_dir_all(profile).await {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) if Instant::now() >= deadline => {
                return Err(
                    format!("remove Chromium profile {}: {error}", profile.display()).into(),
                );
            }
            Err(_) => {
                ticks.tick().await;
            }
        }
    }
}

pub struct WebContext {
    id: BrowserContextId,
}

impl WebContext {
    pub async fn close(self, browser: &mut WebBrowser) -> Result<()> {
        browser.browser.dispose_browser_context(self.id).await?;
        Ok(())
    }
}

#[derive(Clone)]
pub struct WebPage {
    page: Page,
    diagnostics: Arc<PageDiagnostics>,
}

impl WebPage {
    async fn configure(page: Page) -> Result<Self> {
        let diagnostics = Arc::new(PageDiagnostics::attach(&page).await?);
        let page = Self { page, diagnostics };
        page.set_reduced_motion(true).await?;
        Ok(page)
    }

    pub async fn set_reduced_motion(&self, reduced: bool) -> Result<()> {
        self.page
            .emulate_media_features(vec![emulation::MediaFeature {
                name: "prefers-reduced-motion".into(),
                value: if reduced { "reduce" } else { "no-preference" }.into(),
            }])
            .await?;
        Ok(())
    }

    /// Install page-local device doubles before the SPA can request hardware access.
    pub async fn add_init_script(&self, script: &str) -> Result<()> {
        self.page.add_init_script(script).await?;
        Ok(())
    }

    pub async fn goto(&self, url: &str) -> Result<()> {
        self.page.goto(url).await?;
        Ok(())
    }

    /// Observe the actual redirect status and destination without exposing the one-time URL.
    pub async fn goto_redirect(&self, url: &str) -> Result<(i64, String)> {
        let mut redirects = self
            .page
            .event_listener::<network::EventRequestWillBeSent>()
            .await?;
        self.goto(url).await?;
        timeout(UI_TIMEOUT, async {
            while let Some(event) = redirects.next().await {
                if let Some(response) = &event.redirect_response
                    && response.url == url
                {
                    return Ok((response.status, event.request.url.clone()));
                }
            }
            Err("navigation did not emit a redirect".into())
        })
        .await?
    }

    pub async fn cookies(&self) -> Result<Vec<Cookie>> {
        Ok(self.page.get_cookies().await?)
    }

    pub async fn reload(&self) -> Result<()> {
        self.page.reload().await?;
        Ok(())
    }

    pub async fn activate(&self) -> Result<()> {
        self.page.bring_to_front().await?;
        Ok(())
    }

    pub async fn set_viewport(&self, width: i64, height: i64) -> Result<()> {
        self.page
            .execute(emulation::SetDeviceMetricsOverrideParams::new(
                width, height, 1.0, false,
            ))
            .await?;
        Ok(())
    }

    pub async fn eval_json<T: DeserializeOwned>(&self, expression: &str) -> Result<T> {
        let params = runtime::EvaluateParams::builder()
            .expression(expression)
            .return_by_value(true)
            .await_promise(true)
            .build()?;
        Ok(self.page.evaluate(params).await?.into_value()?)
    }

    pub async fn wait_for(&self, description: &str, condition: &str) -> Result<()> {
        wait_until(description, UI_TIMEOUT, || async {
            self.eval_json(condition).await
        })
        .await
    }

    pub async fn wait_for_selector(&self, selector: &str) -> Result<()> {
        let literal = serde_json::to_string(selector)?;
        self.wait_for(selector, &format!("[...document.querySelectorAll({literal})].some(e => e.getClientRects().length && getComputedStyle(e).visibility === 'visible')")).await
    }

    pub async fn wait_for_text(&self, text: &str) -> Result<()> {
        self.wait_for_text_within(text, UI_TIMEOUT).await
    }

    pub async fn wait_for_text_within(&self, text: &str, timeout: Duration) -> Result<()> {
        let literal = serde_json::to_string(text)?;
        let condition = format!("document.body.innerText.includes({literal})");
        wait_until(text, timeout, || async { self.eval_json(&condition).await }).await
    }

    pub async fn click(&self, selector: &str) -> Result<()> {
        self.click_matching(selector, None).await
    }

    /// Dispatches a direct CDP pointer click at `(x, y)` for fuzzing without selector wait retries.
    pub async fn click_point(&self, x: f64, y: f64) -> Result<()> {
        self.page
            .click(chromiumoxide::layout::Point::new(x, y))
            .await?;
        Ok(())
    }

    /// Inserts arbitrary Unicode text at the currently focused element via CDP.
    pub async fn insert_text(&self, text: &str) -> Result<()> {
        if text.is_empty() {
            self.press_key("Backspace").await?;
        } else {
            self.page
                .execute(input::InsertTextParams::new(text))
                .await?;
        }
        Ok(())
    }

    pub async fn click_text(&self, selector: &str, text: &str) -> Result<()> {
        self.click_matching(selector, Some(text)).await
    }

    async fn click_matching(&self, selector: &str, text: Option<&str>) -> Result<()> {
        let selector_json = serde_json::to_string(selector)?;
        let text_json = serde_json::to_string(&text)?;
        let description = text.map_or_else(
            || selector.to_owned(),
            |text| format!("{selector} with text {text:?}"),
        );
        // Resolve fresh DOM geometry in one evaluation and check the hit target.
        // Only geometry is retried; the actual pointer click is sent once.
        let hit_test = format!(
            r#"(() => {{
            for (const node of document.querySelectorAll({selector_json})) {{
                if ({text_json} !== null && node.innerText?.trim() !== {text_json}) continue;
                if (!node.getClientRects().length || getComputedStyle(node).visibility !== 'visible' ||
                    node.closest('[inert]') || node.disabled || node.getAttribute('aria-disabled') === 'true') continue;
                node.scrollIntoView({{ block: 'center', inline: 'nearest', behavior: 'instant' }});
                const box = node.getBoundingClientRect();
                const top = Math.max(0, box.top), bottom = Math.min(innerHeight, box.bottom);
                if (top >= bottom) continue;
                for (const ratio of [0.5, 0.2, 0.8]) {{
                    const x = box.left + ratio * box.width, y = (top + bottom) / 2;
                    if (node.contains(document.elementFromPoint(x, y))) return [true, x, y];
                }}
            }}
            return [false, 0, 0];
        }})()"#
        );
        let position = poll_value(&format!("clickable {description}"), UI_TIMEOUT, || async {
            let (found, x, y): (bool, f64, f64) = self.eval_json(&hit_test).await?;
            Ok(found.then_some((x, y)))
        })
        .await;
        let (x, y) = match position {
            Ok(point) => point,
            Err(error) => {
                let inspect = format!(
                    r#"[...document.querySelectorAll({selector_json})].slice(0, 5).map(node => {{
                    const {{x, y, width, height}} = node.getBoundingClientRect();
                    const hit = document.elementFromPoint(x + width / 2, y + height / 2);
                    return {{x, y, width, height, disabled: !!node.disabled, inert: !!node.closest('[inert]'),
                        hit: hit?.localName, hitClass: hit?.getAttribute('class')?.slice(0, 150)}};
                }})"#
                );
                let detail = timeout(
                    Duration::from_secs(1),
                    self.eval_json::<serde_json::Value>(&inspect),
                )
                .await;
                return Err(format!("{error}; hit test: {detail:?}").into());
            }
        };
        self.page
            .click(chromiumoxide::layout::Point::new(x, y))
            .await?;
        Ok(())
    }

    pub async fn focus(&self, selector: &str) -> Result<()> {
        let literal = serde_json::to_string(selector)?;
        self.wait_for(
            &format!("focus {selector}"),
            &format!(
                r#"(() => {{
            const node = document.querySelector({literal});
            node?.focus();
            return !!node && document.activeElement === node;
        }})()"#
            ),
        )
        .await
    }

    pub async fn fill(&self, selector: &str, value: &str) -> Result<()> {
        self.click(selector).await?;
        self.press_key("Ctrl+a").await?;
        if value.is_empty() {
            self.press_key("Backspace").await?;
        } else {
            self.page
                .execute(input::InsertTextParams::new(value))
                .await?;
        }
        Ok(())
    }

    /// Dispatch a real Chromium key event, including modifier state for global shortcuts.
    pub async fn press_key(&self, key: &str) -> Result<()> {
        let (modifiers, key) = key.strip_prefix("Ctrl+").map_or((0, key), |key| (2, key));
        let (dom_key, code, vk) = match key {
            "Enter" => ("Enter", "Enter".into(), 13),
            "Escape" => ("Escape", "Escape".into(), 27),
            "Backspace" => ("Backspace", "Backspace".into(), 8),
            "Tab" => ("Tab", "Tab".into(), 9),
            "ArrowLeft" => ("ArrowLeft", "ArrowLeft".into(), 37),
            "ArrowRight" => ("ArrowRight", "ArrowRight".into(), 39),
            "ArrowDown" => ("ArrowDown", "ArrowDown".into(), 40),
            "AltRight" => ("Alt", "AltRight".into(), 165),
            letter if letter.len() == 1 && letter.as_bytes()[0].is_ascii_alphabetic() => {
                let upper = letter.to_ascii_uppercase();
                (key, format!("Key{upper}"), i64::from(upper.as_bytes()[0]))
            }
            _ => return Err(format!("Unsupported E2E key: {key}").into()),
        };
        let down = if key == "Enter" {
            input::DispatchKeyEventType::KeyDown
        } else {
            input::DispatchKeyEventType::RawKeyDown
        };
        for kind in [down, input::DispatchKeyEventType::KeyUp] {
            let mut event = input::DispatchKeyEventParams::builder()
                .r#type(kind.clone())
                .key(dom_key)
                .code(&code)
                .windows_virtual_key_code(vk)
                .modifiers(
                    if key == "AltRight" && kind != input::DispatchKeyEventType::KeyUp {
                        modifiers | 1
                    } else {
                        modifiers
                    },
                );
            if kind == input::DispatchKeyEventType::KeyDown {
                event = event.text("\r");
            }
            self.page.execute(event.build()?).await?;
        }
        Ok(())
    }

    pub fn errors(&self) -> Vec<String> {
        self.diagnostics.errors()
    }

    pub async fn snapshot(&self) -> UiSnapshot {
        let mut snapshot: UiSnapshot = self.eval_json(r#"(() => {
            const visible = e => e.getClientRects().length && getComputedStyle(e).visibility === 'visible';
            const label = e => e.getAttribute('aria-label') || e.getAttribute('data-testid') || e.id || e.innerText?.trim().slice(0, 80) || e.localName;
            return {
                surface: 'web', route: location.pathname,
                active_session_id: location.pathname.match(/^\/s\/([^/]+)/)?.[1] ?? null,
                visible_nodes: [...document.querySelectorAll('h1,h2,[role],button,textarea,input,[data-testid]')].filter(visible).map(label).slice(0, 48),
                active_modals: [...document.querySelectorAll('dialog[open]')].map(label),
                visible_texts: document.body.innerText.split('\n').map(s => s.trim()).filter(Boolean).slice(0, 40),
                console_errors: []
            };
        })()"#).await.unwrap_or_else(|_| UiSnapshot { surface: "web".into(), ..Default::default() });
        snapshot.console_errors = self.errors();
        snapshot
    }

    pub async fn capture_screenshot(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let png = self.page.screenshot(ScreenshotParams::default()).await?;
        tokio::fs::write(path, png).await?;
        Ok(())
    }
}

/// Poll a real browser predicate with a total deadline, including the CDP round trips.
pub async fn wait_until<F, Fut>(
    description: &str,
    duration: Duration,
    mut predicate: F,
) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<bool>>,
{
    poll_value(description, duration, || {
        let attempt = predicate();
        async { Ok(attempt.await?.then_some(())) }
    })
    .await
}

async fn poll_value<T, F, Fut>(description: &str, duration: Duration, mut attempt: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Option<T>>>,
{
    let deadline = Instant::now() + duration;
    let mut ticks = interval(POLL);
    let mut last_error = None;
    while timeout_at(deadline, ticks.tick()).await.is_ok() {
        match timeout_at(deadline, attempt()).await {
            Ok(Ok(Some(value))) => return Ok(value),
            Ok(Ok(None)) => {}
            Ok(Err(error)) => last_error = Some(error),
            Err(_) => break,
        }
    }
    Err(format!("Timed out waiting for {description}; last CDP error: {last_error:?}").into())
}
