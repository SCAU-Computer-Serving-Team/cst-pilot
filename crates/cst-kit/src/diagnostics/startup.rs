use super::win_native::{CIMV2, Control, DiagnosticSource, add_errors, collect, selected};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StartupInput {}

pub fn approval_disabled(is_run_once: bool, bytes: Option<&[u8]>) -> Option<bool> {
    if is_run_once {
        None
    } else {
        bytes.and_then(|b| b.first()).map(|b| b % 2 == 1)
    }
}
pub fn run(
    source: &dyn DiagnosticSource,
    _: StartupInput,
    control: &Control,
) -> Result<Value, String> {
    let snapshot = source.startup(control).map_err(|e| e.to_string())?;
    let mut errors = snapshot.errors;
    let mut services = match source.native_auto_services(control) {
        Ok(Some(rows)) => rows,
        Ok(None) => collect(
            source,
            CIMV2,
            "SELECT Name,DisplayName,State,PathName FROM Win32_Service WHERE StartMode='Auto'",
            control,
            &mut errors,
        ),
        Err(e) => {
            errors.push(e);
            collect(
                source,
                CIMV2,
                "SELECT Name,DisplayName,State,PathName FROM Win32_Service WHERE StartMode='Auto'",
                control,
                &mut errors,
            )
        }
    };
    services.sort_by(|a, b| {
        (b["State"] == "Running")
            .cmp(&(a["State"] == "Running"))
            .then_with(|| a["Name"].as_str().cmp(&b["Name"].as_str()))
    });
    let (scheduled_tasks, builtin_skipped) = match source.native_scheduled_tasks(control) {
        Ok(Some(mut st)) => {
            errors.append(&mut st.errors);
            (st.tasks, Some(st.builtin_skipped))
        }
        Ok(None) => (Vec::new(), None),
        Err(e) => {
            errors.push(e);
            (Vec::new(), None)
        }
    };
    let mut result = json!({
        "regItems": snapshot.reg_items,
        "startupFolders": snapshot.folders,
        "services": services.iter().map(|r| {
            let mut row = selected(r, &[("name", "Name"), ("display", "DisplayName"), ("state", "State")]);
            row["path"] = json!(r["PathName"].as_str().map(|s| if s.chars().count() > 140 {
                format!("{}…", s.chars().take(140).collect::<String>())
            } else {
                s.into()
            }));
            row
        }).collect::<Vec<_>>(),
        "scheduledTasks": scheduled_tasks,
        "notice": "只读盘点当前运行系统的注册表 Run/RunOnce、启动文件夹、自动启动服务与非 Windows 内置计划任务。disabled 为 true/false/null 三态；RunOnce 不套用 Run 禁用记录；\\Microsoft\\Windows 内置系统任务默认略过（见 windowsBuiltinTasksSkipped），WMI 事件订阅未采集。"
    });
    if let Some(skipped) = builtin_skipped {
        result["windowsBuiltinTasksSkipped"] = json!(skipped);
    }
    control.check()?;
    add_errors(&mut result, errors);
    Ok(json!({"startup":result}))
}
