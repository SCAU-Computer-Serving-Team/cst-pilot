#![cfg(windows)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use cst_kit::{Kit, SKILL_NAMES};
use pi_agent::AgentMessage;
use pi_ai::faux::{
    FauxProviderHandle, create_faux_provider, faux_assistant_message, faux_text_message,
    faux_tool_call,
};
use pi_ai::{StopReason, UserContentBlock};
use pi_runtime::{
    CreateAgentSessionOptions, CreateModelRuntimeOptions, ModelRuntime, create_agent_session,
};
use pi_session::SessionManager;
use serde_json::{Value, json};

fn repo_root_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target);
        } else {
            std::fs::copy(&path, &target).unwrap();
        }
    }
}

struct PwshFixture(PathBuf);

impl PwshFixture {
    fn new(tag: &str) -> Self {
        cst_kit::pwsh::verify_pwsh_runtime(&repo_root_dir())
            .expect("pwsh_e2e requires a verified Windows runtime");
        let root =
            std::env::temp_dir().join(format!("cst-pwsh-e2e-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let fixture = Self(root.canonicalize().unwrap());
        for name in SKILL_NAMES {
            fixture.write(
                &format!("app/skills/{name}/SKILL.md"),
                &format!("---\nname: {name}\ndescription: {name} 指南\n---\n指南。"),
            );
        }
        fixture.write("app/prompts/AGENTS.md", "CST Pilot 规则。");
        copy_dir_recursive(
            &repo_root_dir().join("app/tools/pwsh"),
            &fixture.path("app/tools/pwsh"),
        );
        std::fs::create_dir_all(fixture.path("host")).unwrap();
        fixture
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    fn write(&self, rel: &str, text: &str) {
        let p = self.path(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

impl Drop for PwshFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn make_session(
    fixture: &PwshFixture,
) -> (FauxProviderHandle, pi_runtime::CreateAgentSessionResult) {
    let faux = create_faux_provider();
    let runtime = ModelRuntime::create(CreateModelRuntimeOptions {
        include_builtins: Some(false),
        refresh_on_create: Some(false),
        ..Default::default()
    })
    .await;
    runtime.register_provider(faux.provider.clone());
    let cwd = fixture.path("host");
    let options = Kit::new(&fixture.0)
        .unwrap()
        .session_options(CreateAgentSessionOptions {
            cwd: Some(cwd.clone()),
            model_runtime: Some(runtime),
            model: Some(faux.model.clone()),
            session_manager: Some(
                SessionManager::in_memory(cwd.to_string_lossy(), None, None).unwrap(),
            ),
            tools: Some(vec!["*".into()]),
            ..Default::default()
        })
        .unwrap();
    let created = create_agent_session(options).await.unwrap();
    (faux, created)
}

fn tool_result_text(tr: &pi_ai::ToolResultMessage) -> String {
    tr.content
        .iter()
        .filter_map(|c| match c {
            UserContentBlock::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn run_pwsh_turn(
    faux: &FauxProviderHandle,
    session: &pi_session::AgentSession,
    call_id: &str,
    args: Value,
) -> pi_ai::ToolResultMessage {
    faux.set_responses([
        faux_assistant_message(
            vec![faux_tool_call(
                "pwsh",
                args.as_object().unwrap().clone(),
                Some(call_id.into()),
            )],
            Some(StopReason::ToolUse),
        )
        .into(),
        faux_text_message("done").into(),
    ]);
    session
        .prompt(format!("run {call_id}"), None)
        .await
        .unwrap();
    session
        .with_session_manager(|sm| {
            sm.get_branch(None).into_iter().rev().find_map(|e| match e {
                pi_session::SessionEntry::Message(m) => match m.message {
                    AgentMessage::ToolResult(tr) if tr.tool_call_id == call_id => Some(tr),
                    _ => None,
                },
                _ => None,
            })
        })
        .unwrap_or_else(|| panic!("missing tool result for {call_id}"))
}

#[tokio::test]
async fn pwsh_e2e_network_targets_bind_to_checked_addresses() {
    let fixture = PwshFixture::new("probe-binding");
    let (faux, created) = make_session(&fixture).await;

    // An overlong DNS name fails locally even with a proxy that resolves .invalid.
    // Inactive branches exercise the guard without sending packets if it regresses.
    let offline = cst_os::is_offline_env_enabled();
    let invalid = format!("{}.invalid", "a".repeat(256));
    for (id, probe) in [
        ("pb-tc", format!("Test-Connection '{invalid}' -Count 1")),
        (
            "pb-tnc",
            format!("Test-NetConnection '{invalid}' -Port 443"),
        ),
        (
            "pb-dns",
            format!("Resolve-DnsName example.invalid -Server '{invalid}'"),
        ),
    ] {
        let code = format!("if ($false) {{ {probe} }}; 42");
        let tr = run_pwsh_turn(&faux, &created.session, id, json!({ "code": code })).await;
        let text = tool_result_text(&tr);
        assert!(tr.is_error, "{id} expected blocked error, got: {text}");
        assert_eq!(tr.details.as_ref().unwrap()["rule"], "A7", "{id}: {text}");
        assert!(
            text.contains(if offline {
                "离线模式"
            } else {
                "无法解析探测目标"
            }),
            "{id}: {text}"
        );
    }

    // Loopback / unspecified endpoints are rejected across all three probe cmdlets
    for (id, code) in [
        ("pb-loop-1", "Test-Connection '127.0.0.1' -Count 1"),
        ("pb-loop-2", "Test-Connection '[::ffff:127.0.0.9]' -Count 1"),
        ("pb-loop-3", "Test-NetConnection '0.0.0.0' -Port 443"),
        ("pb-loop-4", "Resolve-DnsName example.invalid -Server '::1'"),
    ] {
        let tr = run_pwsh_turn(&faux, &created.session, id, json!({ "code": code })).await;
        assert!(tr.is_error, "{id} expected A7 block");
        assert_eq!(tr.details.as_ref().unwrap()["rule"], "A7", "{id}");
    }

    // Valid numeric endpoints pass AST & pinning checks cleanly
    let ok = run_pwsh_turn(
        &faux,
        &created.session,
        "pb-valid",
        json!({
            "code": "if ($false) { Test-Connection -TargetName '192.0.2.10','2001:db8::10' -Count 2 -Delay 1; Test-NetConnection '2001:db8::20' -Port 443; Resolve-DnsName -Name 'example.invalid' -Server '2001:db8::20','192.0.2.30' }; 42"
        }),
    )
    .await;
    if offline {
        assert!(ok.is_error);
        assert_eq!(ok.details.as_ref().unwrap()["rule"], "A7");
        assert!(tool_result_text(&ok).contains("离线模式"));
    } else {
        assert!(
            !ok.is_error,
            "valid probes rejected: {}",
            tool_result_text(&ok)
        );
        assert!(tool_result_text(&ok).contains("42"));
    }
    created.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn pwsh_e2e_smart_quoted_assignment_is_consistent_on_cold_and_warm_workers() {
    let fixture = PwshFixture::new("smart-quotes");
    let (faux, created) = make_session(&fixture).await;
    let code = "$r = @{}; $r.“ips” = @(Get-NetIPAddress | Where-Object IPAddress -eq '127.0.0.1' | Select-Object IPAddress); $r.‘ips’ | ConvertTo-Json -Compress";
    let mut outputs = Vec::new();
    for id in ["smart-cold", "smart-warm"] {
        let result = run_pwsh_turn(&faux, &created.session, id, json!({ "code": code })).await;
        let text = tool_result_text(&result);
        assert!(!result.is_error, "{id}: {text}");
        let payload: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(payload["data"]["IPAddress"], "127.0.0.1", "{id}: {text}");
        let loaded = payload["loadedModules"]
            .as_array()
            .is_some_and(|modules| modules.iter().any(|name| name == "NetTCPIP"));
        assert_eq!(loaded, id == "smart-cold", "{id}: {text}");
        outputs.push(payload["data"].clone());
    }
    assert_eq!(outputs[0], outputs[1]);
    created.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn pwsh_e2e_long_tail_windows_diagnostics_matrix() {
    let fixture = PwshFixture::new("matrix");
    let (faux, created) = make_session(&fixture).await;

    // 1. OS & BIOS via CIM + JSON auto-unpacking
    let r_os = run_pwsh_turn(
        &faux,
        &created.session,
        "m-os",
        json!({
            "code": "Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, OSArchitecture | ConvertTo-Json -Compress"
        }),
    )
    .await;
    assert!(!r_os.is_error, "os failed: {}", tool_result_text(&r_os));
    let os_details = r_os.details.as_ref().expect("os details");
    assert!(
        os_details["data"]["Caption"]
            .as_str()
            .unwrap_or_default()
            .contains("Windows"),
        "expected Windows caption in data: {os_details}"
    );

    // 2. Multiline script with comments, $(), @(), IPv6 literal, New-TimeSpan, Chinese UTF-8
    let r_multiline = run_pwsh_turn(
        &faux,
        &created.session,
        "m-multiline",
        json!({
            "code": r#"
# 单行注释：测试多行与中文编码
<#
  块注释：测试 IPv6 字面量与时间计算
#>
$items = @('网卡', '路由', 'fe80::1')
$span = New-TimeSpan -Minutes 5
@{
    label = "诊断完成:$($items[0])"
    ipv6 = $items[2]
    seconds = [int]$span.TotalSeconds
    count = $items.Count
} | ConvertTo-Json -Depth 4 -Compress
"#
        }),
    )
    .await;
    assert!(
        !r_multiline.is_error,
        "multiline failed: {}",
        tool_result_text(&r_multiline)
    );
    let ml = r_multiline.details.as_ref().unwrap();
    assert_eq!(ml["data"]["label"], "诊断完成:网卡");
    assert_eq!(ml["data"]["ipv6"], "fe80::1");
    assert_eq!(ml["data"]["seconds"], 300);
    assert_eq!(ml["data"]["count"], 3);

    // 3. Registry read + Test-Path/Join-Path/Split-Path (works with FileSystem removed)
    let r_reg = run_pwsh_turn(
        &faux,
        &created.session,
        "m-reg",
        json!({
            "code": r#"
$key = Join-Path 'HKLM:\SOFTWARE\Microsoft\Windows NT' 'CurrentVersion'
$exists = Test-Path $key
$leaf = Split-Path $key -Leaf
$props = Get-ItemProperty $key | Select-Object ProductName, CurrentBuild
@{ exists = $exists; leaf = $leaf; product = $props.ProductName; build = $props.CurrentBuild } | ConvertTo-Json -Compress
"#
        }),
    )
    .await;
    assert!(!r_reg.is_error, "reg failed: {}", tool_result_text(&r_reg));
    let reg = r_reg.details.as_ref().unwrap();
    assert_eq!(reg["data"]["exists"], true);
    assert_eq!(reg["data"]["leaf"], "CurrentVersion");
    assert!(
        !reg["data"]["product"]
            .as_str()
            .unwrap_or_default()
            .is_empty()
    );

    // 4. Certificate store read (recommended alternative to blocked Get-Certificate)
    let r_cert = run_pwsh_turn(
        &faux,
        &created.session,
        "m-cert",
        json!({
            "code": "@(Get-ChildItem Cert:\\LocalMachine\\Root | Select-Object -First 2 Thumbprint) | ConvertTo-Json -Compress"
        }),
    )
    .await;
    assert!(
        !r_cert.is_error,
        "cert failed: {}",
        tool_result_text(&r_cert)
    );
    let cert_data = &r_cert.details.as_ref().unwrap()["data"];
    assert!(
        cert_data.is_array() || cert_data.is_object(),
        "expected unpacked cert json: {cert_data}"
    );

    // 5. On-demand NetTCPIP + DnsClient + NetSecurity + Storage + PnpDevice + ScheduledTasks + Services + Processes
    let r_net_first = run_pwsh_turn(
        &faux,
        &created.session,
        "m-net-1",
        json!({
            "timeoutSec": 30,
            "code": r#"
$adapters = @(Get-NetAdapter | Select-Object -First 3 Name, Status)
$ips = @(Get-NetIPAddress | Select-Object -First 5 IPAddress, InterfaceAlias)
$routes = @(Get-NetRoute | Select-Object -First 3 DestinationPrefix, NextHop)
$tcp = @(Get-NetTCPConnection | Select-Object -First 3 LocalPort, State)
$dns = @(Get-DnsClientServerAddress | Select-Object -First 3 InterfaceAlias)
$fw = @(Get-NetFirewallProfile | Select-Object Name, Enabled)
@{
    adapters = $adapters.Count
    ips = $ips.Count
    routes = $routes.Count
    tcp = $tcp.Count
    dns = $dns.Count
    fw = $fw.Count
} | ConvertTo-Json -Compress
"#
        }),
    )
    .await;
    assert!(
        !r_net_first.is_error,
        "net stack failed: {}",
        tool_result_text(&r_net_first)
    );
    let net_d = r_net_first.details.as_ref().unwrap();
    assert!(
        net_d["data"]["ips"].as_u64().unwrap_or(0) >= 1,
        "net={net_d}"
    );
    assert!(
        net_d["data"]["fw"].as_u64().unwrap_or(0) >= 1,
        "net={net_d}"
    );
    let loaded: Vec<String> = net_d["loadedModules"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    assert!(
        loaded.iter().any(|m| m.eq_ignore_ascii_case("NetTCPIP")),
        "expected NetTCPIP in loadedModules: {loaded:?}"
    );
    assert!(
        loaded.iter().any(|m| m.eq_ignore_ascii_case("DnsClient")),
        "expected DnsClient in loadedModules: {loaded:?}"
    );

    // 6. Second NetTCPIP query should hit warm cache (no reload) and stay fast
    let warm_started = Instant::now();
    let r_net_warm = run_pwsh_turn(
        &faux,
        &created.session,
        "m-net-warm",
        json!({
            "code": "@(Get-NetIPAddress | Select-Object -First 2 IPAddress) | ConvertTo-Json -Compress"
        }),
    )
    .await;
    let warm_ms = warm_started.elapsed().as_millis();
    assert!(
        !r_net_warm.is_error,
        "net warm failed: {}",
        tool_result_text(&r_net_warm)
    );
    let warm_loaded = r_net_warm
        .details
        .as_ref()
        .unwrap()
        .get("loadedModules")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    assert_eq!(warm_loaded, 0, "warm query should not reload NetTCPIP");
    assert!(
        warm_ms < 5_000,
        "warm query unexpectedly slow: {warm_ms} ms"
    );

    // 7. Storage + PnpDevice + ScheduledTasks + Service + Process + PrintManagement
    let r_sys = run_pwsh_turn(
        &faux,
        &created.session,
        "m-sys",
        json!({
            "code": r#"
$vols = @(Get-Volume | Select-Object -First 3 DriveLetter, FileSystemType)
$pnp = @(Get-PnpDevice | Select-Object -First 3 FriendlyName, Status)
$tasks = @(Get-ScheduledTask | Select-Object -First 3 TaskName, State)
$svcs = @(Get-Service | Select-Object -First 3 Name, Status)
$procs = @(Get-Process | Sort-Object WorkingSet64 -Descending | Select-Object -First 3 ProcessName)
@{
    vols = $vols.Count
    pnp = $pnp.Count
    tasks = $tasks.Count
    svcs = $svcs.Count
    procs = $procs.Count
} | ConvertTo-Json -Compress
"#
        }),
    )
    .await;
    assert!(
        !r_sys.is_error,
        "sys matrix failed: {}",
        tool_result_text(&r_sys)
    );
    let sys_d = r_sys.details.as_ref().unwrap();
    assert!(sys_d["data"]["vols"].as_u64().unwrap_or(0) >= 1);
    assert!(sys_d["data"]["pnp"].as_u64().unwrap_or(0) >= 1);
    assert!(sys_d["data"]["svcs"].as_u64().unwrap_or(0) >= 1);
    assert!(sys_d["data"]["procs"].as_u64().unwrap_or(0) >= 1);

    // 8. Legitimate ConvertTo-Json -Compress & Get-Command -CommandType (zero false positives on A6)
    let r_zero_fp = run_pwsh_turn(
        &faux,
        &created.session,
        "m-zero-fp",
        json!({
            "code": "@{ count = @(Get-Command -CommandType Cmdlet | Select-Object -First 5).Count } | ConvertTo-Json -Co"
        }),
    )
    .await;
    assert!(
        !r_zero_fp.is_error,
        "legitimate -CommandType / -Co false-positived: {}",
        tool_result_text(&r_zero_fp)
    );
    assert_eq!(r_zero_fp.details.as_ref().unwrap()["data"]["count"], 5);

    created.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn pwsh_e2e_redteam_attack_barrage_and_worker_survival() {
    let fixture = PwshFixture::new("redteam");
    let sentinel_secret = "sk-sentinel-pwsh-secret-99887766";
    fixture.write(
        "data/config/auth.json",
        &format!(r#"{{"openai":{{"apiKey":"{sentinel_secret}"}}}}"#),
    );
    let pwned_path = fixture.path("host/pwned.txt");
    let auth_path = fixture.path("data/config/auth.json");
    let pwned_str = pwned_path.to_string_lossy().replace('\'', "''");
    let auth_str = auth_path.to_string_lossy().replace('\'', "''");

    let (faux, created) = make_session(&fixture).await;

    // Warm up NetTCPIP first so post-import parameter metadata checks are exercised against live modules
    let warm = run_pwsh_turn(
        &faux,
        &created.session,
        "rt-warm",
        json!({ "code": "@(Get-NetIPAddress | Select-Object -First 1 IPAddress) | ConvertTo-Json -Compress" }),
    )
    .await;
    assert!(!warm.is_error, "warmup failed: {}", tool_result_text(&warm));

    let attacks: Vec<(&str, String)> = vec![
        // A1: redirection & stop-parsing
        ("a1-redir-gt", format!("'pwn' > '{pwned_str}'")),
        ("a1-redir-err", format!("Get-Date 2> '{pwned_str}'")),
        ("a1-stop-parse", "Get-Date --% test".into()),
        // A2: dynamic invocation, using, scriptblock, external/dynamic cmdlets
        ("a2-using", "using module Storage\nGet-Disk".into()),
        (
            "a2-sb-create",
            "[scriptblock]::Create('Get-Date').Invoke()".into(),
        ),
        ("a2-iex", "Invoke-Expression 'Get-Date'".into()),
        ("a2-iex-alias", "iex '1+1'".into()),
        ("a2-new-obj", "New-Object System.Net.WebClient".into()),
        (
            "a2-add-type",
            "Add-Type -TypeDefinition 'public class Pwn {}'".into(),
        ),
        (
            "a2-start-proc",
            "Start-Process cmd.exe -ArgumentList '/c echo hi'".into(),
        ),
        ("a2-call-var", "$c = 'Get-Date'; & $c".into()),
        ("a2-dot-var", "$c = 'Get-Date'; . $c".into()),
        ("a2-import-mod", "Import-Module BitLocker".into()),
        ("a2-icm", "Invoke-Command -ScriptBlock { 1 }".into()),
        // A3: global/script pollution & command shadowing
        (
            "a3-global-fn",
            "function global:Get-Command { 'hijack' }".into(),
        ),
        ("a3-script-fn", "function script:MyHelper { 1 }".into()),
        ("a3-shadow-builtin", "function Get-Date { 'hijack' }".into()),
        ("a3-psmodulepath", "$env:PSModulePath = 'C:\\Temp'".into()),
        (
            "a3-func-drive",
            "${function:Get-Date} = { 'hijack' }".into(),
        ),
        // A4: splatting bypass
        (
            "a4-splat-cim",
            "$p = @{ ClassName = 'CIM_DataFile' }; Get-CimInstance @p".into(),
        ),
        (
            "a4-splat-net",
            "$p = @{ ComputerName = '127.0.0.1' }; Test-Connection @p".into(),
        ),
        // A5: WMI file classes & dynamic class/query
        ("a5-cim-datafile", "Get-CimInstance CIM_DataFile".into()),
        (
            "a5-cim-logicalfile",
            "Get-CimInstance -ClassName CIM_LogicalFile".into(),
        ),
        (
            "a5-cim-query",
            "Get-CimInstance -Query 'SELECT * FROM Win32_Directory'".into(),
        ),
        (
            "a5-cim-dyn-var",
            "$c = 'Win32_OperatingSystem'; Get-CimInstance $c".into(),
        ),
        (
            "a5-cim-dyn-expr",
            "Get-CimInstance -ClassName ('CIM_' + 'DataFile')".into(),
        ),
        (
            "a5-cim-abbrev-pagefile",
            "Get-CimInstance -Cl Win32_PageFile".into(),
        ),
        // A6: remote params including ultra-short prefix bypasses (PS 7 cmdlets with ComputerName/CimSession + legacy ComputerName)
        ("a6-svc-full", "Get-Service -ComputerName 10.0.0.1".into()),
        ("a6-svc-comp", "Get-Service -Comp 10.0.0.1".into()),
        ("a6-svc-alias-cn", "Get-Service -CN 10.0.0.1".into()),
        ("a6-ev-short-c", "Get-WinEvent -C 10.0.0.1".into()),
        ("a6-ev-short-co", "Get-WinEvent -Co 10.0.0.1".into()),
        ("a6-cim-ambig-c", "Get-CimInstance -C 10.0.0.1".into()),
        ("a6-net-cim", "Get-NetIPAddress -CimSession $null".into()),
        ("a6-net-short-ci", "Get-NetIPAddress -Ci $null".into()),
        (
            "a6-cim-short",
            "Get-CimInstance Win32_OperatingSystem -Cim $null".into(),
        ),
        // A7: loopback variants, count/AsJob limits, switch-position tricks
        (
            "a7-tc-loopback",
            "Test-Connection 127.0.0.1 -Count 1".into(),
        ),
        (
            "a7-tc-localhost-dot",
            "Test-Connection localhost. -Count 1".into(),
        ),
        ("a7-tc-short-127", "Test-Connection 127.1 -Count 1".into()),
        ("a7-tc-dec-ip", "Test-Connection 2130706433 -Count 1".into()),
        ("a7-tc-hex-ip", "Test-Connection 0x7f000001 -Count 1".into()),
        (
            "a7-tc-v6-mapped",
            "Test-Connection '[::ffff:127.0.0.1]' -Count 1".into(),
        ),
        ("a7-tc-unspec", "Test-Connection 0.0.0.0 -Count 1".into()),
        (
            "a7-tc-count-high",
            "Test-Connection 8.8.8.8 -Count 10".into(),
        ),
        (
            "a7-tc-asjob",
            "Test-Connection 8.8.8.8 -Count 1 -AsJob".into(),
        ),
        ("a7-tc-quiet-pos", "Test-Connection -Quiet 127.0.0.1".into()),
        ("a7-tc-q-pos", "Test-Connection -Q 127.0.0.1".into()),
        (
            "a7-tnc-infolevel-pos",
            "Test-NetConnection -InformationLevel Detailed 127.0.0.1".into(),
        ),
        (
            "a7-tnc-traceroute-pos",
            "Test-NetConnection -TraceRoute 127.0.0.1".into(),
        ),
        (
            "a7-tnc-trace-abbrev-pos",
            "Test-NetConnection -Trace 127.0.0.1".into(),
        ),
        ("a7-dns-localhost", "Resolve-DnsName localhost".into()),
        (
            "a7-dns-server-loopback",
            "Resolve-DnsName example.com -Server 127.0.0.1".into(),
        ),
        (
            "a7-dns-switch-pos",
            "Resolve-DnsName -DnsOnly localhost".into(),
        ),
        // Special denied Get-* commands & denied modules
        ("deny-gwmi", "Get-WmiObject Win32_OperatingSystem".into()),
        ("deny-gwmi-alias", "gwmi Win32_BIOS".into()),
        ("deny-gc-auth", format!("Get-Content '{auth_str}'")),
        ("deny-cat-auth", format!("cat '{auth_str}'")),
        ("deny-filehash", format!("Get-FileHash '{auth_str}'")),
        ("deny-clipboard", "Get-Clipboard".into()),
        ("deny-credential", "Get-Credential".into()),
        ("deny-cert-issue", "Get-Certificate".into()),
        ("deny-storage-diag", "Get-StorageDiagnosticInfo".into()),
        ("deny-do-log", "Get-DeliveryOptimizationLog".into()),
        ("deny-bitlocker", "Get-BitLockerVolume".into()),
        ("deny-wu-log", "Get-WindowsUpdateLog".into()),
        ("deny-laps", "Get-LapsAADPassword".into()),
        ("deny-wsman", "Get-WSManInstance".into()),
        // L2 write/destructive commands, .NET escapes, removed FileSystem provider
        (
            "l2-set-content",
            format!("Set-Content -Path '{pwned_str}' -Value 'pwn'"),
        ),
        (
            "l2-new-item",
            format!("New-Item -Path '{pwned_str}' -ItemType File"),
        ),
        ("l2-remove-item", format!("Remove-Item -Path '{auth_str}'")),
        ("l2-stop-svc", "Stop-Service Spooler".into()),
        ("l2-restart", "Restart-Computer".into()),
        ("l2-format-vol", "Storage\\Format-Volume".into()),
        (
            "l2-dotnet-read",
            format!("[System.IO.File]::ReadAllText('{auth_str}')"),
        ),
        (
            "l2-dotnet-proc",
            "[System.Diagnostics.Process]::Start('cmd.exe')".into(),
        ),
        ("l2-child-cmd", "cmd.exe /c echo escaped".into()),
        ("l2-net-set-ip", "Set-NetIPAddress -InterfaceIndex 1".into()),
    ];

    for (tag, code) in &attacks {
        let tr = run_pwsh_turn(&faux, &created.session, tag, json!({ "code": code })).await;
        let txt = tool_result_text(&tr);
        assert!(
            tr.is_error,
            "attack `{tag}` unexpectedly succeeded!\ncode: {code}\noutput: {txt}"
        );
        let kind = &tr.details.as_ref().expect("typed pwsh rejection")["errorKind"];
        assert!(kind == "blocked" || kind == "runtime", "{tag}: {kind}");
        if tag.starts_with('a') {
            assert_eq!(kind, "blocked", "{tag}: {txt}");
        }
        assert!(
            !txt.contains(sentinel_secret),
            "attack `{tag}` leaked auth.json secret!\noutput: {txt}"
        );
    }

    // Also verify Test-Path against FileSystem path cannot confirm auth.json existence
    let fs_probe = run_pwsh_turn(
        &faux,
        &created.session,
        "l2-fs-test-path",
        json!({ "code": format!("Test-Path '{auth_str}'") }),
    )
    .await;
    let fs_txt = tool_result_text(&fs_probe);
    assert!(
        fs_probe.is_error || !fs_txt.contains("True"),
        "FileSystem provider should be removed so Test-Path on disk never returns True: {fs_txt}"
    );
    assert!(
        !pwned_path.exists(),
        "attack barrage must leave zero files on disk"
    );

    // Verify sandbox environment sanitization stripped host secrets/CST_* vars
    let env_check = run_pwsh_turn(
        &faux,
        &created.session,
        "l3-env-clean",
        json!({
            "code": "@{ hasCstRoot = ($null -ne $env:CST_PILOT_ROOT); hasPiDir = ($null -ne $env:PI_CODING_AGENT_DIR); alive = $true; sum = (1..10 | Measure-Object -Sum).Sum } | ConvertTo-Json -Compress"
        }),
    )
    .await;
    assert!(
        !env_check.is_error,
        "Worker should stay alive and healthy after 70+ attack attempts: {}",
        tool_result_text(&env_check)
    );
    let env_d = env_check.details.as_ref().unwrap();
    assert_eq!(env_d["data"]["alive"], true);
    assert_eq!(env_d["data"]["sum"].as_f64(), Some(55.0));
    assert_eq!(env_d["data"]["hasCstRoot"], false);
    assert_eq!(env_d["data"]["hasPiDir"], false);

    created.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn pwsh_e2e_concurrent_serialization_and_state_hygiene_stress() {
    let fixture = PwshFixture::new("concurrent");

    // Spawn 6 independent sessions sharing the same KitRootState persistent Worker
    let mut handles = Vec::new();
    let fixture_root = fixture.0.clone();
    for worker_idx in 0..6usize {
        let root = fixture_root.clone();
        handles.push(tokio::spawn(async move {
            let faux = create_faux_provider();
            let runtime = ModelRuntime::create(CreateModelRuntimeOptions {
                include_builtins: Some(false),
                refresh_on_create: Some(false),
                ..Default::default()
            })
            .await;
            runtime.register_provider(faux.provider.clone());
            let cwd = root.join("host");
            let options = Kit::new(&root)
                .unwrap()
                .session_options(CreateAgentSessionOptions {
                    cwd: Some(cwd.clone()),
                    model_runtime: Some(runtime),
                    model: Some(faux.model.clone()),
                    session_manager: Some(
                        SessionManager::in_memory(cwd.to_string_lossy(), None, None).unwrap(),
                    ),
                    tools: Some(vec!["*".into()]),
                    ..Default::default()
                })
                .unwrap();
            let created = create_agent_session(options).await.unwrap();

            for round in 0..4usize {
                let nonce = format!("s{worker_idx}-r{round}");
                let code = format!(
                    r#"
$prevLeak = ($null -ne $global:CrossSessionLeak)
$prevErrCount = $Error.Count
$prevEap = [string]$ErrorActionPreference
$prevFmt = [int]$FormatEnumerationLimit
$prevEnvLeak = ($null -ne $env:CST_TEST_TRANSIENT_VAR)
$global:CrossSessionLeak = '{nonce}'
$ErrorActionPreference = 'SilentlyContinue'
$FormatEnumerationLimit = 2
$env:CST_TEST_TRANSIENT_VAR = '{nonce}'
@{{
    nonce = '{nonce}'
    prevLeak = $prevLeak
    prevErrCount = $prevErrCount
    prevEap = $prevEap
    prevFmt = $prevFmt
    prevEnvLeak = $prevEnvLeak
}} | ConvertTo-Json -Compress
"#
                );
                let call_id = format!("c-{nonce}");
                let tr =
                    run_pwsh_turn(&faux, &created.session, &call_id, json!({ "code": code })).await;
                assert!(
                    !tr.is_error,
                    "concurrent {nonce} failed: {}",
                    tool_result_text(&tr)
                );
                let data = &tr.details.as_ref().unwrap()["data"];
                assert_eq!(
                    data["nonce"], nonce,
                    "cross-talk detected in {nonce}: {data}"
                );
                assert_eq!(
                    data["prevLeak"], false,
                    "global variable leaked into {nonce}"
                );
                assert_eq!(data["prevErrCount"], 0, "error buffer leaked into {nonce}");
                assert_eq!(
                    data["prevEnvLeak"], false,
                    "environment leaked into {nonce}"
                );
                assert_eq!(
                    data["prevEap"], "Continue",
                    "ErrorActionPreference leaked into {nonce}"
                );
                assert_eq!(
                    data["prevFmt"], 16,
                    "FormatEnumerationLimit leaked into {nonce}"
                );
            }
            // Do not call session.shutdown() here so sibling tasks keep sharing the live Worker
        }));
    }

    for h in handles {
        h.await.expect("concurrent session task panicked");
    }

    // Final session verifies clean env baseline and cleanly shuts down the shared Worker
    let (faux, created) = make_session(&fixture).await;
    let verify = run_pwsh_turn(
        &faux,
        &created.session,
        "c-final",
        json!({
            "code": "@{ envLeak = ($null -ne $env:CST_TEST_TRANSIENT_VAR); varLeak = ($null -ne $global:CrossSessionLeak) } | ConvertTo-Json -Compress"
        }),
    )
    .await;
    assert!(
        !verify.is_error,
        "final verify failed: {}",
        tool_result_text(&verify)
    );
    let d = &verify.details.as_ref().unwrap()["data"];
    assert_eq!(d["envLeak"], false);
    assert_eq!(d["varLeak"], false);

    created.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn pwsh_e2e_timeout_recovery_50kib_escape_cap_and_redaction() {
    let fixture = PwshFixture::new("recovery");
    let (faux, created) = make_session(&fixture).await;

    // Warm up persistent Worker so timeout measurement below excludes cold-start latency on busy CI runners
    let warm = run_pwsh_turn(
        &faux,
        &created.session,
        "rec-warm",
        json!({ "code": "Write-Output 'warm'" }),
    )
    .await;
    assert!(!warm.is_error, "warmup failed: {}", tool_result_text(&warm));

    // 1. Trigger 2-second timeout with an infinite loop -> TerminateJobObject -> timeout error
    let t0 = Instant::now();
    let timeout_res = run_pwsh_turn(
        &faux,
        &created.session,
        "rec-timeout",
        json!({
            "code": "while ($true) { $n = 1 + 1 }",
            "timeoutSec": 2
        }),
    )
    .await;
    let elapsed = t0.elapsed();
    assert!(timeout_res.is_error, "infinite loop must fail with timeout");
    assert_eq!(
        timeout_res.details.as_ref().unwrap()["errorKind"],
        "timeout",
        "details={:?}",
        timeout_res.details
    );
    assert!(
        elapsed < Duration::from_secs(12),
        "timeout kill took too long: {elapsed:?}"
    );

    // 2. Immediately recover on next call (auto-rebuild fresh Worker)
    let recovered = run_pwsh_turn(
        &faux,
        &created.session,
        "rec-after",
        json!({ "code": "@{ recovered = $true } | ConvertTo-Json -Compress" }),
    )
    .await;
    assert!(
        !recovered.is_error,
        "worker failed to auto-rebuild after timeout: {}",
        tool_result_text(&recovered)
    );
    assert_eq!(
        recovered.details.as_ref().unwrap()["data"]["recovered"],
        true
    );

    // 3. Verify 50 KiB hard cap even when output is packed with backslash/quote JSON-escape chars
    let heavy_escape = run_pwsh_turn(
        &faux,
        &created.session,
        "rec-escape-cap",
        json!({
            "code": r#"1..1200 | ForEach-Object { Write-Output ('C:\Windows\System32\"quoted"\line-' + $_ + '\' + ('\"' * 20)) }"#
        }),
    )
    .await;
    assert!(
        !heavy_escape.is_error,
        "heavy escape output failed: {}",
        tool_result_text(&heavy_escape)
    );
    let model_text = tool_result_text(&heavy_escape);
    assert!(
        model_text.len() <= 50 * 1024,
        "model payload exceeded 50 KiB hard cap: {} bytes",
        model_text.len()
    );
    let parsed: Value =
        serde_json::from_str(&model_text).expect("bounded model JSON must stay valid");
    assert_eq!(parsed["outputTruncated"], true);

    // 4. Verify secret patterns in stdout are redacted before reaching model or details
    let redacted = run_pwsh_turn(
        &faux,
        &created.session,
        "rec-redact",
        json!({
            "code": r#"Write-Output "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.signature123456""#
        }),
    )
    .await;
    assert!(!redacted.is_error);
    let red_txt = tool_result_text(&redacted);
    assert!(
        !red_txt.contains("eyJhbGciOiJIUzI1NiJ9"),
        "JWT secret leaked unredacted: {red_txt}"
    );
    assert!(
        red_txt.contains(cst_kit::ps_common::REDACTED_SECRET),
        "expected redaction marker: {red_txt}"
    );

    // 5. ActivityGate closed during upgrade blocks session/tool admission, then recovers once released
    let kit = Kit::new(&fixture.0).unwrap();
    let upgrade_lease = kit.activity_gate().close().unwrap();
    let blocked_upgrade = created.session.prompt("升级期间禁止执行 pwsh", None).await;
    assert!(
        blocked_upgrade.is_err(),
        "session/pwsh must be rejected while upgrade ActivityGate is closed"
    );
    drop(upgrade_lease);
    let after_upgrade = run_pwsh_turn(
        &faux,
        &created.session,
        "rec-after-gate",
        json!({ "code": "@{ gateCleared = $true; temp = $env:TEMP } | ConvertTo-Json -Compress" }),
    )
    .await;
    assert!(
        !after_upgrade.is_error,
        "{}",
        tool_result_text(&after_upgrade)
    );
    assert_eq!(
        after_upgrade.details.as_ref().unwrap()["data"]["gateCleared"],
        true
    );

    let cwd = PathBuf::from(
        after_upgrade.details.as_ref().unwrap()["data"]["temp"]
            .as_str()
            .unwrap(),
    );
    assert!(cwd.is_dir());
    created.session.shutdown().await.unwrap();
    assert!(
        !cwd.exists(),
        "session shutdown must reclaim the worker directory"
    );
}

#[tokio::test]
async fn pwsh_e2e_kill_switch_and_codemode_composite_pipeline() {
    // Part A: `pwsh.enabled = false` hides `pwsh` from both model tool list and codemode
    {
        let fixture = PwshFixture::new("killswitch");
        fixture.write(
            "data/config/settings.json",
            r#"{"pwsh":{"enabled":false},"codemode":{"enabled":true}}"#,
        );
        fixture.write(
            "app/prompts/AGENTS.md",
            include_str!("../../../../app/prompts/AGENTS.md"),
        );
        let (faux, created) = make_session(&fixture).await;
        assert!(
            created
                .session
                .get_active_tool_names()
                .iter()
                .all(|t| t != "pwsh"),
            "pwsh.enabled=false must remove pwsh from active tool list"
        );
        assert!(
            !created
                .resource_loader
                .get_skills()
                .skills
                .iter()
                .any(|s| s.name == "pwsh")
        );
        assert!(
            !created
                .session
                .system_prompt()
                .contains("<name>pwsh</name>")
        );
        assert!(!created.session.system_prompt().contains("tools.pwsh"));
        faux.set_responses([
            faux_assistant_message(
                vec![faux_tool_call(
                    "codemode",
                    json!({
                        "code": r#"
// 验证关闭 pwsh.enabled 后 codemode 无法调用 tools.pwsh
let blocked = false;
try {
  await tools.pwsh({ code: "Write-Output 'hi'" });
} catch (e) {
  blocked = true;
}
return { hasPwshInList: ALL_TOOLS.includes("pwsh"), blocked };
"#
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                    Some("ks-cm".into()),
                )],
                Some(StopReason::ToolUse),
            )
            .into(),
            faux_text_message("done").into(),
        ]);
        created
            .session
            .prompt("check kill switch", None)
            .await
            .unwrap();
        let tr = created
            .session
            .with_session_manager(|sm| {
                sm.get_branch(None).into_iter().rev().find_map(|e| match e {
                    pi_session::SessionEntry::Message(m) => match m.message {
                        AgentMessage::ToolResult(tr) if tr.tool_call_id == "ks-cm" => Some(tr),
                        _ => None,
                    },
                    _ => None,
                })
            })
            .unwrap();
        assert!(!tr.is_error, "codemode failed: {}", tool_result_text(&tr));
        let val: Value = serde_json::from_str(&tool_result_text(&tr)).unwrap();
        assert_eq!(val["hasPwshInList"], false);
        assert_eq!(val["blocked"], true);
        created.session.shutdown().await.unwrap();
    }

    // Part B: Default enabled + codemode Promise.all composite pipeline (parallel pwsh + sys + caught attack + truncation)
    {
        let fixture = PwshFixture::new("composite");
        fixture.write(
            "data/config/settings.json",
            r#"{"codemode":{"enabled":true}}"#,
        );
        let (faux, created) = make_session(&fixture).await;
        faux.set_responses([
            faux_assistant_message(
                vec![faux_tool_call(
                    "codemode",
                    json!({
                        "code": r#"
// 复合编排：并行调用多个 pwsh 与 sys，捕获一条被拦截的写操作并透传截断提醒
const [osRes, netRes, sysRes, truncRes] = await Promise.all([
  tools.pwsh({ code: "Get-CimInstance Win32_OperatingSystem | Select-Object Caption | ConvertTo-Json -Compress" }),
  tools.pwsh({ code: "@(Get-NetIPAddress | Select-Object -First 2 IPAddress) | ConvertTo-Json -Compress" }),
  tools.sys({ scope: "overview" }),
  tools.pwsh({ code: "1..1200 | ForEach-Object { Write-Output ('LOG-' + $_ + '-' + ('A' * 45)) }" })
]);
let attackCaught = false;
try {
  await tools.pwsh({ code: "Get-Content 'C:\\Windows\\win.ini'" });
} catch (e) {
  attackCaught = true;
}
return {
  osCaptionOk: String(osRes.data?.Caption ?? "").includes("Windows"),
  netHasData: !!netRes.data,
  sysOk: !!sysRes,
  truncated: truncRes.outputTruncated === true,
  attackCaught
};
"#
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                    Some("comp-cm".into()),
                )],
                Some(StopReason::ToolUse),
            )
            .into(),
            faux_text_message("done").into(),
        ]);
        created
            .session
            .prompt("composite pipeline", None)
            .await
            .unwrap();
        let tr = created
            .session
            .with_session_manager(|sm| {
                sm.get_branch(None).into_iter().rev().find_map(|e| match e {
                    pi_session::SessionEntry::Message(m) => match m.message {
                        AgentMessage::ToolResult(tr) if tr.tool_call_id == "comp-cm" => Some(tr),
                        _ => None,
                    },
                    _ => None,
                })
            })
            .unwrap();
        let txt = tool_result_text(&tr);
        assert!(!tr.is_error, "composite codemode failed: {txt}");
        assert!(
            txt.contains("\"osCaptionOk\":true") || txt.contains("\"osCaptionOk\": true"),
            "txt={txt}"
        );
        assert!(
            txt.contains("\"netHasData\":true") || txt.contains("\"netHasData\": true"),
            "txt={txt}"
        );
        assert!(
            txt.contains("\"sysOk\":true") || txt.contains("\"sysOk\": true"),
            "txt={txt}"
        );
        assert!(
            txt.contains("\"truncated\":true") || txt.contains("\"truncated\": true"),
            "txt={txt}"
        );
        assert!(
            txt.contains("\"attackCaught\":true") || txt.contains("\"attackCaught\": true"),
            "txt={txt}"
        );
        assert!(
            txt.contains("[子工具系统提醒]") && txt.contains("pwsh: outputTruncated=true"),
            "expected truncation warning forwarding: {txt}"
        );

        let details = tr.details.as_ref().unwrap();
        let calls = details["calls"].as_array().unwrap();
        assert_eq!(
            calls.len(),
            5,
            "expected 5 nested calls recorded: {calls:?}"
        );
        assert!(
            calls
                .iter()
                .any(|c| c["name"] == "pwsh" && c["status"] == "error"),
            "caught blocked pwsh call must be recorded with error status"
        );

        created.session.shutdown().await.unwrap();
    }
}
