//! Pure-memory runtime fact collection layer (`crates/cst-collect`) shared by `cst-pilot.exe`,
//! `cst-server.exe`, and `cst-updater.exe`. Depends exclusively on `serde` and `serde_json`.

pub mod domain;
pub mod event;
pub mod hub;
pub mod normalize;
pub mod sanitize_url;
pub mod tracker;

pub use domain::{
    DomainMask, EventDomain, EventOrigin, ProcessRole, SeverityLevel, SubscriptionFilter,
};
pub use event::{
    ClientAttributes, CollectedEvent, CollectedPayload, DesktopAttributes, ErrorDetail, EventDraft,
    LifecycleAttributes, ModelAttributes, ProcessAttributes, ServerAttributes, SessionAttributes,
    ToolAttributes,
};
pub use hub::{
    CollectionHub, EventSubscriber, SubscriptionGuard, SubscriptionId, fallback_utc_rfc3339_millis,
    generate_process_instance_id,
};
pub use normalize::{
    ToolResultFeatures, extract_tool_result_features, normalize_tool_scope,
    resolve_provider_currency, sanitize_public_distribution_token,
};
pub use sanitize_url::{
    contains_bitlocker_recovery_password, is_sensitive_object_key,
    mask_bitlocker_recovery_passwords, redact_hard_credentials, redact_json_hard_credentials,
    sanitize_url_or_path, summarize_tool_arguments,
};
pub use tracker::{
    CompletedModelTiming, CompletedToolTiming, FirstDeltaObservation, InFlightTracker, ToolTrackKey,
};

/// Validates `X-CST-Request-Id` correlation identifiers (`[A-Za-z0-9_-]{1,64}`).
pub fn validate_http_request_id(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    if trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        Some(trimmed)
    } else {
        None
    }
}

/// Zero-allocation fast-path macro that checks `hub.is_enabled(domain, level)` before evaluating
/// message/attribute builders, and stamps compile-time `env!("CARGO_PKG_NAME")` and `module_path!()`.
#[macro_export]
macro_rules! emit_collected {
    ($hub:expr, $domain:expr, $level:expr, $event_name:expr, $message:expr $(, $build:expr)?) => {{
        let __hub: &$crate::CollectionHub = $hub;
        let __domain: $crate::EventDomain = $domain;
        let __level: $crate::SeverityLevel = $level;
        if __hub.is_enabled(__domain, __level) {
            #[allow(unused_mut)]
            let mut __draft = $crate::EventDraft::new(
                __domain,
                __level,
                env!("CARGO_PKG_NAME"),
                module_path!(),
                $event_name,
                $message,
            );
            $(
                let __apply: fn($crate::EventDraft) -> $crate::EventDraft = $build;
                __draft = __apply(__draft);
            )?
            __hub.emit_draft(__draft);
        }
    }};
    ($hub:expr, $domain:expr, $level:expr, $event_name:expr, $message:expr => |$draft:ident| $body:expr) => {{
        let __hub: &$crate::CollectionHub = $hub;
        let __domain: $crate::EventDomain = $domain;
        let __level: $crate::SeverityLevel = $level;
        if __hub.is_enabled(__domain, __level) {
            let $draft = $crate::EventDraft::new(
                __domain,
                __level,
                env!("CARGO_PKG_NAME"),
                module_path!(),
                $event_name,
                $message,
            );
            let __built: $crate::EventDraft = $body;
            __hub.emit_draft(__built);
        }
    }};
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use super::*;

    struct MemorySubscriber {
        filter: SubscriptionFilter,
        events: Mutex<Vec<CollectedEvent>>,
    }

    impl MemorySubscriber {
        fn new(filter: SubscriptionFilter) -> Arc<Self> {
            Arc::new(Self {
                filter,
                events: Mutex::new(Vec::new()),
            })
        }
    }

    impl EventSubscriber for MemorySubscriber {
        fn filter(&self) -> SubscriptionFilter {
            self.filter
        }

        fn on_collected_event(&self, event: &CollectedEvent) {
            self.events.lock().unwrap().push(event.clone());
        }
    }

    #[test]
    fn sanitize_url_strips_tickets_tokens_percent_encoded_keys_and_fragments() {
        assert_eq!(
            sanitize_url_or_path("http://127.0.0.1:18432/?ticket=abc123&view=chat#oauth_token=xyz"),
            "http://127.0.0.1:18432/?view=chat"
        );
        assert_eq!(
            sanitize_url_or_path("/api/web-entry?%54%69%63%6b%65%74=secret999"),
            "/api/web-entry"
        );
        assert_eq!(
            sanitize_url_or_path("https://admin:hunter2@example.com/search?q=ntfs&apiKey=sk-1234"),
            "https://example.com/search?q=ntfs"
        );
    }

    #[test]
    fn redact_token_fields_and_entire_bearer_token() {
        let raw = "Bearer a~b/c== token=one Secret: two count=3";
        assert_eq!(
            redact_hard_credentials(raw),
            "Bearer [REDACTED] token=[REDACTED] Secret: [REDACTED] count=3"
        );
        let mut fields = json!({"Token":"sample", "tokens":3});
        assert_eq!(
            summarize_tool_arguments("read", &fields),
            json!({"tokens":3})
        );
        redact_json_hard_credentials(&mut fields);
        assert_eq!(fields, json!({"Token":"[REDACTED]", "tokens":3}));
    }

    #[test]
    fn redaction_handles_quoted_values_header_whitespace_and_case_insensitive_urls() {
        let raw = concat!(
            "Bearer\tabc ",
            "Cookie: a=cookie-one;   b=cookie-two ",
            r#"{"api_key":"two words","password":"quoted \" tail","status":"ok"} "#,
            "HTTPS://user:pass@example.com/search?%74icket=fake-ticket&view=chat",
        );
        let redacted = redact_hard_credentials(raw);
        for secret in [
            "abc",
            "cookie-one",
            "cookie-two",
            "two words",
            "quoted",
            "tail",
            "user:pass",
            "fake-ticket",
        ] {
            assert!(!redacted.contains(secret), "{redacted}");
        }
        assert!(redacted.contains(r#""status":"ok""#));
        assert!(redacted.contains("HTTPS://example.com/search?view=chat"));
        assert_eq!(redact_hard_credentials(&redacted), redacted);

        // Unquoted KV secrets must never stop at Chinese punctuation, and fullwidth/quoted
        // secrets adjacent via Chinese punctuation must all be redacted.
        for (sample, leaked) in [
            ("password=，ExampleSecret123", "ExampleSecret123"),
            ("password=abc，ExampleSecret123", "ExampleSecret123"),
            (
                "appToken：live_tok_987654，API_KEY：「super secret val」",
                "live_tok_987654",
            ),
            (
                "appToken：live_tok_987654，API_KEY：「super secret val」",
                "secret",
            ),
            ("token=foo，password=「two word secret」", "two"),
            ("token=foo，password=「two word secret」", "secret"),
        ] {
            let out = redact_hard_credentials(sample);
            assert!(
                !out.contains(leaked),
                "secret `{leaked}` leaked from `{sample}` -> `{out}`"
            );
            assert!(out.contains("[REDACTED]"), "{out}");
        }
    }

    #[test]
    fn redaction_bounds_nested_urls_and_removes_secrets_from_object_keys() {
        let raw = format!(
            "{}https://user:pass@example.com",
            "https://example.com/?next=".repeat(64)
        );
        let redacted = redact_hard_credentials(&raw);
        assert!(!redacted.contains("user:pass"));
        assert!(redacted.contains("[REDACTED]"));
        assert!(redacted.len() < raw.len());

        let mut value = json!({"nested": {"Bearer synthetic-key": 42, "normal": "kept"}});
        let summary = summarize_tool_arguments("read", &value);
        redact_json_hard_credentials(&mut value);
        assert_eq!(value, json!({"nested": {"normal": "kept"}}));
        assert_eq!(summary, value);
    }

    #[test]
    fn tool_argument_summary_strips_secrets_and_recovery_passwords_while_preserving_paths() {
        let args = json!({
            "volume": "D:",
            "scope": "unlock",
            "recoveryPassword": "111111-222222-333333-444444-555555-666666-777777-888888",
            "note": "key 123456-234567-345678-456789-567890-678901-789012-890123 inside text",
            "apiKey": "sk-secret",
            "path": "C:\\Windows\\System32\\drivers"
        });
        let summary = summarize_tool_arguments("bitlocker", &args);
        assert_eq!(summary["volume"], "D:");
        assert_eq!(summary["path"], "C:\\Windows\\System32\\drivers");
        assert!(summary.get("recoveryPassword").is_none());
        assert!(summary.get("apiKey").is_none());
        assert_eq!(
            summary["note"],
            "key [REDACTED_RECOVERY_PASSWORD] inside text"
        );
    }

    #[test]
    fn script_tool_summaries_only_record_code_size() {
        let code = "# 本地诊断\n'synthetic-private-value'";
        for tool in ["pwsh", "codemode"] {
            assert_eq!(
                summarize_tool_arguments(tool, &json!({"code": code})),
                json!({"codeBytes": code.len(), "codeLines": 2})
            );
        }
    }

    #[test]
    fn normalize_scope_and_tool_features_match_telemetry_rules() {
        assert_eq!(
            normalize_tool_scope("sys", &json!({})),
            Some("overview".to_owned())
        );
        assert_eq!(
            normalize_tool_scope("disk", &json!({"scope": "invalid"})),
            None
        );
        assert_eq!(
            normalize_tool_scope("disk", &json!({"scope": "usage"})),
            Some("usage".to_owned())
        );
        assert_eq!(normalize_tool_scope("read", &json!({"scope": "x"})), None);

        let features = extract_tool_result_features(
            "ls",
            None,
            false,
            r#"{"outputTruncated":true}"#,
            &json!({"degradedFrom": "mft_access_denied"}),
        );
        assert_eq!(features.result_bytes, 24);
        assert!(features.is_truncated);
        assert!(features.is_degraded);
        assert_eq!(features.delivered_item_count, None);

        let rb = extract_tool_result_features(
            "runbook",
            None,
            false,
            "ok",
            &json!({"items": [{"cmd": "a"}, {"cmd": "b"}]}),
        );
        assert_eq!(rb.delivered_item_count, Some(2));
    }

    #[test]
    fn hub_precheck_unsubscription_and_compile_time_crate_name_work() {
        let hub = CollectionHub::new(
            ProcessRole::Server,
            4242,
            "srv_abcdef",
            Arc::new(|| "2026-12-02T23:00:00.000+08:00".to_owned()),
        );
        assert!(!hub.is_enabled(EventDomain::Server, SeverityLevel::Info));

        let sub = MemorySubscriber::new(SubscriptionFilter::new(
            DomainMask::single(EventDomain::Server),
            SeverityLevel::Info,
        ));
        let guard = hub.subscribe(sub.clone());
        assert!(hub.is_enabled(EventDomain::Server, SeverityLevel::Info));
        assert!(!hub.is_enabled(EventDomain::Server, SeverityLevel::Debug));
        assert!(!hub.is_enabled(EventDomain::Tool, SeverityLevel::Error));

        let mut evaluated = false;
        emit_collected!(
            &hub,
            EventDomain::Server,
            SeverityLevel::Debug,
            "server.debug_skipped",
            {
                evaluated = true;
                "should not evaluate"
            }
        );
        assert!(!evaluated);

        emit_collected!(
            &hub,
            EventDomain::Server,
            SeverityLevel::Info,
            "server.http_completed",
            "HTTP 路由完成" => |d| d
                .with_http_request_id(Some("req_01".to_owned()))
                .with_duration_ms(Some(12))
                .with_attributes(CollectedPayload::server(ServerAttributes {
                    http_method: Some("GET".to_owned()),
                    route_path: Some("/api/health".to_owned()),
                    http_status: Some(200),
                    ..Default::default()
                }))
        );

        let recorded = sub.events.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].crate_name, "cst-collect");
        assert_eq!(recorded[0].process_name, ProcessRole::Server);
        assert_eq!(recorded[0].process_id, 4242);
        assert_eq!(recorded[0].process_instance_id, "srv_abcdef");
        assert_eq!(recorded[0].http_request_id.as_deref(), Some("req_01"));

        drop(guard);
        assert!(!hub.is_enabled(EventDomain::Server, SeverityLevel::Info));
    }

    #[test]
    fn subscribers_can_reenter_registry_when_refreshing_or_dropping() {
        struct ReentrantSubscriber {
            hub: std::sync::Weak<CollectionHub>,
            own_id: Mutex<Option<SubscriptionId>>,
            dropped: std::sync::mpsc::Sender<()>,
        }

        impl EventSubscriber for ReentrantSubscriber {
            fn filter(&self) -> SubscriptionFilter {
                if let Some(id) = self.own_id.lock().unwrap().take() {
                    assert!(self.hub.upgrade().unwrap().unsubscribe(id));
                }
                SubscriptionFilter::all(SeverityLevel::Info)
            }

            fn on_collected_event(&self, _: &CollectedEvent) {}
        }

        impl Drop for ReentrantSubscriber {
            fn drop(&mut self) {
                self.hub.upgrade().unwrap().refresh_filters();
                self.dropped.send(()).unwrap();
            }
        }

        let (dropped, done) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let hub = CollectionHub::with_default_identity(ProcessRole::Server);
            let sub = Arc::new(ReentrantSubscriber {
                hub: Arc::downgrade(&hub),
                own_id: Mutex::new(None),
                dropped,
            });
            let id = hub.subscribe_detached(sub.clone());
            *sub.own_id.lock().unwrap() = Some(id);
            drop(sub);
            hub.refresh_filters();
            assert!(!hub.is_enabled(EventDomain::Model, SeverityLevel::Info));
            assert_eq!(hub.callback_error_count(), 0);
        });

        done.recv_timeout(std::time::Duration::from_secs(2))
            .expect("subscriber deadlocked");
        worker.join().unwrap();
    }

    #[test]
    fn tracker_returns_none_for_missing_entries_and_isolates_generations() {
        let tracker = InFlightTracker::new();
        assert!(tracker.finish_tool(1, 1, "missing").is_none());
        assert!(tracker.start_tool(1, 2, "call_1", "sys", Some("overview".into())));
        tracker.clear_session_generation(1);
        assert!(tracker.finish_tool(1, 2, "call_1").is_none());
    }
}
