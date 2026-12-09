pub mod disk;
pub mod driver;
pub mod eventlog;
pub mod hardware;
pub mod ls;
pub mod native_job;
pub mod result;
pub mod scan;
pub mod startup;
pub mod storage_tools;
pub mod sys;
pub mod sys_load;
pub mod volume;
pub mod volume_index;
pub mod walk;
pub mod win_native;

use pi_session::ToolDefinition;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use win_native::{Control, DiagnosticSource, WindowsSource};

pub fn definitions(root: &std::path::Path) -> Vec<ToolDefinition> {
    let source: Arc<dyn DiagnosticSource> = Arc::new(WindowsSource);
    let mut tools = common_definitions(source.clone());
    tools.push(sys::definition(source.clone()));
    tools.extend(storage_tools::definitions(root, source));
    tools
}
pub fn definitions_with(source: Arc<dyn DiagnosticSource>) -> Vec<ToolDefinition> {
    let mut tools = vec![
        definition(
            "sys",
            "整机负载与进程 CPU / 内存排行",
            source.clone(),
            sys::run,
            sys::output_schema(),
        ),
        definition(
            "disk",
            "卷空间、物理盘与可靠性计数器",
            source.clone(),
            disk::run,
            storage_tools::disk_output_schema(),
        ),
    ];
    tools.extend(common_definitions(source));
    tools
}
fn common_definitions(source: Arc<dyn DiagnosticSource>) -> Vec<ToolDefinition> {
    vec![
        definition(
            "driver",
            "设备状态与驱动信息",
            source.clone(),
            driver::run,
            driver_output_schema(),
        ),
        definition(
            "startup",
            "注册表、启动文件夹、自启服务与计划任务",
            source.clone(),
            startup::run,
            startup_output_schema(),
        ),
        definition(
            "eventlog",
            "Windows 事件日志场景查询与详情",
            source,
            eventlog::run,
            eventlog_output_schema(),
        ),
    ]
}
fn definition<P: DeserializeOwned + JsonSchema + Send + 'static>(
    name: &str,
    description: &str,
    source: Arc<dyn DiagnosticSource>,
    run: fn(&dyn DiagnosticSource, P, &Control) -> Result<Value, String>,
    output_schema: Value,
) -> ToolDefinition {
    let mut definition =
        ToolDefinition::from_typed(name, name, description, move |_, input: P, cancel, _, _| {
            let source = source.clone();
            async move {
                let value = execute(
                    source,
                    input,
                    cancel.unwrap_or_default(),
                    Duration::from_secs(30),
                    run,
                )
                .await?;
                result::diagnostic_result(value)
            }
        });
    definition.prompt_snippet = Some(format!(
        "只读查询{description}。结果为 JSON，单位与缺失说明见 notice。"
    ));
    definition.output_schema = Some(output_schema);
    definition
}

fn driver_output_schema() -> Value {
    let dev_item = serde_json::json!({
        "type": "object",
        "properties": {
            "name": { "type": "string" },
            "class": { "type": "string" },
            "status": { "type": "string" },
            "errorCode": { "type": "integer" },
            "deviceId": { "type": "string" },
            "hardwareIds": { "type": "array", "items": { "type": "string" } }
        }
    });
    let dev_list = serde_json::json!({
        "type": "object",
        "properties": {
            "count": { "type": "integer" },
            "devices": { "type": "array", "items": dev_item },
            "notice": { "type": "string" }
        }
    });
    serde_json::json!({
        "type": "object",
        "properties": {
            "problem": dev_list,
            "find": dev_list,
            "core": {
                "type": "object",
                "properties": {
                    "net": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "connId": { "type": "string" },
                                "connStatus": { "type": "integer" },
                                "connStatusText": { "type": "string" },
                                "physical": { "type": "boolean" }
                            }
                        }
                    },
                    "bluetooth": { "type": "array", "items": { "type": "object" } },
                    "audio": { "type": "array", "items": { "type": "object" } },
                    "display": { "type": "array", "items": { "type": "object" } },
                    "services": { "type": "array", "items": { "type": "object" } },
                    "drivers": { "type": "array", "items": { "type": "object" } },
                    "notice": { "type": "string" }
                }
            },
            "external": {
                "type": "object",
                "properties": {
                    "devices": { "type": "array", "items": { "type": "object" } },
                    "removable": { "type": "array", "items": { "type": "object" } },
                    "notice": { "type": "string" }
                }
            }
        }
    })
}

fn startup_output_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "required": ["startup"],
        "properties": {
            "startup": {
                "type": "object",
                "required": ["regItems", "startupFolders", "services", "notice"],
                "properties": {
                    "regItems": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "source": { "type": "string" },
                                "name": { "type": "string" },
                                "command": { "type": "string" },
                                "disabled": { "type": ["boolean", "null"] }
                            }
                        }
                    },
                    "startupFolders": {
                        "type": "array",
                        "items": { "type": "object" }
                    },
                    "services": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "display": { "type": "string" },
                                "state": { "type": "string" },
                                "path": { "type": "string" }
                            }
                        }
                    },
                    "scheduledTasks": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "path": { "type": "string" },
                                "enabled": { "type": ["boolean", "null"] },
                                "state": { "type": "string" },
                                "lastRun": { "type": ["string", "null"] },
                                "nextRun": { "type": ["string", "null"] },
                                "action": { "type": ["string", "null"] }
                            }
                        }
                    },
                    "windowsBuiltinTasksSkipped": { "type": "integer" },
                    "notice": { "type": "string" }
                }
            }
        }
    })
}

fn eventlog_output_schema() -> Value {
    let query_bucket = serde_json::json!({
        "type": "object",
        "properties": {
            "logs": { "type": "array", "items": { "type": "string" } },
            "hours": { "type": "integer" },
            "total": { "type": "integer" },
            "truncated": { "type": "boolean" },
            "noMatch": { "type": "boolean" },
            "coverageTruncated": { "type": "boolean" },
            "channelCoverage": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "log": { "type": "string" },
                        "oldestTime": { "type": "string" },
                        "retentionHours": { "type": "number" },
                        "coversWindow": { "type": "boolean" }
                    }
                }
            },
            "events": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "logName": { "type": "string" },
                        "recordId": { "type": "integer" },
                        "time": { "type": "string" },
                        "level": { "type": "integer" },
                        "levelName": { "type": "string" },
                        "provider": { "type": "string" },
                        "id": { "type": "integer" },
                        "msg": { "type": ["string", "null"] }
                    }
                }
            },
            "counts": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "key": { "type": "string" },
                        "provider": { "type": "string" },
                        "id": { "type": "integer" },
                        "n": { "type": "integer" },
                        "last": { "type": "string" }
                    }
                }
            },
            "firstTime": { "type": ["string", "null"] },
            "lastTime": { "type": ["string", "null"] },
            "notice": { "type": "string" }
        }
    });
    serde_json::json!({
        "type": "object",
        "properties": {
            "recent": query_bucket,
            "boot": query_bucket,
            "crash": query_bucket,
            "service": query_bucket,
            "disk": query_bucket,
            "security": query_bucket,
            "query": query_bucket,
            "detail": {
                "type": "object",
                "properties": {
                    "found": { "type": "boolean" },
                    "logName": { "type": "string" },
                    "recordId": { "type": "integer" },
                    "time": { "type": "string" },
                    "level": { "type": "integer" },
                    "levelName": { "type": "string" },
                    "provider": { "type": "string" },
                    "id": { "type": "integer" },
                    "msg": { "type": ["string", "null"] },
                    "machine": { "type": ["string", "null"] },
                    "notice": { "type": "string" }
                }
            }
        }
    })
}

/// Permits stay with the OS worker even when the caller times out. Repeated hung
/// native calls cannot exhaust Tokio's blocking pool or create unbounded workers.
pub async fn execute<P: Send + 'static, F>(
    source: Arc<dyn DiagnosticSource>,
    input: P,
    cancel: CancellationToken,
    timeout: Duration,
    run: F,
) -> Result<Value, String>
where
    F: FnOnce(&dyn DiagnosticSource, P, &Control) -> Result<Value, String> + Send + 'static,
{
    static WORKERS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let workers = WORKERS.get_or_init(|| Arc::new(Semaphore::new(4))).clone();
    let control = Control::new(cancel.child_token(), timeout);
    let _cancel_on_drop = control.cancel.clone().drop_guard();
    let operation = async {
        let permit = workers
            .acquire_owned()
            .await
            .map_err(|_| "诊断工作线程已关闭。")?;
        let worker = control.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            worker.check()?;
            let value = win_native::with_wmi_scope(|| run(source.as_ref(), input, &worker))?;
            worker.check()?;
            Ok(value)
        })
        .await
        .map_err(|_| "诊断工作线程异常退出。")?
    };
    tokio::select! {
        biased;
        _=cancel.cancelled()=>Err("诊断已取消。".into()),
        _=tokio::time::sleep(timeout)=>{control.cancel.cancel();Err("诊断超时。".into())},
        result=operation=>result,
    }
}
