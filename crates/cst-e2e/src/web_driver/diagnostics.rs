//! Per-page CDP diagnostics retained in a bounded ring.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use chromiumoxide::cdp::browser_protocol::{log, network};
use chromiumoxide::cdp::js_protocol::runtime;
use chromiumoxide::page::Page;
use futures_util::StreamExt;
use tokio::task::JoinHandle;

use super::Result;

type Errors = Arc<Mutex<VecDeque<String>>>;
const MAX_ERRORS: usize = 32;

pub(super) struct PageDiagnostics {
    errors: Errors,
    task: JoinHandle<()>,
}

impl Drop for PageDiagnostics {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn record(errors: &Errors, message: String) {
    let mut entries = errors.lock().expect("browser error ring");
    if entries.len() == MAX_ERRORS {
        entries.pop_front();
    }
    entries.push_back(
        cst_collect::redact_hard_credentials(&message)
            .chars()
            .take(500)
            .collect(),
    );
}

impl PageDiagnostics {
    pub(super) async fn attach(page: &Page) -> Result<Self> {
        let mut console = page
            .event_listener::<runtime::EventConsoleApiCalled>()
            .await?;
        let mut exceptions = page
            .event_listener::<runtime::EventExceptionThrown>()
            .await?;
        let mut logs = page.event_listener::<log::EventEntryAdded>().await?;
        let mut responses = page
            .event_listener::<network::EventResponseReceived>()
            .await?;
        let mut failed = page.event_listener::<network::EventLoadingFailed>().await?;
        page.execute(runtime::EnableParams::default()).await?;
        page.execute(log::EnableParams::default()).await?;
        page.execute(network::EnableParams::default()).await?;
        let errors = Errors::default();
        let ring = Arc::clone(&errors);
        let diagnostics = tokio::spawn(async move {
            loop {
                tokio::select! {
                    item = console.next() => {
                        let Some(event) = item else { break };
                        if event.r#type == runtime::ConsoleApiCalledType::Error {
                            let args = event.args.iter().filter_map(|arg| {
                                arg.value.as_ref().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
                                    .or_else(|| arg.description.clone())
                            }).collect::<Vec<_>>().join(" ");
                            record(&ring, format!("console.error: {args}"));
                        }
                    }
                    item = exceptions.next() => {
                        let Some(event) = item else { break };
                        let detail = &event.exception_details;
                        let reason = detail.exception.as_ref().and_then(|value| value.description.as_deref()).unwrap_or(&detail.text);
                        record(&ring, format!("uncaught JS: {reason}"));
                    }
                    item = logs.next() => {
                        let Some(event) = item else { break };
                        let url = event.entry.url.as_deref().unwrap_or_default().split(['?', '#']).next().unwrap_or_default();
                        // Chromium probes this optional icon even when the SPA declares no favicon.
                        let missing_favicon = url.ends_with("/favicon.ico") && event.entry.text.contains("404");
                        // Log reporting deliberately drops rate-limited telemetry during rapid route navigation.
                        let telemetry_throttled = url.ends_with("/api/logs/web")
                            && event.entry.source == log::LogEntrySource::Network
                            && event.entry.text.contains("429");
                        if event.entry.level == log::LogEntryLevel::Error && !missing_favicon && !telemetry_throttled {
                            record(&ring, format!("browser log ({:?}) {url}: {}", event.entry.source, event.entry.text));
                        }
                    }
                    item = responses.next() => {
                        let Some(event) = item else { break };
                        if event.response.status >= 500 {
                            let url = event.response.url.split(['?', '#']).next().unwrap_or_default();
                            record(&ring, format!("HTTP {} {url}", event.response.status));
                        }
                    }
                    item = failed.next() => {
                        let Some(event) = item else { break };
                        // Navigation and deliberate SSE disconnects cancel the pending resource.
                        if event.canceled != Some(true) && event.error_text != "net::ERR_ABORTED" {
                            record(&ring, format!("failed resource {:?} ({}): {}", event.r#type, event.request_id.as_ref(), event.error_text));
                        }
                    }
                }
            }
        });
        Ok(Self {
            errors,
            task: diagnostics,
        })
    }

    pub(super) fn errors(&self) -> Vec<String> {
        self.errors
            .lock()
            .expect("browser error ring")
            .iter()
            .cloned()
            .collect()
    }
}
