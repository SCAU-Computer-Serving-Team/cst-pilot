//! Shared Bombadil-style property-based monkey testing core for Desktop and Web E2E.
//!
//! Provides deterministic PRNG, adversarial weird-character corpus, trace recording for replay,
//! and host-safe fake executors (Runbook, BitLocker, export opener/renderer, and MockLLM).

use std::collections::VecDeque;

const DEFAULT_SEEDS: &[u64] = &[0x5EED_CAFE_0001, 0x5EED_CAFE_0002];
const DEFAULT_STEPS: usize = 60;
const TRACE_LIMIT: usize = 80;

/// Adversarial and boundary strings covering empty input, whitespace, HTML/XSS, markdown links,
/// emoji ZWJ clusters, RTL/zero-width marks, long unbreakable tokens, and path/command patterns.
pub const WEIRD_INPUTS: &[&str] = &[
    "",
    "   \n\t  ",
    "<script>alert(1)</script><img src=x onerror=alert(1)>",
    "![trap](javascript:alert(1)) [x](file:///C:/Windows/System32)",
    "👨‍👩‍👧‍👦🇺🇸\u{200B}\u{202E}abc\u{0301}测试边界",
    "C:\\Windows\\System32\\cmd.exe /c echo 你好 & whoami",
    "../../config/auth.json",
    "{\"nested\":[null,true,1e308,\"\\\\\\\"\\n\"]}",
    "A_LONG_UNBREAKABLE_TOKEN_0123456789_ABCDEFGHIJKLMNOPQRSTUVWXYZ_0123456789_ABCDEFGHIJKLMNOPQRSTUVWXYZ_0123456789_ABCDEFGHIJKLMNOPQRSTUVWXYZ",
];

/// SplitMix64 deterministic PRNG so any failure is 100% reproducible from its seed.
#[derive(Debug, Clone)]
pub struct MonkeyRng {
    state: u64,
}

impl MonkeyRng {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn range(&mut self, upper: usize) -> usize {
        if upper == 0 {
            return 0;
        }
        (self.next_u64() % (upper as u64)) as usize
    }

    pub fn choose<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        if items.is_empty() {
            None
        } else {
            Some(&items[self.range(items.len())])
        }
    }

    pub fn weird_input(&mut self) -> &'static str {
        self.choose(WEIRD_INPUTS).expect("WEIRD_INPUTS non-empty")
    }
}

/// Seeds to run; override via `CST_E2E_MONKEY_SEED` (decimal or `0x...` hex) for single-seed replay.
pub fn monkey_seeds() -> Vec<u64> {
    if let Ok(raw) = std::env::var("CST_E2E_MONKEY_SEED") {
        let trimmed = raw.trim();
        if let Some(hex) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
            && let Ok(parsed) = u64::from_str_radix(hex, 16)
        {
            return vec![parsed];
        }
        if let Ok(parsed) = trimmed.parse::<u64>() {
            return vec![parsed];
        }
    }
    DEFAULT_SEEDS.to_vec()
}

/// Step count per seed; override via `CST_E2E_MONKEY_STEPS` for marathon stress runs.
pub fn monkey_steps() -> usize {
    std::env::var("CST_E2E_MONKEY_STEPS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_STEPS)
}

/// Bounded action trace for shrinking/reproducing invariant violations.
#[derive(Debug, Clone)]
pub struct MonkeyTrace {
    seed: u64,
    total_steps: usize,
    recent: VecDeque<String>,
}

impl MonkeyTrace {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            total_steps: 0,
            recent: VecDeque::with_capacity(TRACE_LIMIT),
        }
    }

    pub fn push(&mut self, action: impl Into<String>) {
        self.total_steps += 1;
        if self.recent.len() == TRACE_LIMIT {
            self.recent.pop_front();
        }
        self.recent
            .push_back(format!("#{:03} {}", self.total_steps, action.into()));
    }

    pub fn replay_hint(&self) -> String {
        let steps: Vec<&str> = self.recent.iter().map(String::as_str).collect();
        format!(
            "seed=0x{:X} (replay: CST_E2E_MONKEY_SEED=0x{:X} CST_E2E_MONKEY_STEPS={})\nrecent_actions:\n  {}",
            self.seed,
            self.seed,
            self.total_steps.max(1),
            steps.join("\n  ")
        )
    }
}

#[cfg(feature = "inprocess-server")]
pub mod sandbox {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use cst_kit::bitlocker::core::{BitLockerSource, Executor};
    use cst_kit::bitlocker::model::{Protector, Scope, Snapshot, Volume};
    use cst_kit::diagnostics::win_native::{Control, NativeError};
    use cst_kit::runbook::exec::RunbookExecutionDetails;
    use cst_server::RunbookExecutorFn;
    use cst_server::error::ServiceError;
    use cst_server::exports::{ExportEmitFn, ExportRenderer};
    use pi_ai::BoxFuture;
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use crate::mock_llm::{MockLlmServer, MockToolCall, MockTurn};
    use crate::server_harness::ServerHarnessOptions;

    /// Records every runbook command sent to the fake executor without touching the host OS.
    #[derive(Default)]
    pub struct FakeRunbookLog {
        pub executed_commands: Mutex<Vec<String>>,
    }

    impl FakeRunbookLog {
        pub fn count(&self) -> usize {
            self.executed_commands
                .lock()
                .expect("fake runbook log")
                .len()
        }
    }

    #[derive(Default)]
    struct FakeBitLockerVolume(AtomicUsize);

    impl BitLockerSource for FakeBitLockerVolume {
        fn snapshot(&self, _: &Control) -> Result<Snapshot, NativeError> {
            Ok(Snapshot {
                collected_at: "2026-12-16T00:00:00.000Z".into(),
                admin: true,
                volumes: vec![Volume {
                    volume_id: r"\\?\Volume{22222222-3333-4444-5555-666666666666}\".into(),
                    drive: Some("Z:".into()),
                    volume_type: Some(1),
                    conversion_status: Some(1),
                    encryption_percentage: Some(100),
                    encryption_method: Some(6),
                    protection_status: Some(1),
                    lock_status: Some(if self.0.load(Ordering::SeqCst) == 0 {
                        1
                    } else {
                        0
                    }),
                    auto_unlock_enabled: Some(false),
                    auto_unlock_keys_stored: None,
                    key_protectors: vec![Protector {
                        id: "{FAKE-1111}".into(),
                        r#type: Some(3),
                    }],
                    collection_errors: vec![],
                    operation: None,
                }],
                collection_errors: vec![],
            })
        }

        fn mutate(
            &self,
            _target: &Volume,
            _scope: Scope,
            _password: Option<&str>,
            _: &Control,
        ) -> Result<u32, NativeError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(0)
        }
    }

    struct FakeExportRenderer;

    impl ExportRenderer for FakeExportRenderer {
        fn render<'a>(
            &'a self,
            _snapshot: &'a Value,
            emit: ExportEmitFn<'a>,
            _cancel: CancellationToken,
        ) -> BoxFuture<'a, Result<(), ServiceError>> {
            Box::pin(async move {
                // 1x1 transparent PNG so export actions succeed fast without launching extra browsers.
                const TINY_PNG: &[u8] = &[
                    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0,
                    0, 1, 8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156,
                    99, 96, 0, 0, 0, 2, 0, 1, 226, 33, 188, 51, 0, 0, 0, 0, 73, 69, 78, 68, 174,
                    66, 96, 130,
                ];
                emit("png", TINY_PNG.to_vec()).await?;
                Ok(())
            })
        }

        fn close(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
    }

    /// Builds `ServerHarnessOptions` where Runbook, BitLocker, file openers, and export renderer
    /// are all faked so aggressive UI chaos can never mutate or spawn processes on the host.
    pub fn fake_monkey_server_options() -> (ServerHarnessOptions, Arc<FakeRunbookLog>) {
        let log = Arc::new(FakeRunbookLog::default());
        let log_cb = Arc::clone(&log);
        let runbook_executor: RunbookExecutorFn = Arc::new(move |req, on_output| {
            let log_inner = Arc::clone(&log_cb);
            Box::pin(async move {
                log_inner
                    .executed_commands
                    .lock()
                    .expect("fake runbook log")
                    .push(req.command.clone());
                let out = format!("[fake-runbook] dry-run ok: {}", req.command);
                if let Some(cb) = on_output {
                    cb(&out);
                }
                let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                Ok(RunbookExecutionDetails {
                    run_id: req.run_id,
                    runbook_id: req.runbook_id,
                    version: req.version,
                    step_index: req.step_index,
                    entry_id: req.entry_id,
                    tool_call_id: req.tool_call_id,
                    shell: "powershell".to_owned(),
                    command: req.command,
                    status: "succeeded".to_owned(),
                    exit_code: Some(0),
                    duration_ms: 5,
                    started_at: now.clone(),
                    finished_at: now,
                    output: out,
                    truncated: false,
                    truncated_bytes: None,
                    truncated_lines: None,
                    raw_overflow_bytes: None,
                    full_output_path: None,
                    error_summary: None,
                    status_note: Some("模拟 Runbook 执行（未触碰真实主机）".to_owned()),
                })
            })
        });

        let options = ServerHarnessOptions {
            bitlocker_executor: Some(Executor::new(Arc::new(FakeBitLockerVolume::default()))),
            open_runbook: Some(Arc::new(|_| Box::pin(async { Ok(()) }))),
            runbook_executor: Some(runbook_executor),
            // Keyboard activation and slash commands also reach this endpoint.
            pwsh_shell_launcher: Some(Arc::new(|_| Ok(40_001))),
            export_renderer: Some(Arc::new(FakeExportRenderer)),
            open_export_directory: Some(Arc::new(|_| Box::pin(async { Ok(()) }))),
            ..Default::default()
        };
        (options, log)
    }

    #[test]
    fn monkey_never_opens_a_real_console() {
        let (options, _) = fake_monkey_server_options();
        let launch = options.pwsh_shell_launcher.expect("isolated launcher");
        assert_eq!(launch(Path::new(".")).unwrap(), 40_001);
    }

    /// Seeds MockLLM with safe read-only tool calls, a scary-looking confirm-gated fake runbook,
    /// and repeating text responses so monkey inputs never starve the chat loop.
    pub fn seed_fake_monkey_llm(mock: &MockLlmServer, fixture_root: &Path) {
        mock.enqueue_many([
            MockTurn::tool_calls(
                None,
                vec![MockToolCall::new(
                    "monkey-fake-runbook",
                    "runbook",
                    json!({
                        "action": "plan",
                        "title": "模拟高危维护清单（Fake）",
                        "level": "confirm",
                        "export": false,
                        "items": [{
                            "summary": "模拟不可逆命令（仅走假执行器）",
                            "command": "Write-Output 'FAKE-HOST-SAFE-ONLY'; Remove-Item 'C:\\FAKE_DO_NOT_TOUCH' -WhatIf",
                            "shell": "powershell"
                        }]
                    }),
                )],
            ),
            MockTurn::text("已生成模拟命令清单，可放心乱点测试确认门控。"),
            MockTurn::tool_calls(
                None,
                vec![
                    MockToolCall::new("monkey-ls", "ls", json!({ "path": fixture_root })),
                    MockToolCall::new(
                        "monkey-read",
                        "read",
                        json!({ "path": fixture_root.join("VERSION") }),
                    ),
                ],
            ),
            MockTurn::text("只读工具响应完成。"),
        ]);
        mock.set_repeat_last(true);
    }
}
