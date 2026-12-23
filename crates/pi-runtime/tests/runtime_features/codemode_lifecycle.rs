use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use pi_runtime::{
    CodemodeDeclaredTool, CodemodeErrorKind, CodemodeOutcome, CodemodeRunOptions, CodemodeSandbox,
    CodemodeSandboxOptions,
};
use serde_json::json;

fn options() -> CodemodeRunOptions {
    CodemodeRunOptions {
        started_at: 1_700_000_000_000.0,
        seed: 42,
        tools: Vec::new(),
        globals: Vec::new(),
        timeout_ms: Some(2_000),
        cancel_token: None,
        store: BTreeMap::new(),
        on_started: None,
        on_call: Arc::new(|_| {}),
        on_idle: None,
    }
}

#[tokio::test]
async fn deterministic_dates_use_utc_for_construction_parsing_formatting_and_subclasses() {
    let sandbox = CodemodeSandbox::new(CodemodeSandboxOptions::default()).unwrap();
    let run = sandbox
        .start(
            r#"
        class CustomDate extends Date {}
        const date = new Date(2024, 0, 2, 3, 4, 5);
        const old = new Date(2000, 0, 2); old.setYear(124);
        return {
            now: Date.now(), current: +new Date(), call: Date(),
            parts: date.toISOString(), parse: Date.parse('2024-01-02T03:04:05'),
            legacy: Date.parse('January 2, 2024 03:04:05'),
            offset: date.getTimezoneOffset(), year: date.getYear(),
            changedYear: old.getFullYear(), hours: date.getHours(),
            day: date.toDateString(), time: date.toTimeString(),
            locale: date.toLocaleString(),
            hiddenNow: typeof Object.getPrototypeOf(Date).now,
            subclass: new CustomDate() instanceof CustomDate,
            constructor: new Date().constructor === Date,
            invalidOffset: String(new Date(NaN).getTimezoneOffset())
        };
    "#,
            options(),
        )
        .unwrap();
    let result = run.wait().await;
    assert!(result.ok, "{:?}", result.error);
    let value = result.value.unwrap();
    assert_eq!(value["now"], json!(1_700_000_000_000u64));
    assert_eq!(value["current"], value["now"]);
    assert_eq!(value["parts"], "2024-01-02T03:04:05.000Z");
    assert_eq!(value["parse"], json!(1_704_164_645_000u64));
    assert_eq!(value["legacy"], value["parse"]);
    assert_eq!(value["offset"], 0);
    assert_eq!(value["hours"], 3);
    assert_eq!(value["year"], 124);
    assert_eq!(value["changedYear"], 124);
    assert_eq!(value["day"], "Tue Jan 02 2024");
    assert!(
        value["time"]
            .as_str()
            .unwrap()
            .contains("03:04:05 GMT+0000")
    );
    assert!(value["locale"].as_str().unwrap().contains("3:04:05"));
    assert!(value["call"].as_str().unwrap().contains("GMT+0000"));
    assert_eq!(value["hiddenNow"], "undefined");
    assert_eq!(value["subclass"], true);
    assert_eq!(value["constructor"], true);
    assert_eq!(value["invalidOffset"], "NaN");
}

#[test]
fn deterministic_timezone_is_independent_of_process_timezone() {
    let exe = std::env::current_exe().unwrap();
    for timezone in ["UTC", "Pacific/Honolulu", "Asia/Shanghai"] {
        let output = std::process::Command::new(&exe)
            .args([
                "--exact",
                "codemode_lifecycle::deterministic_dates_use_utc_for_construction_parsing_formatting_and_subclasses",
                "--nocapture",
            ])
            .env("TZ", timezone)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{timezone}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[tokio::test]
async fn closing_and_dropping_sandbox_cancel_started_runs_and_pending_callbacks() {
    for close_explicitly in [true, false] {
        let sandbox = CodemodeSandbox::new(CodemodeSandboxOptions::default()).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut opts = options();
        opts.timeout_ms = None;
        opts.tools = vec![CodemodeDeclaredTool {
            name: "pending".to_owned(),
            ..Default::default()
        }];
        opts.on_call = Arc::new(move |call| {
            let _ = tx.send(call);
        });
        let run = sandbox
            .start("return await tools.pending({});", opts)
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        if close_explicitly {
            sandbox.close().await;
        }
        drop(sandbox);
        let result = tokio::time::timeout(Duration::from_secs(2), run.wait())
            .await
            .unwrap();
        assert_eq!(result.error.unwrap().kind, CodemodeErrorKind::Aborted);
        assert!(run.is_finished());
    }
}

#[tokio::test]
async fn cancelled_wait_can_resume_and_only_one_delivery_claims_a_pending_call() {
    let sandbox = CodemodeSandbox::new(CodemodeSandboxOptions::default()).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut opts = options();
    opts.tools.push(CodemodeDeclaredTool {
        name: "pending".to_owned(),
        ..Default::default()
    });
    opts.on_call = Arc::new(move |call| {
        let _ = tx.send(call.id);
    });
    let run = sandbox
        .start("return await tools.pending({});", opts)
        .unwrap();
    let id = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(futures_util::poll!(std::pin::pin!(run.wait())).is_pending());

    // The host task runs on this test's current-thread runtime, so it cannot
    // finish the run until both delivery attempts have returned.
    let gate = std::sync::Barrier::new(2);
    let deliver = || {
        gate.wait();
        run.deliver(
            1,
            1_700_000_000_001.0,
            id,
            CodemodeOutcome::ok(Some(json!(42))),
        )
    };
    std::thread::scope(|scope| {
        let other = scope.spawn(deliver);
        assert_ne!(deliver().is_ok(), other.join().unwrap().is_ok());
    });
    let result = run.wait().await;
    assert_eq!(result.value, Some(json!(42)));
    assert_eq!(run.wait().await, result);
}

#[tokio::test]
async fn panicking_host_call_rejects_the_promise_instead_of_timing_out() {
    let sandbox = CodemodeSandbox::new(CodemodeSandboxOptions {
        tools: vec![pi_runtime::CodemodeTool::new("fail", |_, _| async {
            panic!("test host failure");
        })],
        timeout_ms: Some(2_000),
        ..Default::default()
    })
    .unwrap();
    let result = sandbox
        .execute(
            "try { await tools.fail({}); } catch (e) { return e.message; }",
            Default::default(),
        )
        .await;
    assert!(result.ok, "{:?}", result.error);
    assert!(
        result
            .value
            .unwrap()
            .as_str()
            .unwrap()
            .contains("Host tool panicked")
    );
}

#[tokio::test]
async fn dropping_run_releases_callbacks_and_interrupts_busy_vm() {
    let sandbox = CodemodeSandbox::new(CodemodeSandboxOptions::default()).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut opts = options();
    opts.timeout_ms = None;
    opts.on_started = Some(Arc::new(move |_| {
        let _ = tx.send(());
    }));
    let run = sandbox.start("while (true) {}", opts).unwrap();
    rx.recv().await.unwrap();
    drop(run);
    assert!(
        tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .is_none()
    );
    sandbox.close().await;
}

mod sandbox_contract {
    use pi_agent::{AgentTool, AgentToolResult};
    use pi_ai::JsonValue;
    use pi_runtime::{
        CodemodeDeclarationItem, CodemodeDeclaredTool, CodemodeDescriptionOptions,
        CodemodeErrorKind, CodemodeExecuteOptions, CodemodeOutcome, CodemodeOutputItem,
        CodemodeRunOptions, CodemodeSandbox, CodemodeSandboxOptions, CodemodeTool,
        RenderDeclarationsOptions, SchemaToTypeOptions, create_codemode_description,
        parse_codemode_source, render_declarations, render_tool_sample, render_tool_signature,
        schema_to_type,
    };
    use pi_session::ToolNamespace;
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    fn stub_agent_tool(name: &str, description: &str, properties: JsonValue) -> AgentTool {
        AgentTool::new(
            name.to_owned(),
            name.to_owned(),
            description.to_owned(),
            json!({ "type": "object", "properties": properties }),
            Arc::new(|_, _, _, _| {
                Box::pin(async move {
                    Ok(AgentToolResult {
                        content: Vec::new(),
                        details: JsonValue::Null,
                        structured_content: None,
                        usage: None,
                        is_error: false,
                        terminate: None,
                    })
                })
            }),
        )
    }

    #[test]
    fn codemode_source_and_declarations_match_upstream_contracts() {
        let parsed =
            parse_codemode_source("// @options: {\"timeout_ms\": 10}\nconst a = 1;\ntext(a)")
                .unwrap();
        assert_eq!(parsed.code, "\nconst a = 1;\ntext(a)");
        assert_eq!(parsed.options.timeout_ms, Some(10));

        let misplaced = parse_codemode_source(
            "// comment\n// @options: {\"timeout_ms\": 1000}\nwhile (true) {}",
        )
        .unwrap_err();
        assert_eq!(
            misplaced.to_string(),
            "The // @options: line must be the first line of the input; found one on line 2"
        );

        assert_eq!(
            schema_to_type(
                &json!({
                    "type": "object",
                    "properties": {
                        "city": { "type": "string" },
                        "max-lines": { "type": "number" }
                    },
                    "required": ["city"],
                    "additionalProperties": false
                }),
                SchemaToTypeOptions::default()
            ),
            "{ city: string; \"max-lines\"?: number; }"
        );

        let constrained = schema_to_type(
            &json!({
                "type": "object",
                "properties": {
                    "timeoutMs": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 30000,
                        "default": 0,
                        "description": "Wait in milliseconds."
                    },
                    "id": { "type": "string", "pattern": "^[a-z]+$", "maxLength": 8 },
                    "tags": { "type": "array", "items": { "type": "string" }, "maxItems": 5, "uniqueItems": true, "deprecated": true },
                    "name": { "type": "string" }
                },
                "required": ["id"]
            }),
            SchemaToTypeOptions::default(),
        );
        assert_eq!(
            constrained,
            [
                "{",
                "  // @maxLength 8 @pattern ^[a-z]+$",
                "  id: string;",
                "  name?: string;",
                "  // @maxItems 5 @uniqueItems @deprecated",
                "  tags?: Array<string>;",
                "  // Wait in milliseconds.",
                "  // @integer @minimum 0 @maximum 30000 @default 0",
                "  timeoutMs?: number;",
                "}"
            ]
            .join("\n")
        );

        // Budget fallback: strips tags first, then returns unknown
        let small_schema = json!({
            "type": "object",
            "properties": { "n": { "type": "integer", "minimum": 1 } }
        });
        assert_eq!(
            schema_to_type(
                &small_schema,
                SchemaToTypeOptions {
                    max_chars: Some(20)
                }
            ),
            "{ n?: number; }"
        );
        assert_eq!(
            schema_to_type(
                &small_schema,
                SchemaToTypeOptions {
                    max_chars: Some(10)
                }
            ),
            "unknown"
        );

        // Recursive $ref resolution stops cleanly
        let ref_schema = json!({
            "type": "object",
            "properties": {
                "item": { "$ref": "#/$defs/Item" }
            },
            "required": ["item"],
            "$defs": {
                "Item": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "parent": { "$ref": "#/$defs/Item" }
                    },
                    "required": ["id"]
                }
            }
        });
        assert_eq!(
            schema_to_type(&ref_schema, SchemaToTypeOptions::default()),
            "{ item: { id: string; parent?: unknown; }; }"
        );

        let decl = render_declarations(&RenderDeclarationsOptions {
            tools: vec![CodemodeDeclarationItem {
                name: "read-file".to_owned(),
                description: Some("Read a file".to_owned()),
                input_schema: Some(json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                })),
                output_schema: Some(json!({ "type": "string" })),
                signature: None,
            }],
            globals: Vec::new(),
        });
        assert!(decl.contains("read_file(args: { path: string; }): Promise<string>;"));
        let sample = render_tool_sample(
            &CodemodeDeclarationItem {
                name: "echo".to_owned(),
                description: Some("Echo input".to_owned()),
                input_schema: Some(json!({ "type": "string" })),
                output_schema: None,
                signature: None,
            },
            None,
        );
        assert!(sample.contains(&render_tool_signature(
            &CodemodeDeclarationItem {
                name: "echo".to_owned(),
                description: None,
                input_schema: Some(json!({ "type": "string" })),
                output_schema: None,
                signature: None,
            },
            None
        )));

        // Codemode description round-robin budget & deferred filtering
        let plain = stub_agent_tool("read_notes", "Read notes.", json!({}));
        let gh_a = stub_agent_tool("mcp__github__a", "GitHub a.", json!({}));
        let gh_b = stub_agent_tool("mcp__github__b", "GitHub b.", json!({}));
        let docs_s = stub_agent_tool("mcp__docs__search", "Search docs.", json!({}));
        let docs_l = stub_agent_tool("mcp__docs__long", &"Long ".repeat(200), json!({}));
        let all = vec![plain.clone(), gh_a, gh_b, docs_s.clone(), docs_l.clone()];
        let mut namespaces = BTreeMap::new();
        for n in ["mcp__github__a", "mcp__github__b"] {
            namespaces.insert(
                n.to_owned(),
                ToolNamespace {
                    name: "mcp__github".to_owned(),
                    aliases: Vec::new(),
                    description: Some("GitHub server".to_owned()),
                    instructions: Some("Long usage guide.".to_owned()),
                },
            );
        }
        for n in ["mcp__docs__search", "mcp__docs__long"] {
            namespaces.insert(
                n.to_owned(),
                ToolNamespace {
                    name: "mcp__docs".to_owned(),
                    aliases: Vec::new(),
                    description: None,
                    instructions: None,
                },
            );
        }

        let budgeted = create_codemode_description(
            &all,
            &CodemodeDescriptionOptions {
                namespaces: namespaces.clone(),
                deferred: BTreeSet::new(),
                inline_budget: Some(170),
                docs_path: None,
            },
        );
        assert!(budgeted.contains("### `read_notes`"));
        assert!(budgeted.contains("## mcp__docs (some tools not listed)"));
        assert!(budgeted.contains("### `mcp__docs__search`"));
        assert!(!budgeted.contains("### `mcp__docs__long`"));
        assert!(!budgeted.contains("Long usage guide."));

        let mut deferred = BTreeSet::new();
        deferred.insert("mcp__github__a".to_owned());
        deferred.insert("mcp__github__b".to_owned());
        let without_gh = create_codemode_description(
            &all,
            &CodemodeDescriptionOptions {
                namespaces,
                deferred,
                inline_budget: None,
                docs_path: None,
            },
        );
        assert!(!without_gh.contains("mcp__github"));
    }

    #[tokio::test]
    async fn codemode_quickjs_sandbox_executes_tools_enforces_limits_and_runs_deterministically() {
        let echo = CodemodeTool::new("echo", |args, _cancel| async move { Ok(args) });
        let sandbox = CodemodeSandbox::new(CodemodeSandboxOptions {
            tools: vec![echo],
            globals: Vec::new(),
            timeout_ms: Some(10_000),
            memory_limit_bytes: None,
            max_stack_size: None,
            interrupt_budget: Some(25_000),
            max_calls_per_target: None,
        })
        .unwrap();

        // 1. Return value, top-level await, parallel tool calls, output & store
        let png = "iVBORw0KGgo=";
        let res = sandbox
        .execute(
            &format!(
                r#"
                console.log("hello", 1, {{ a: 1 }});
                text({{ json: true }});
                image("data:image/png;base64,{png}");
                store("counter", (load("counter") ?? 0) + 5);
                const [r1, r2] = await Promise.all([tools.echo({{ x: 10 }}), tools.echo({{ y: 20 }})]);
                return {{ sum: r1.x + r2.y, saved: load("counter") }};
                "#
            ),
            CodemodeExecuteOptions {
                store: BTreeMap::from([("counter".to_owned(), json!(10))]),
                ..CodemodeExecuteOptions::default()
            },
        )
        .await;
        assert!(res.ok, "unexpected error: {:?}", res.error);
        assert_eq!(res.value, Some(json!({ "sum": 30, "saved": 15 })));
        assert_eq!(res.calls.len(), 2);
        assert_eq!(
            res.output,
            vec![
                CodemodeOutputItem::Text {
                    text: "hello 1 {\"a\":1}".to_owned(),
                    console: true,
                },
                CodemodeOutputItem::Text {
                    text: "{\"json\":true}".to_owned(),
                    console: false,
                },
                CodemodeOutputItem::Image {
                    data: png.to_owned(),
                    mime_type: "image/png".to_owned(),
                },
            ]
        );
        assert_eq!(
            res.store_writes.unwrap().set.get("counter"),
            Some(&json!(15))
        );

        // 2. exit() ends early with success and keeps store writes
        let exit_res = sandbox
            .execute(
                r#"
            text("before");
            store("k", 99);
            exit();
            text("after");
            "#,
                CodemodeExecuteOptions::default(),
            )
            .await;
        assert!(exit_res.ok);
        assert_eq!(exit_res.output.len(), 1);
        assert_eq!(
            exit_res.store_writes.unwrap().set.get("k"),
            Some(&json!(99))
        );

        // 3. Unknown tool suggests close matches
        let typo_res = sandbox
            .execute("await tools.ech(1)", CodemodeExecuteOptions::default())
            .await;
        assert!(!typo_res.ok);
        assert!(
            typo_res
                .error
                .unwrap()
                .message
                .contains("Did you mean tools.echo?")
        );

        // 4. Stalled promise detection
        let stalled_res = sandbox
            .execute(
                "await new Promise(() => {})",
                CodemodeExecuteOptions::default(),
            )
            .await;
        assert!(!stalled_res.ok);
        assert!(
            stalled_res
                .error
                .unwrap()
                .message
                .contains("waiting on a promise that can never settle")
        );

        // 5. Synchronous & microtask infinite loop interrupt via interrupt_budget
        let loop_res = sandbox
            .execute("while (true) {}", CodemodeExecuteOptions::default())
            .await;
        assert!(!loop_res.ok);
        assert_eq!(loop_res.error.unwrap().kind, CodemodeErrorKind::Sandbox);

        let microtask_loop_res = sandbox
            .execute(
                "while (true) await null;",
                CodemodeExecuteOptions::default(),
            )
            .await;
        assert!(!microtask_loop_res.ok);
        assert_eq!(
            microtask_loop_res.error.unwrap().kind,
            CodemodeErrorKind::Sandbox
        );

        // 6. Deterministic execution mode (`start` + out-of-order `deliver`)
        let started_at = 1_768_471_200_000.0; // 2026-01-15T10:00:00.000Z
        let det_code = r#"
        const first = await tools.echo([Date.now(), performance.now(), Math.random(), new Date().toISOString(), typeof WeakRef]);
        const [a, b] = await Promise.all([tools.echo("one"), tools.echo("two")]);
        return { first, pair: [a, b], endNow: Date.now(), endPerf: performance.now(), rand2: Math.random() };
    "#;

        let run_deterministic = |delay_second: bool| {
            let sb = sandbox.clone();
            async move {
                let run_holder: Arc<Mutex<Option<Arc<pi_runtime::CodemodeRun>>>> =
                    Arc::new(Mutex::new(None));
                let holder_cb = run_holder.clone();
                let seq = Arc::new(AtomicUsize::new(0));
                let run = Arc::new(
                    sb.start(
                        det_code,
                        CodemodeRunOptions {
                            started_at,
                            seed: 42,
                            tools: vec![CodemodeDeclaredTool {
                                name: "echo".to_owned(),
                                js_name: None,
                                description: None,
                            }],
                            globals: Vec::new(),
                            timeout_ms: Some(10_000),
                            cancel_token: None,
                            store: BTreeMap::new(),
                            on_started: None,
                            on_call: Arc::new(move |call| {
                                let s = seq.fetch_add(1, Ordering::SeqCst) as u64 + 1;
                                let holder = holder_cb.clone();
                                tokio::spawn(async move {
                                    if delay_second && s == 2 {
                                        tokio::time::sleep(std::time::Duration::from_millis(25))
                                            .await;
                                    }
                                    let r = holder.lock().unwrap().clone().unwrap();
                                    let _ = r.deliver(
                                        s,
                                        started_at + (s as f64) * 1000.0,
                                        call.id,
                                        CodemodeOutcome::ok(call.args),
                                    );
                                });
                            }),
                            on_idle: None,
                        },
                    )
                    .unwrap(),
                );
                *run_holder.lock().unwrap() = Some(run.clone());
                run.wait().await
            }
        };

        let det_a = run_deterministic(false).await;
        let det_b = run_deterministic(true).await;
        assert!(det_a.ok, "det_a failed: {:?}", det_a.error);
        assert!(det_b.ok, "det_b failed: {:?}", det_b.error);
        assert_eq!(det_a.value, det_b.value);
        let val = det_a.value.unwrap();
        assert_eq!(val["first"][0].as_f64(), Some(started_at));
        assert_eq!(val["first"][1], json!(0));
        assert_eq!(val["first"][3], json!("2026-01-15T10:00:00.000Z"));
        assert_eq!(val["first"][4], json!("undefined"));
        assert_eq!(val["endNow"].as_f64(), Some(started_at + 3000.0));
        assert_eq!(val["endPerf"], json!(3000));
    }

    #[tokio::test]
    async fn s2_1_codemode_case_insensitive_lookup_local_shadowing_nan_and_bad_ref() {
        let sandbox = CodemodeSandbox::new(CodemodeSandboxOptions {
            tools: vec![CodemodeTool::new(
                "read_file",
                |args, _| async move { Ok(args) },
            )],
            ..Default::default()
        })
        .unwrap();

        // Case- and punctuation-insensitive lookup (`tools.ReadFile` -> `read_file`)
        let res = sandbox
            .execute(
                r#"return await tools.ReadFile({ path: "a.txt" });"#,
                CodemodeExecuteOptions::default(),
            )
            .await;
        assert!(res.ok, "{:?}", res.error);
        assert_eq!(res.value, Some(json!({ "path": "a.txt" })));

        // Local `const tools` and `const console` declarations must not throw SyntaxError (#11878)
        let shadow = sandbox
            .execute(
                r#"
                const tools = ["a", "b"];
                const console = { tag: "local" };
                return { tools, tag: console.tag };
                "#,
                CodemodeExecuteOptions::default(),
            )
            .await;
        assert!(shadow.ok, "{:?}", shadow.error);
        assert_eq!(
            shadow.value,
            Some(json!({ "tools": ["a", "b"], "tag": "local" }))
        );

        // NaN / Infinity formatting in console.* and thrown values (#11901)
        let nan_res = sandbox
            .execute(
                r#"
                console.log("vals", NaN, Infinity, -Infinity);
                return "ok";
                "#,
                CodemodeExecuteOptions::default(),
            )
            .await;
        assert!(nan_res.ok, "{:?}", nan_res.error);
        let console_texts: Vec<&str> = nan_res
            .output
            .iter()
            .filter_map(|item| match item {
                CodemodeOutputItem::Text {
                    text,
                    console: true,
                } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(console_texts, vec!["vals NaN Infinity -Infinity"]);

        let throw_nan = sandbox
            .execute("throw NaN;", CodemodeExecuteOptions::default())
            .await;
        assert!(!throw_nan.ok);
        assert_eq!(
            throw_nan.error.as_ref().map(|e| e.message.as_str()),
            Some("NaN")
        );

        // Malformed local $ref percent escape falls back to `unknown` (#11803)
        let bad_ref_schema = json!({
            "$defs": { "%ZZ": { "type": "string" } },
            "$ref": "#/$defs/%ZZ"
        });
        assert_eq!(
            pi_runtime::codemode::schema_to_type(
                &bad_ref_schema,
                pi_runtime::codemode::SchemaToTypeOptions::default()
            ),
            "unknown"
        );
    }
}
