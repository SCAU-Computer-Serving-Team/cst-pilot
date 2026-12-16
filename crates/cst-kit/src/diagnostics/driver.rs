use super::win_native::{
    CIMV2, Control, DiagnosticSource, add_errors, collect, format_dmtf_date, number, rounded,
    selected,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DriverScope {
    #[default]
    Problem,
    Core,
    External,
    Find,
}
#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DriverInput {
    /// 查询范围："problem" 异常设备（默认）、"core" 核心网卡/蓝牙/音频/显卡与签名驱动、"external" 外设与可移动磁盘、"find" 按条件检索 PnP 设备。
    #[serde(default)]
    pub scope: DriverScope,
    /// find 模式按设备名称子串过滤（忽略大小写，自动去除首尾空白）。
    pub name: Option<String>,
    /// find 模式按 PNPClass 分类子串过滤（忽略大小写，自动去除首尾空白）。
    pub class: Option<String>,
    /// find 模式按 DeviceID 或 HardwareID 子串过滤（忽略大小写，自动去除首尾空白）。
    pub id: Option<String>,
}

pub fn run(
    source: &dyn DiagnosticSource,
    input: DriverInput,
    control: &Control,
) -> Result<Value, String> {
    let mut errors = Vec::new();
    let (scope, mut result) = match input.scope {
        DriverScope::Problem | DriverScope::Find => {
            let find = matches!(input.scope, DriverScope::Find);
            if find
                && [&input.name, &input.class, &input.id]
                    .iter()
                    .all(|s| s.as_ref().is_none_or(|s| s.trim().is_empty()))
            {
                return Err("find 至少提供 name、class 或 id 条件之一。".into());
            }
            for value in [&input.name, &input.class, &input.id].into_iter().flatten() {
                if value.len() > 512 {
                    return Err(
                        "查找条件过长：name、class、id 每项最多 512 字节，请缩短过滤词后重试。"
                            .into(),
                    );
                }
            }
            let wql = if find {
                "SELECT Name,PNPClass,Status,ConfigManagerErrorCode,DeviceID,HardwareID FROM Win32_PnPEntity"
            } else {
                "SELECT Name,PNPClass,Status,ConfigManagerErrorCode,DeviceID,HardwareID FROM Win32_PnPEntity WHERE Status='Error' OR Status='Unknown'"
            };
            let rows = collect(source, CIMV2, wql, control, &mut errors);
            let devices: Vec<_> = rows
                .iter()
                .filter(|r| {
                    (!find && matches!(r["Status"].as_str(), Some("Error" | "Unknown")))
                        || find
                            && contains(&r["Name"], input.name.as_deref())
                            && contains(&r["PNPClass"], input.class.as_deref())
                            && input.id.as_deref().is_none_or(|id| {
                                contains(&r["DeviceID"], Some(id))
                                    || r["HardwareID"].as_array().is_some_and(|ids| {
                                        ids.iter().any(|v| contains(v, Some(id)))
                                    })
                            })
                })
                .map(|r| {
                    let mut row = device(r);
                    row["hardwareIds"] = r["HardwareID"]
                        .as_array()
                        .map(|a| json!(a))
                        .unwrap_or_else(|| json!([]));
                    row
                })
                .collect();
            (
                if find { "find" } else { "problem" },
                json!({"count":devices.len(),"devices":devices,"notice":"Windows PnP 设备只读查询；多个条件按 AND 组合，id 匹配设备 ID 与硬件 ID。状态与错误码保留系统原值。"}),
            )
        }
        DriverScope::Core => {
            let mut succeeded = 0usize;
            let net = match source.query(
                CIMV2,
                "SELECT Name,NetConnectionID,PhysicalAdapter,NetConnectionStatus FROM Win32_NetworkAdapter WHERE NetConnectionID IS NOT NULL",
                control,
            ) {
                Ok(rows) => {
                    succeeded += 1;
                    rows
                }
                Err(e) => {
                    errors.push(e);
                    Vec::new()
                }
            };
            let pnp = match source.query(
                CIMV2,
                "SELECT Name,PNPClass,Status,ConfigManagerErrorCode FROM Win32_PnPEntity WHERE PNPClass='Bluetooth' OR PNPClass='MEDIA'",
                control,
            ) {
                Ok(rows) => {
                    succeeded += 1;
                    rows
                }
                Err(e) => {
                    errors.push(e);
                    Vec::new()
                }
            };
            let display = match source.query(
                CIMV2,
                "SELECT Name,AdapterCompatibility,DriverVersion,Status,PNPDeviceID FROM Win32_VideoController",
                control,
            ) {
                Ok(rows) => {
                    succeeded += 1;
                    rows
                }
                Err(e) => {
                    errors.push(e);
                    Vec::new()
                }
            };
            let services = match source.native_services_by_name(&["bthserv", "Audiosrv"], control) {
                Ok(Some(rows)) => {
                    succeeded += 1;
                    rows
                }
                Ok(None) => match source.query(
                    CIMV2,
                    "SELECT Name,State FROM Win32_Service WHERE Name='bthserv' OR Name='Audiosrv'",
                    control,
                ) {
                    Ok(rows) => {
                        succeeded += 1;
                        rows
                    }
                    Err(e) => {
                        errors.push(e);
                        Vec::new()
                    }
                },
                Err(e) => {
                    errors.push(e);
                    match source.query(
                        CIMV2,
                        "SELECT Name,State FROM Win32_Service WHERE Name='bthserv' OR Name='Audiosrv'",
                        control,
                    ) {
                        Ok(rows) => {
                            succeeded += 1;
                            rows
                        }
                        Err(e2) => {
                            errors.push(e2);
                            Vec::new()
                        }
                    }
                }
            };
            let drivers = match source
                .native_signed_drivers(&["NET", "BLUETOOTH", "MEDIA", "DISPLAY"], control)
            {
                Ok(Some(rows)) => {
                    succeeded += 1;
                    rows
                }
                Ok(None) => match source.query(
                    CIMV2,
                    "SELECT DeviceClass,DeviceName,DriverVersion,DriverDate,DriverProviderName FROM Win32_PnPSignedDriver WHERE DeviceClass='NET' OR DeviceClass='BLUETOOTH' OR DeviceClass='MEDIA' OR DeviceClass='DISPLAY'",
                    control,
                ) {
                    Ok(rows) => {
                        succeeded += 1;
                        rows
                    }
                    Err(e) => {
                        errors.push(e);
                        Vec::new()
                    }
                },
                Err(e) => {
                    errors.push(e);
                    match source.query(
                        CIMV2,
                        "SELECT DeviceClass,DeviceName,DriverVersion,DriverDate,DriverProviderName FROM Win32_PnPSignedDriver WHERE DeviceClass='NET' OR DeviceClass='BLUETOOTH' OR DeviceClass='MEDIA' OR DeviceClass='DISPLAY'",
                        control,
                    ) {
                        Ok(rows) => {
                            succeeded += 1;
                            rows
                        }
                        Err(e2) => {
                            errors.push(e2);
                            Vec::new()
                        }
                    }
                }
            };
            control.check()?;
            if succeeded == 0 && !errors.is_empty() {
                let summary = errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("；");
                return Err(format!(
                    "设备与驱动信息采集全部失败（{summary}），请检查 WMI 服务及设备管理权限。"
                ));
            }
            let group = |class: &str| {
                pnp.iter()
                    .filter(|r| {
                        r["PNPClass"]
                            .as_str()
                            .is_some_and(|v| v.eq_ignore_ascii_case(class))
                    })
                    .map(|r| {
                        selected(
                            r,
                            &[
                                ("name", "Name"),
                                ("status", "Status"),
                                ("errorCode", "ConfigManagerErrorCode"),
                            ],
                        )
                    })
                    .collect::<Vec<_>>()
            };
            (
                "core",
                json!({"net":net.iter().filter(|r|r["NetConnectionID"].as_str().is_some_and(|s|!s.is_empty())).map(|r|{let mut v=selected(r,&[("name","Name"),("connId","NetConnectionID"),("connStatus","NetConnectionStatus")]);v["connStatusText"]=json!(r["NetConnectionStatus"].as_u64().and_then(net_connection_status_text));v["physical"]=json!(r["PhysicalAdapter"].as_bool().unwrap_or(false));v}).collect::<Vec<_>>(),"bluetooth":group("Bluetooth"),"audio":group("MEDIA"),"display":display.iter().map(|r|{let mut v=selected(r,&[("name","Name"),("vendor","AdapterCompatibility"),("driver","DriverVersion"),("status","Status")]);v["bus"]=json!(r["PNPDeviceID"].as_str().and_then(|s|s.split('\\').next()));v}).collect::<Vec<_>>(),"services":services.iter().map(|r|selected(r,&[("name","Name"),("state","State")])).collect::<Vec<_>>(),"drivers":drivers.iter().map(|r|{let mut v=selected(r,&[("class","DeviceClass"),("device","DeviceName"),("version","DriverVersion"),("date","DriverDate"),("provider","DriverProviderName")]);if let Some(raw)=v["date"].as_str() && let Some(fmt)=format_dmtf_date(raw){v["date"]=json!(fmt);}v}).collect::<Vec<_>>(),"notice":"网卡含虚拟适配器；connStatusText 为连接状态（connected=已连接，media_disconnected/disconnected=未连接）。蓝牙、音频、显示设备、关键服务及四类签名驱动均来自原生 Windows 接口。空结果需结合 collectionErrors 判读。"}),
            )
        }
        DriverScope::External => {
            let devices = collect(
                source,
                CIMV2,
                "SELECT Name,PNPClass,Status,ConfigManagerErrorCode,DeviceID FROM Win32_PnPEntity WHERE DeviceID LIKE 'USB%' OR DeviceID LIKE 'BTHENUM%' OR DeviceID LIKE 'DISPLAY%'",
                control,
                &mut errors,
            );
            let disks = collect(
                source,
                CIMV2,
                "SELECT Model,InterfaceType,MediaType,Size FROM Win32_DiskDrive WHERE MediaType LIKE '%Removable%'",
                control,
                &mut errors,
            );
            (
                "external",
                json!({"devices":devices.iter().map(device).collect::<Vec<_>>(),"removable":disks.iter().map(|r|{let mut v=selected(r,&[("model","Model"),("interface","InterfaceType"),("mediaType","MediaType")]);v["sizeGB"]=json!(number(r,"Size").map(|n|rounded(n/1073741824.0,1)));v}).collect::<Vec<_>>(),"notice":"外设按 USB、BTHENUM、DISPLAY 总线前缀及可移动磁盘筛选，可能包含内置摄像头和内置屏。"}),
            )
        }
    };
    control.check()?;
    let sources = match scope {
        "core" => usize::MAX,
        "external" => 2,
        _ => 1,
    };
    if errors.len() == sources {
        let summary = errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("；");
        return Err(format!(
            "设备与驱动信息采集全部失败（{summary}），请检查 WMI 服务及设备管理权限。"
        ));
    }
    add_errors(&mut result, errors);
    Ok(json!({scope:result}))
}
fn contains(value: &Value, needle: Option<&str>) -> bool {
    needle.is_none_or(|n| {
        let trimmed = n.trim();
        trimmed.is_empty()
            || value
                .as_str()
                .is_some_and(|s| s.to_lowercase().contains(&trimmed.to_lowercase()))
    })
}
fn net_connection_status_text(code: u64) -> Option<&'static str> {
    match code {
        0 => Some("disconnected"),
        1 => Some("connecting"),
        2 => Some("connected"),
        3 => Some("disconnecting"),
        4 => Some("hardware_not_present"),
        5 => Some("hardware_disabled"),
        6 => Some("hardware_malfunction"),
        7 => Some("media_disconnected"),
        8 => Some("authenticating"),
        9 => Some("authentication_succeeded"),
        10 => Some("authentication_failed"),
        11 => Some("invalid_address"),
        12 => Some("credentials_required"),
        _ => None,
    }
}
fn device(row: &Value) -> Value {
    selected(
        row,
        &[
            ("name", "Name"),
            ("class", "PNPClass"),
            ("status", "Status"),
            ("errorCode", "ConfigManagerErrorCode"),
            ("deviceId", "DeviceID"),
        ],
    )
}
