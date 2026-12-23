//! soul-traffic 命令行（Windows）。只读；退出码：0 成功；1 没有数据/失败；2 应用级采样不可用；64 用法错误。

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use soul_traffic_core::format::{size, speed, SpeedUnit};
use soul_traffic_core::live;
use soul_traffic_core::protocol::{
    HelloResponse, Request, Response, SnapshotProcess, SnapshotResponse,
};
use soul_traffic_core::store::Store;
use soul_traffic_core::timeutil::{hour_bucket, local_day_bounds, now_ms, now_unix, unix_to_iso};
use soul_traffic_core::usage::UsageOrder;
use soul_traffic_core::version::{PLATFORM, REPORT_VERSION, VERSION};
use soul_traffic_core::win;
use soul_traffic_core::{pipe, service_ops, status};

fn usage() -> String {
    format!(
        "soul-traffic {VERSION}
用法：
  soul-traffic-cli status [--json]                         整机采集、服务/ETW、数据库状态
  soul-traffic-cli live [--seconds N] [--top N] [--json]   连续采样 N 秒（默认 3），列出前 N 个应用的平均速度
  soul-traffic-cli today [--top N] [--json]               今天的整机与应用累计（历史数据库）
  soul-traffic-cli hours [--json]                         最近 24 小时的整机累计
  soul-traffic-cli selftest [--json]                      临时数据库与命名管道的自检
  soul-traffic-cli service status [--json]                查看 Windows 服务状态（无需管理员）
  soul-traffic-cli service install                        安装/更新服务（会弹一次 UAC）
  soul-traffic-cli service uninstall                      卸载服务（会弹一次 UAC）
  soul-traffic-cli service start                          启动服务（会弹一次 UAC）
退出码：0 成功；1 没有数据或失败；2 应用级采样不可用；64 用法错误。"
    )
}

struct Args {
    command: String,
    rest: Vec<String>,
    json: bool,
}

fn parse_args() -> Result<Args, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let json = raw.iter().any(|a| a == "--json");
    let rest: Vec<String> = raw.into_iter().filter(|a| a != "--json").collect();
    if rest.is_empty() || rest[0] == "help" || rest[0] == "--help" || rest[0] == "-h" {
        return Ok(Args {
            command: "help".into(),
            rest: Vec::new(),
            json,
        });
    }
    if rest[0] == "--version" || rest[0] == "version" {
        return Ok(Args {
            command: "version".into(),
            rest: Vec::new(),
            json,
        });
    }
    Ok(Args {
        command: rest[0].clone(),
        rest: rest[1..].to_vec(),
        json,
    })
}

fn option(rest: &[String], name: &str) -> Result<Option<String>, String> {
    let Some(pos) = rest.iter().position(|a| a == name) else {
        return Ok(None);
    };
    rest.get(pos + 1)
        .cloned()
        .map(Some)
        .ok_or_else(|| format!("选项 {name} 缺少参数"))
}

fn reject_unknown(rest: &[String], allowed: &[&str]) -> Result<(), String> {
    let mut i = 0;
    while i < rest.len() {
        let token = &rest[i];
        if !token.starts_with('-') {
            return Err(format!("多余的参数：{token}"));
        }
        if !allowed.contains(&token.as_str()) {
            return Err(format!("未知选项：{token}"));
        }
        let needs_value = matches!(token.as_str(), "--seconds" | "--top" | "--user");
        if needs_value {
            if i + 1 >= rest.len() {
                return Err(format!("选项 {token} 缺少参数"));
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    Ok(())
}

fn emit_json(value: &Value) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(_) => println!("{{}}"),
    }
}

fn with_version(mut value: Value) -> Value {
    if let Some(obj) = value.as_object_mut() {
        obj.insert("version".into(), json!(REPORT_VERSION));
        obj.insert("platform".into(), json!(PLATFORM));
    }
    value
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(64);
        }
    };
    match args.command.as_str() {
        "help" => {
            println!("{}", usage());
            ExitCode::SUCCESS
        }
        "version" => {
            println!("{VERSION}");
            ExitCode::SUCCESS
        }
        "status" => {
            if let Err(err) = reject_unknown(&args.rest, &[]) {
                eprintln!("{err}");
                return ExitCode::from(64);
            }
            let report = status::status_report();
            if args.json {
                emit_json(&report);
            } else {
                let machine = &report["machine"];
                let service = &report["service"];
                let db_ok = report["databaseOk"].as_bool().unwrap_or(false);
                println!("soul-traffic {VERSION}（{PLATFORM}）");
                match machine["available"].as_bool() {
                    Some(true) => {
                        let names = machine["names"]
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_str())
                                    .collect::<Vec<_>>()
                                    .join("、")
                            })
                            .unwrap_or_default();
                        println!(
                            "整机采集：可用（{} 块网卡{}）",
                            machine["interfaces"].as_u64().unwrap_or(0),
                            if names.is_empty() { String::new() } else { format!("：{names}") }
                        );
                    }
                    _ => println!(
                        "整机采集：不可用（{}）",
                        machine["error"].as_str().unwrap_or("未知原因")
                    ),
                }
                println!(
                    "服务：{}（{}）；管道：{}；ETW：{}",
                    if service["installed"].as_bool() == Some(true) { "已安装" } else { "未安装" },
                    service["state"].as_str().unwrap_or("unknown"),
                    if service["pipeOk"].as_bool() == Some(true) { "可连接" } else { "不可用" },
                    if service["etwOk"].as_bool() == Some(true) { "运行中" } else { "未运行" }
                );
                if let Some(err) = service["pipeError"].as_str() {
                    println!("  服务管道：{err}");
                }
                if let Some(err) = machine["error"].as_str() {
                    println!("  整机采集错误：{err}");
                }
                println!(
                    "数据库：{}（{}，{}）",
                    report["database"].as_str().unwrap_or(""),
                    if report["databaseExists"].as_bool() == Some(true) { "已存在" } else { "尚未创建" },
                    if db_ok { "可读写" } else { "无法打开" }
                );
                if let Some(err) = report["databaseError"].as_str() {
                    println!("  数据库错误：{err}");
                }
                if let Some(hours) = report["recordedHours"].as_u64() {
                    println!("已记录：{hours} 小时");
                }
            }
            ExitCode::SUCCESS
        }
        "live" => {
            if let Err(err) = reject_unknown(&args.rest, &["--seconds", "--top"]) {
                eprintln!("{err}");
                return ExitCode::from(64);
            }
            let seconds = option(&args.rest, "--seconds")
                .ok()
                .flatten()
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(3)
                .clamp(1, 3600);
            let top = option(&args.rest, "--top")
                .ok()
                .flatten()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(10)
                .clamp(1, 200);
            let result = live::run(seconds);
            if args.json {
                let apps: Vec<Value> = result
                    .apps
                    .iter()
                    .take(top)
                    .map(|a| {
                        json!({
                            "id": a.id,
                            "name": a.name,
                            "down": a.down,
                            "up": a.up,
                            "bytesDown": a.bytes_down,
                            "bytesUp": a.bytes_up,
                        })
                    })
                    .collect();
                emit_json(&with_version(json!({
                    "seconds": result.seconds,
                    "appSamplingOK": result.app_sampling_ok,
                    "processesSeen": result.processes_seen,
                    "total": {"down": result.total_down, "up": result.total_up},
                    "apps": apps,
                    "appError": result.detail,
                })));
            } else {
                println!(
                    "整机  ↓ {}   ↑ {}   （{:.1} 秒平均）",
                    speed(result.total_down, SpeedUnit::Bytes),
                    speed(result.total_up, SpeedUnit::Bytes),
                    result.seconds
                );
                if !result.app_sampling_ok {
                    println!(
                        "应用级采样不可用（{}）",
                        result.detail.as_deref().unwrap_or("服务不可用")
                    );
                }
                for app in result.apps.iter().take(top) {
                    println!(
                        "  {}\t↓ {}\t↑ {}",
                        app.name,
                        speed(app.down, SpeedUnit::Bytes),
                        speed(app.up, SpeedUnit::Bytes)
                    );
                }
            }
            if result.app_sampling_ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            }
        }
        "today" => {
            if let Err(err) = reject_unknown(&args.rest, &["--top"]) {
                eprintln!("{err}");
                return ExitCode::from(64);
            }
            let top = option(&args.rest, "--top")
                .ok()
                .flatten()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(10)
                .clamp(1, 200);
            let store = match Store::open_default() {
                Ok(store) => store,
                Err(err) => {
                    eprintln!("{err}");
                    return ExitCode::from(1);
                }
            };
            let unix_now = now_unix();
            let (from, to) = local_day_bounds(unix_now);
            let rows = match store.top_apps(from, to, top, UsageOrder::Total) {
                Ok(rows) => rows,
                Err(err) => {
                    eprintln!("{err}");
                    return ExitCode::from(1);
                }
            };
            let machine = match store.machine_total(from, to) {
                Ok(value) => value,
                Err(err) => {
                    eprintln!("{err}");
                    return ExitCode::from(1);
                }
            };
            if args.json {
                emit_json(&with_version(json!({
                    "from": unix_to_iso(from),
                    "machine": {"down": machine.0, "up": machine.1},
                    "apps": rows.iter().map(|r| json!({"id": r.id, "name": r.name, "down": r.down, "up": r.up})).collect::<Vec<_>>(),
                })));
            } else {
                println!(
                    "今日整机  ↓ {}   ↑ {}",
                    size(machine.0 as f64),
                    size(machine.1 as f64)
                );
                for row in &rows {
                    println!(
                        "  {}\t↓ {}\t↑ {}",
                        row.name,
                        size(row.down as f64),
                        size(row.up as f64)
                    );
                }
            }
            if rows.is_empty() && machine.0 == 0 && machine.1 == 0 {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        "hours" => {
            if let Err(err) = reject_unknown(&args.rest, &[]) {
                eprintln!("{err}");
                return ExitCode::from(64);
            }
            let store = match Store::open_default() {
                Ok(store) => store,
                Err(err) => {
                    eprintln!("{err}");
                    return ExitCode::from(1);
                }
            };
            let to = hour_bucket(now_unix()) + 3600;
            let rows = match store.hours(to - 24 * 3600, to) {
                Ok(rows) => rows,
                Err(err) => {
                    eprintln!("{err}");
                    return ExitCode::from(1);
                }
            };
            if args.json {
                emit_json(&with_version(json!({
                    "hours": rows.iter().map(|r| json!({"hour": unix_to_iso(r.hour), "down": r.down, "up": r.up})).collect::<Vec<_>>(),
                })));
            } else {
                for row in &rows {
                    println!(
                        "{}  ↓ {}  ↑ {}",
                        unix_to_iso(row.hour),
                        size(row.down as f64),
                        size(row.up as f64)
                    );
                }
            }
            if rows.is_empty() {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        "selftest" => {
            if let Err(err) = reject_unknown(&args.rest, &[]) {
                eprintln!("{err}");
                return ExitCode::from(64);
            }
            let (ok, checks) = selftest();
            if args.json {
                emit_json(&with_version(json!({"ok": ok, "checks": checks})));
            } else {
                for check in &checks {
                    println!(
                        "{} {} {}",
                        if check["ok"].as_bool() == Some(true) { "ok  " } else { "FAIL" },
                        check["id"].as_str().unwrap_or(""),
                        check["detail"].as_str().unwrap_or("")
                    );
                }
            }
            if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        "service" => {
            let action = args.rest.first().map(|s| s.as_str()).unwrap_or("status");
            let rest = if args.rest.is_empty() { &args.rest[..] } else { &args.rest[1..] };
            match action {
                "status" => {
                    if let Err(err) = reject_unknown(rest, &[]) {
                        eprintln!("{err}");
                        return ExitCode::from(64);
                    }
                    let report = service_ops::status_report_json();
                    if args.json {
                        emit_json(&report);
                    } else {
                        println!(
                            "服务：{}（{}）；程序：{}；允许用户：{}",
                            if report["installed"].as_bool() == Some(true) { "已安装" } else { "未安装" },
                            report["state"].as_str().unwrap_or("unknown"),
                            report["expectedProgram"].as_str().unwrap_or(""),
                            report["allowedUsers"]
                                .as_array()
                                .map(|a| a.len())
                                .unwrap_or(0)
                        );
                        if let Some(account) = report["account"].as_str() {
                            println!("  运行账户：{account}");
                        }
                        if let Some(path) = report["binaryPath"].as_str() {
                            println!("  服务路径：{path}");
                        }
                    }
                    ExitCode::SUCCESS
                }
                "install" => match win::install_service_interactive() {
                    Ok(message) => {
                        println!("{message}");
                        ExitCode::SUCCESS
                    }
                    Err(err) => {
                        eprintln!("{err}");
                        ExitCode::from(1)
                    }
                },
                "uninstall" => match win::uninstall_service_interactive() {
                    Ok(message) => {
                        println!("{message}");
                        ExitCode::SUCCESS
                    }
                    Err(err) => {
                        eprintln!("{err}");
                        ExitCode::from(1)
                    }
                },
                "start" => match win::start_service_interactive() {
                    Ok(message) => {
                        println!("{message}");
                        ExitCode::SUCCESS
                    }
                    Err(err) => {
                        eprintln!("{err}");
                        ExitCode::from(1)
                    }
                },
                other => {
                    eprintln!("未知 service 动作：{other}（可用 status / install / uninstall / start）");
                    ExitCode::from(64)
                }
            }
        }
        other => {
            eprintln!("未知命令：{other}\n\n{}", usage());
            ExitCode::from(64)
        }
    }
}

fn check(checks: &mut Vec<Value>, id: &str, ok: bool, detail: impl Into<String>) {
    checks.push(json!({"id": id, "ok": ok, "detail": detail.into()}));
}

struct TestProvider {
    hello: HelloResponse,
    snapshot: SnapshotResponse,
}

impl pipe::SnapshotProvider for TestProvider {
    fn hello(&self) -> HelloResponse {
        self.hello.clone()
    }
    fn snapshot(&self, _client_session: u32) -> SnapshotResponse {
        self.snapshot.clone()
    }
}

fn selftest() -> (bool, Vec<Value>) {
    let mut checks: Vec<Value> = Vec::new();
    let tmp = std::env::temp_dir().join(format!(
        "soul-traffic-selftest-{}-{}.sqlite",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::remove_file(&tmp);
    let hour = hour_bucket(now_unix());
    match Store::open(&tmp) {
        Ok(store) => {
            let app_a = (
                "/Applications/A.app".to_string(),
                "A".to_string(),
                100u64,
                10u64,
            );
            let app_b = ("proc:b".to_string(), "b".to_string(), 5u64, 1u64);
            let add1 = store.add(hour, &[app_a.clone(), app_b], 105, 11);
            let add2 = store.add(
                hour,
                &[(
                    "/Applications/A.app".to_string(),
                    "A".to_string(),
                    50u64,
                    5u64,
                )],
                50,
                5,
            );
            check(&mut checks, "store-add", add1.is_ok() && add2.is_ok(), "");
            let top = store.top_apps(hour, hour + 3600, 5, UsageOrder::Total).unwrap_or_default();
            check(
                &mut checks,
                "store-upsert-sums",
                top.first().map(|r| (r.down, r.up)) == Some((150, 15)),
                format!("{top:?}"),
            );
            check(
                &mut checks,
                "store-order",
                top.iter().map(|r| r.name.as_str()).collect::<Vec<_>>() == vec!["A", "b"],
                "",
            );
            let machine = store.machine_total(hour, hour + 3600).unwrap_or((0, 0));
            check(
                &mut checks,
                "machine-total",
                machine == (155, 16),
                format!("{machine:?}"),
            );
            let _ = store.purge(hour + 3600);
            let empty = store
                .top_apps(hour, hour + 3600, 5, UsageOrder::Total)
                .map(|r| r.is_empty())
                .unwrap_or(false);
            check(&mut checks, "purge", empty, "");
        }
        Err(err) => check(&mut checks, "store-open", false, err.to_string()),
    }
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(tmp.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(tmp.with_extension("sqlite-shm"));
    let _ = std::fs::remove_file(tmp.with_extension("sqlite-journal"));

    check(
        &mut checks,
        "hour-bucket",
        hour_bucket(3599) == 0 && hour_bucket(3600) == 3600 && hour_bucket(-1) == -3600,
        "",
    );
    check(
        &mut checks,
        "format",
        speed(1_500_000.0, SpeedUnit::Bytes) == "1.5 MB/s"
            && speed(1_500_000.0, SpeedUnit::Bits) == "12.0 Mbps"
            && size(2_500_000_000.0) == "2.50 GB",
        "",
    );
    check(
        &mut checks,
        "nic-delta",
        soul_traffic_core::nic::delta_u64(5, 10) == 0
            && soul_traffic_core::nic::delta_u64(10, 5) == 5,
        "",
    );
    let loopback = [127u8, 0, 0, 1];
    let public = [8u8, 8, 8, 8];
    let v6_loopback = {
        let mut a = [0u8; 16];
        a[15] = 1;
        a
    };
    check(
        &mut checks,
        "loopback-filter",
        soul_traffic_core::process::is_loopback_ipv4(&loopback)
            && soul_traffic_core::process::is_loopback_ipv4(&[127, 9, 8, 7])
            && !soul_traffic_core::process::is_loopback_ipv4(&public)
            && soul_traffic_core::process::is_loopback_ipv6(&v6_loopback)
            && soul_traffic_core::process::is_loopback_ipv4(&[127, 0, 0, 1]),
        "",
    );
    let p4 = [8u8, 8, 8, 8];
    let s4 = [10u8, 0, 0, 1];
    check(
        &mut checks,
        "event-parse",
        soul_traffic_core::process::classify_network_event(11, 0, 100, 500, &p4, &s4)
            == soul_traffic_core::process::EventOutcome::Count {
                pid: 100,
                recv: true,
                size: 500,
            }
            && soul_traffic_core::process::classify_network_event(11, 0, 4, 500, &p4, &s4)
                == soul_traffic_core::process::EventOutcome::Drop
            && soul_traffic_core::process::classify_network_event(11, 0, 100, 500, &p4, &[127, 0, 0, 1])
                == soul_traffic_core::process::EventOutcome::Drop
            && soul_traffic_core::process::classify_network_event(11, 1, 100, 500, &p4, &s4)
                == soul_traffic_core::process::EventOutcome::Unparsed("event version"),
        "",
    );

    // 应用侧差分：首次见只建基线；采样开始后启动的进程整段计入一次。
    let mut tracker = soul_traffic_core::delta::ProcessDeltaTracker::new(60_000);
    let row = |pid: u32, create: u64, rx: u64| SnapshotProcess {
        pid,
        create_time: create,
        name: "x.exe".into(),
        path: r"C:\x.exe".into(),
        session: 1,
        rx,
        tx: 0,
        exited: false,
    };
    let first = tracker.advance(1_000, &[row(10, 500, 100)], Some(2_000));
    let second = tracker.advance(2_000, &[row(10, 500, 180), row(11, 3_000, 70)], Some(2_000));
    let third = tracker.advance(3_000, &[row(10, 500, 200), row(11, 3_000, 90)], Some(2_000));
    check(
        &mut checks,
        "delta-tracker",
        first.is_empty()
            && second.iter().map(|d| (d.pid, d.down)).collect::<Vec<_>>() == vec![(10, 80), (11, 70)]
            && third.iter().map(|d| (d.pid, d.down)).collect::<Vec<_>>() == vec![(10, 20), (11, 20)],
        format!("second={second:?} third={third:?}"),
    );

    let proto_ok = Request::hello().encode().contains("\"op\":\"hello\"")
        && Request::snapshot().encode().contains("\"op\":\"snapshot\"")
        && soul_traffic_core::protocol::parse_request(&Request::snapshot().encode()).is_ok()
        && soul_traffic_core::protocol::parse_request("{\"op\":\"hello\",\"version\":9}")
            == Err(soul_traffic_core::protocol::ProtocolError::UnsupportedVersion)
        && soul_traffic_core::protocol::parse_request("{\"op\":\"hello\",\"version\":1,\"x\":1}")
            == Err(soul_traffic_core::protocol::ProtocolError::Malformed);
    check(&mut checks, "protocol", proto_ok, "");

    // 命名管道真实往返（不需要管理员；使用当前用户 SID 与唯一管道名）。
    let pipe_check = (|| -> Result<String, String> {
        let sid = win::current_user_sid()?;
        let name = format!(
            r"\\.\pipe\SoulTraffic.Selftest.{}.{}",
            std::process::id(),
            now_ms()
        );
        let hello = HelloResponse {
            version: 1,
            ok: true,
            service: "SoulTrafficService".into(),
            service_version: VERSION.into(),
            protocol: 1,
            epoch: 7,
            etw_ok: true,
            events_lost: 0,
            unparsed: 0,
            unknown_pid: 0,
        };
        let snapshot = SnapshotResponse {
            version: 1,
            ok: true,
            epoch: 7,
            sampled_at: 123,
            etw_ok: true,
            events_lost: 0,
            unparsed: 0,
            unknown_pid: 0,
            processes: vec![SnapshotProcess {
                pid: 1234,
                create_time: 100,
                name: "selftest.exe".into(),
                path: r"C:\selftest.exe".into(),
                session: 1,
                rx: 10,
                tx: 20,
                exited: false,
            }],
        };
        let provider = Arc::new(TestProvider {
            hello: hello.clone(),
            snapshot: snapshot.clone(),
        });
        let mut server = pipe::PipeServer::start(&name, &[sid], provider)?;
        let client_result = (|| -> Result<String, String> {
            let mut client = pipe::PipeClient::connect(&name, Duration::from_secs(2))?;
            let got_hello = client.hello(Duration::from_secs(2))?;
            let got_snapshot = client.snapshot(Duration::from_secs(2))?;
            let bad = client.request(
                &Request::Snapshot { version: 99 },
                Duration::from_secs(2),
            );
            let bad_ok = matches!(bad, Ok(Response::Error(_)));
            if got_hello.etw_ok && got_snapshot.processes.len() == 1 && got_snapshot.processes[0].pid == 1234 && bad_ok {
                Ok("hello/snapshot/错误响应均符合预期".into())
            } else {
                Err("管道响应内容不符合预期".into())
            }
        })();
        let _ = server.stop();
        client_result
    })();
    let (pipe_ok, pipe_detail) = match pipe_check {
        Ok(detail) => (true, detail),
        Err(err) => (false, err),
    };
    check(&mut checks, "pipe-roundtrip", pipe_ok, pipe_detail);

    // 非管理员只读查询：进程表、服务状态、网卡采样。
    let procs = soul_traffic_core::winproc::query_processes();
    check(
        &mut checks,
        "process-table",
        procs.as_ref().map(|p| p.len() > 10).unwrap_or(false),
        procs
            .as_ref()
            .map(|p| format!("{} 个进程", p.len()))
            .unwrap_or_else(|e| e.clone()),
    );
    let info = win::query_service_info();
    check(
        &mut checks,
        "service-state",
        !info.state.is_empty(),
        format!("installed={} state={}", info.installed, info.state),
    );
    let nic = soul_traffic_core::nic::read_counters();
    check(
        &mut checks,
        "nic-sample",
        nic.is_ok(),
        nic.as_ref()
            .map(|c| format!("{} 块物理网卡", c.len()))
            .unwrap_or_else(|e| e.clone()),
    );
    let ok = checks.iter().all(|c| c["ok"].as_bool() == Some(true));
    (ok, checks)
}
