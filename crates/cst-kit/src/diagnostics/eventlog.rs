use super::win_native::{
    Control, DiagnosticSource, EventMessage, EventQuery, EventRecord, add_errors, rounded,
};
use regex::RegexBuilder;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
const TICKS_PER_HOUR: u64 = 36_000_000_000;
const COVERAGE_GRACE_TICKS: u64 = 5 * 60 * 10_000_000;

fn now_filetime() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| EPOCH_DIFF_100NS + d.as_secs() * 10_000_000 + u64::from(d.subsec_nanos() / 100))
        .unwrap_or(EPOCH_DIFF_100NS)
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum EventScope {
    #[default]
    Recent,
    Boot,
    Crash,
    Service,
    Disk,
    Security,
    Query,
    Detail,
}
#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventInput {
    /// 查询主题："recent"（默认）、"boot"、"crash"、"service"、"disk"、"security"、"query" 自定义条件查询、"detail" 单条事件详情。
    #[serde(default)]
    pub scope: EventScope,
    /// 回溯时间窗口（小时，1–720）。
    #[schemars(range(min = 1, max = 720))]
    pub hours: Option<u32>,
    /// 返回事件条数上限（1–100）。
    #[schemars(range(min = 1, max = 100))]
    pub top: Option<usize>,
    /// 级别过滤（适用 recent/query，只接受 "warn" 或 "error"）。
    pub level: Option<String>,
    /// boot 主题子分类（"all"、"unexpected"、"bluescreen"）。
    pub kind: Option<String>,
    /// security 主题事件类型（"all"、"logonFail"、"lockout"）。
    pub r#type: Option<String>,
    /// 应用程序名过滤（适用 crash 主题）。
    pub app: Option<String>,
    /// 服务名过滤（适用 service 主题）。
    pub name: Option<String>,
    /// 事件正文关键字过滤。
    pub msg: Option<String>,
    /// 事件日志频道名（如 "System"、"Application"、"Security"），query 与 detail 模式使用。
    pub log_name: Option<String>,
    /// 事件 ID 列表过滤（query 模式最多 16 个）。
    pub ids: Option<Vec<u16>>,
    /// 事件提供方（ProviderName）过滤。
    pub provider: Option<String>,
    /// 单条事件记录号，detail 模式使用。
    pub record_id: Option<u64>,
    /// 单个事件 ID 过滤。
    pub id: Option<u16>,
}
// Reserve expressions for the time window and optional level filter in EvtQuery.
const MAX_QUERY_IDS: usize = 16;
const BOOT: &[u16] = &[12, 13, 6005, 6006, 6009, 41, 6008, 1001, 1074, 19, 7045];
const SERVICE: &[u16] = &[
    7000, 7001, 7002, 7003, 7009, 7011, 7013, 7022, 7023, 7024, 7025, 7026, 7031, 7032, 7034, 7038,
    7041, 7043,
];
const DISK: &[u16] = &[7, 11, 50, 51, 55, 98, 129, 140, 153, 157];
const WHEA: &str = "Provider[@Name='Microsoft-Windows-WHEA-Logger']";

pub fn run(
    source: &dyn DiagnosticSource,
    input: EventInput,
    control: &Control,
) -> Result<Value, String> {
    if let Some(hours) = input.hours
        && !(1..=720).contains(&hours)
    {
        return Err("hours 必须是 1–720 之间的整数。".into());
    }
    if let Some(top) = input.top
        && !(1..=100).contains(&top)
    {
        return Err("top 必须是 1–100 之间的整数。".into());
    }
    let hours = input.hours.unwrap_or(24);
    let top = input.top.unwrap_or(100);
    if let Some(log) = &input.log_name {
        validate_log(log)?;
    }
    if input
        .level
        .as_deref()
        .is_some_and(|v| !matches!(v, "warn" | "error"))
    {
        return Err("level 只接受 warn 或 error。".into());
    }
    if matches!(input.scope, EventScope::Detail) {
        return detail(source, &input, control);
    }
    let mut errors = Vec::new();
    let admin = match source.admin() {
        Ok(v) => Some(v),
        Err(e) => {
            errors.push(e);
            None
        }
    };
    let (scope,logs,extra,filter)=match input.scope {
        EventScope::Recent=>("recent",vec!["System".into(),"Application".into()],level(input.level.as_deref().unwrap_or("warn")),None),
        EventScope::Boot=>{
            let clause=match input.kind.as_deref().unwrap_or("all"){
                "all"=>format!("({} or {WHEA})",ids(BOOT)),"unexpected"=>ids(&[41,6008]),"bluescreen"=>format!("(EventID=1001 or {WHEA})"),_=>return Err("kind 只接受 all、unexpected 或 bluescreen。".into())};
            ("boot",vec!["System".into()],clause,None)
        }
        EventScope::Crash=>("crash",vec!["Application".into()],"((Provider[@Name='Application Error'] and EventID=1000 and Level=2) or (Provider[@Name='.NET Runtime'] and EventID=1026 and Level=2) or (Provider[@Name='Windows Error Reporting'] and EventID=1001) or (Provider[@Name='Application Hang'] and EventID=1002) or (Provider[@Name='SideBySide'] and (EventID=33 or EventID=35)))".into(),input.app.as_deref()),
        EventScope::Service=>("service",vec!["System".into()],format!("(Provider[@Name='Service Control Manager'] and {})",ids(SERVICE)),input.name.as_deref()),
        EventScope::Disk=>("disk",vec!["System".into()],ids(DISK),None),
        EventScope::Security=>{
            let range=match input.r#type.as_deref().unwrap_or("all"){"all"=>ids(&[4624,4625,4740]),"logonFail"=>ids(&[4625]),"lockout"=>ids(&[4740]),_=>return Err("type 只接受 all、logonFail 或 lockout。".into())};
            ("security",vec!["Security".into()],range,None)
        }
        EventScope::Query=>{
            let mut clauses = Vec::new();
            if let Some(tier) = &input.level { clauses.push(level(tier)); }
            if let Some(values) = &input.ids && !values.is_empty() {
                if values.len() > MAX_QUERY_IDS {
                    return Err(format!(
                        "query.ids 最多接受 {MAX_QUERY_IDS} 个事件 ID，请拆分多次查询。"
                    ));
                }
                clauses.push(ids(values));
            }
            ("query",vec![input.log_name.clone().unwrap_or_else(||"System".into())],clauses.join(" and "),input.msg.as_deref())
        }
        EventScope::Detail=>unreachable!(),
    };
    if filter.is_some_and(|s| s.is_empty() || s.chars().count() > 200) {
        return Err("过滤词（app / name / msg）需为 1–200 个字符且不能为空。".into());
    }
    let provider = if let Some(text) = &input.provider {
        if text.is_empty() || text.len() > 128 {
            return Err("provider 正则需为 1–128 字节。".into());
        }
        Some(
            RegexBuilder::new(text)
                .case_insensitive(true)
                .size_limit(64 * 1024)
                .dfa_size_limit(256 * 1024)
                .build()
                .map_err(|_| "provider 正则无效或过于复杂，请检查括号与元字符转义后重试。")?,
        )
    } else {
        None
    };
    if scope == "security" && admin != Some(true) {
        let notice = if admin.is_none() {
            "无法确认管理员权限，未读取 Security 通道；当前结果不表示没有登录事件。"
        } else {
            "无法读取 Security 通道：需要管理员权限；当前结果不表示没有登录事件。"
        };
        let mut value = json!({"logs":logs,"hours":hours,"top":top,"total":0,"truncated":false,"events":[],"counts":[],"countsTruncated":false,"unreadable":0,"firstTime":null,"lastTime":null,"admin":admin,"degraded":true,"notice":notice});
        add_errors(&mut value, errors);
        return Ok(json!({scope:value}));
    }
    let mut seen = HashSet::new();
    let mut events: Vec<(EventRecord, Option<EventMessage>)> = Vec::new();
    let mut counts: HashMap<(String, u16), (usize, u64, String)> = HashMap::new();
    let mut total = 0;
    let mut unreadable = 0;
    let mut scan_truncated = false;
    let mut counts_truncated = false;
    let mut first: Option<(u64, String)> = None;
    let mut last: Option<(u64, String)> = None;
    let mut channel_errors = 0usize;
    let mut succeeded_logs: Vec<String> = Vec::new();
    let filter = filter.map(str::to_lowercase);
    for log in &logs {
        control.check()?;
        let time = format!(
            "TimeCreated[timediff(@SystemTime) <= {}]",
            u64::from(hours) * 3_600_000
        );
        let xpath = format!(
            "*[System[{time}{}]]",
            if extra.is_empty() {
                String::new()
            } else {
                format!(" and ({extra})")
            }
        );
        let mut visitor = |mut event: EventRecord, message: EventMessage| -> Result<(), String> {
            control.check()?;
            if !seen.insert((event.log.clone(), event.record_id)) {
                return Ok(());
            }
            if provider
                .as_ref()
                .is_some_and(|re| !re.is_match(&event.provider))
            {
                return Ok(());
            }
            let message = if let Some(text) = &filter {
                event.message = message();
                match &event.message {
                    None => {
                        unreadable += 1;
                        return Ok(());
                    }
                    Some(msg) if !msg.to_lowercase().contains(text) => return Ok(()),
                    Some(_) => None,
                }
            } else {
                Some(message)
            };
            total += 1;
            let event_order = (event.time_raw, event.time.as_str());
            if first
                .as_ref()
                .is_none_or(|(raw, t)| event_order < (*raw, t.as_str()))
            {
                first = Some((event.time_raw, event.time.clone()));
            }
            if last
                .as_ref()
                .is_none_or(|(raw, t)| event_order > (*raw, t.as_str()))
            {
                last = Some((event.time_raw, event.time.clone()));
            }
            let key = (event.provider.clone(), event.id);
            if counts.contains_key(&key) || counts.len() < 100 {
                let entry = counts
                    .entry(key)
                    .or_insert((0, event.time_raw, event.time.clone()));
                entry.0 += 1;
                if event_order > (entry.1, entry.2.as_str()) {
                    entry.1 = event.time_raw;
                    entry.2 = event.time.clone();
                }
            } else {
                counts_truncated = true;
            }
            let position = events.partition_point(|(current, _)| {
                (current.time_raw, current.time.as_str(), current.record_id)
                    >= (event.time_raw, event.time.as_str(), event.record_id)
            });
            if position < top {
                if events.len() == top {
                    events.pop();
                }
                events.insert(position, (event, message));
            }
            Ok(())
        };
        match source.events_lazy(
            &EventQuery {
                log: log.clone(),
                xpath,
                max_events: 100_000,
            },
            &mut visitor,
            control,
        ) {
            Ok(read) => {
                unreadable += read.unreadable;
                scan_truncated |= read.truncated;
                succeeded_logs.push(log.clone());
            }
            Err(error) => {
                channel_errors += 1;
                errors.push(error);
            }
        }
    }
    if channel_errors == logs.len() {
        let summary = errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("；");
        return Err(format!(
            "目标事件通道采集全部失败：{summary}。请核对通道名拼写、管理员权限（如 Security 通道）或缩小 hours 重试。"
        ));
    }
    let anchor_ft = last
        .as_ref()
        .map(|(raw, _)| *raw)
        .map_or_else(now_filetime, |last_raw| last_raw.max(now_filetime()));
    let window_start = anchor_ft.saturating_sub(u64::from(hours) * TICKS_PER_HOUR);
    let mut coverage_rows = Vec::new();
    let mut short_notices = Vec::new();
    let mut coverage_truncated = false;
    for log in &succeeded_logs {
        if let Ok(Some((oldest_raw, oldest_time))) = source.channel_oldest_event(log, control) {
            let retention_hours =
                anchor_ft.saturating_sub(oldest_raw) as f64 / (TICKS_PER_HOUR as f64);
            let covers_window = !(oldest_raw > window_start.saturating_add(COVERAGE_GRACE_TICKS)
                && retention_hours < f64::from(hours) * 0.95);
            if !covers_window {
                coverage_truncated = true;
                short_notices.push(format!(
                    "{log} 通道现存最早日志为 {oldest_time}（仅覆盖约 {} 小时，短于请求的 {hours} 小时）",
                    rounded(retention_hours, 2)
                ));
            }
            coverage_rows.push(json!({
                "log": log,
                "oldestTime": oldest_time,
                "retentionHours": rounded(retention_hours, 2),
                "coversWindow": covers_window,
            }));
        }
    }
    let mut rows = Vec::with_capacity(events.len());
    for (mut event, message) in events {
        control.check()?;
        if let Some(message) = message {
            event.message = message();
            unreadable += usize::from(event.message.is_none());
        }
        rows.push(record(&event, 200));
    }
    let mut count_rows: Vec<_> = counts
        .into_iter()
        .map(|((provider, id), (n, _, last_time))| {
            json!({"key":format!("{provider}/{id}"),"provider":provider,"id":id,"n":n,"last":last_time})
        })
        .collect();
    count_rows.sort_by(|a, b| {
        b["n"]
            .as_u64()
            .cmp(&a["n"].as_u64())
            .then_with(|| a["key"].as_str().cmp(&b["key"].as_str()))
    });
    let mut notice = "Windows Event Log 原生只读查询；列表消息最多 200 字符，counts 最多 100 组。unreadable 表示消息或记录无法读取，空结果需结合权限与采集错误判读。".to_owned();
    if scan_truncated {
        notice =
            "已达到单通道 100,000 条扫描上限；total 与 counts 为已扫描范围统计，请缩小时间窗。"
                .to_owned();
    }
    if coverage_truncated {
        notice = format!(
            "注意：{}，更早记录已被环形日志覆盖或清空；空结果不代表请求时间窗内无事件。{notice}",
            short_notices.join("；")
        );
    }
    let mut value = json!({"logs":logs,"hours":hours,"top":top,"total":total,"truncated":total>top||scan_truncated,"events":rows,"counts":count_rows,"countsTruncated":counts_truncated,"unreadable":unreadable,"firstTime":first.map(|(_,t)|t),"lastTime":last.map(|(_,t)|t),"admin":admin,"notice":notice});
    if total == 0 && errors.is_empty() && unreadable == 0 && !scan_truncated && !coverage_truncated
    {
        value["noMatch"] = json!(true);
    }
    if scan_truncated {
        value["scanTruncated"] = json!(true);
        value["degraded"] = json!(true);
    }
    if coverage_truncated {
        value["coverageTruncated"] = json!(true);
        value["channelCoverage"] = json!(coverage_rows);
        value["degraded"] = json!(true);
    }
    if unreadable > 0 {
        value["degraded"] = json!(true);
    }
    add_errors(&mut value, errors);
    control.check()?;
    Ok(json!({scope:value}))
}

fn detail(
    source: &dyn DiagnosticSource,
    input: &EventInput,
    control: &Control,
) -> Result<Value, String> {
    let log = input.log_name.as_ref().ok_or("detail 必须提供 logName。")?;
    validate_log(log)?;
    let clause = match (input.record_id, input.id) {
        (Some(record), None) => format!("EventRecordID={record}"),
        (None, Some(id)) => format!("EventID={id}"),
        _ => return Err("detail 必须提供 recordId 或 id，且只提供一项。".into()),
    };
    let mut found = None;
    let read = source
        .events(
            &EventQuery {
                log: log.clone(),
                xpath: format!("*[System[{clause}]]"),
                max_events: 1,
            },
            &mut |event| {
                if found.is_none() {
                    found = Some(event);
                }
                Ok(())
            },
            control,
        )
        .map_err(|e| {
            format!("{e}。请核对通道名拼写、管理员权限（如 Security 通道）或缩小查询范围后重试。")
        })?;
    control.check()?;
    let mut value = found
        .as_ref()
        .map(|e| record(e, 20_000))
        .unwrap_or_else(|| json!({"logName":log}));
    value["found"] = json!(found.is_some());
    if read.unreadable > 0 {
        value["unreadable"] = json!(read.unreadable);
        value["degraded"] = json!(true);
    }
    if let Some(e) = &found {
        value["machine"] = json!(e.machine);
        if let Some(msg) = &e.message {
            let orig_chars = msg.chars().count();
            if orig_chars > 20_000 {
                value["msgTruncated"] = json!(true);
                value["originalChars"] = json!(orig_chars);
            }
        } else {
            value["degraded"] = json!(true);
        }
    }
    value["notice"] = if found.is_none() && read.unreadable > 0 {
        json!("匹配到事件记录但系统属性渲染失败，无法读取完整详情。")
    } else {
        json!("单条事件原文最多 20,000 字符，保留换行；消息资源不可读时 msg 为 null。")
    };
    Ok(json!({"detail":value}))
}
fn ids(ids: &[u16]) -> String {
    format!(
        "({})",
        ids.iter()
            .map(|id| format!("EventID={id}"))
            .collect::<Vec<_>>()
            .join(" or ")
    )
}
fn level(tier: &str) -> String {
    if tier == "error" {
        "(Level=1 or Level=2)"
    } else {
        "(Level=1 or Level=2 or Level=3)"
    }
    .into()
}
fn validate_log(log: &str) -> Result<(), String> {
    if log.is_empty()
        || log.len() > 100
        || !log
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        || !log
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ./_-".contains(&b))
    {
        Err("logName 通道名无效：需为 1–100 字节、以字母或数字开头且仅含字母、数字、空格及 ./_-（如 \"System\"、\"Microsoft-Windows-WLAN-AutoConfig/Operational\"）。".into())
    } else {
        Ok(())
    }
}
fn record(e: &EventRecord, max: usize) -> Value {
    json!({"logName":e.log,"time":e.time,"recordId":e.record_id,"level":e.level,"levelName":match e.level{1=>"Critical",2=>"Error",3=>"Warning",4=>"Information",5=>"Verbose",_=>"LogAlways"},"provider":e.provider,"id":e.id,"msg":e.message.as_ref().map(|s|s.chars().take(max).collect::<String>())})
}
