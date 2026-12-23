//! SoulTrafficService：以 `NT AUTHORITY\LocalService` 运行，订阅 ETW Kernel-Network，
//! 通过本机命名管道只读地提供会话内各进程的累计收发字节；不联网、不写历史数据库。
//!
//! 子命令（由管理员 UAC 拉起）：`install --user <SID>` / `uninstall --user <SID>` /
//! `start --user <SID>` / `stop` / `status [--json]`。无参数时由服务管理器（SCM）启动。

#![cfg(windows)]

use std::ffi::c_void;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use soul_traffic_core::etw::{EtwConsumer, EtwSink};
use soul_traffic_core::pipe::PipeServer;
use soul_traffic_core::process::EtwEvent;
use soul_traffic_core::protocol::{HelperResult, PIPE_NAME, SERVICE_NAME};
use soul_traffic_core::service_ops;
use soul_traffic_core::service_state::TrafficState;
use soul_traffic_core::timeutil::now_ms;
use soul_traffic_core::version::VERSION;
use soul_traffic_core::win;
use soul_traffic_core::winproc;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SetServiceStatus, StartServiceCtrlDispatcherW, SERVICE_ACCEPT_SHUTDOWN,
    SERVICE_ACCEPT_STOP, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_HANDLE,
    SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
};

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static STATUS_HANDLE: AtomicIsize = AtomicIsize::new(0);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn report_status(state: SERVICE_STATUS_CURRENT_STATE, controls: u32, exit_code: u32, wait_hint: u32) {
    let handle = STATUS_HANDLE.load(Ordering::SeqCst);
    if handle == 0 {
        return;
    }
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: controls,
        dwWin32ExitCode: exit_code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: wait_hint,
    };
    unsafe {
        let _ = SetServiceStatus(SERVICE_STATUS_HANDLE(handle as *mut c_void), &status);
    }
}

unsafe extern "system" fn service_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            STOP_REQUESTED.store(true, Ordering::SeqCst);
            report_status(SERVICE_STOP_PENDING, 0, 0, 2000);
            0
        }
        _ => 0,
    }
}

struct StateSink(Arc<TrafficState>);

impl EtwSink for StateSink {
    fn on_event(&self, event: EtwEvent) {
        self.0.on_etw_event(event);
    }
}

fn controller_loop(state: Arc<TrafficState>, stop: Arc<AtomicBool>) {
    let mut consumer: Option<EtwConsumer> = None;
    let mut next_etw_attempt = Instant::now();
    let mut last_process = Instant::now() - Duration::from_secs(10);
    let mut last_lost = Instant::now() - Duration::from_secs(10);

    while !stop.load(Ordering::SeqCst) {
        let now = Instant::now();
        if last_process.elapsed() >= Duration::from_secs(2) {
            match winproc::query_processes() {
                Ok(processes) => state.apply_process_snapshot(now_ms(), &processes),
                Err(err) => state.set_etw_error(Some(format!("进程表刷新失败：{err}"))),
            }
            last_process = now;
        }

        let need_start = consumer.as_ref().map(|c| !c.is_alive()).unwrap_or(true);
        if need_start && Instant::now() >= next_etw_attempt {
            if let Some(mut dead) = consumer.take() {
                dead.stop();
            }
            let sink: Arc<dyn EtwSink> = Arc::new(StateSink(state.clone()));
            match EtwConsumer::start(sink) {
                Ok(started) => {
                    state.set_etw_ok(true);
                    state.set_etw_error(None);
                    consumer = Some(started);
                }
                Err(err) => {
                    state.set_etw_ok(false);
                    state.set_etw_error(Some(err));
                    next_etw_attempt = Instant::now() + Duration::from_secs(30);
                }
            }
        }

        if let Some(active) = consumer.as_ref() {
            if last_lost.elapsed() >= Duration::from_secs(5) {
                if let Some(lost) = active.events_lost() {
                    state.set_events_lost(lost);
                }
                last_lost = Instant::now();
            }
        }

        thread::sleep(Duration::from_millis(100));
    }

    state.set_etw_ok(false);
    if let Some(mut active) = consumer.take() {
        active.stop();
    }
}

fn run_service() -> Result<(), String> {
    let epoch = now_ms();
    let state = Arc::new(TrafficState::new(epoch));
    let allowed_users = win::read_allowed_users();
    let mut pipe_server = PipeServer::start(PIPE_NAME, &allowed_users, state.clone())?;

    let controller_stop = Arc::new(AtomicBool::new(false));
    let controller_state = state.clone();
    let controller_flag = controller_stop.clone();
    let controller = thread::Builder::new()
        .name("soul-traffic-etw-controller".into())
        .spawn(move || controller_loop(controller_state, controller_flag))
        .map_err(|e| format!("无法启动 ETW 控制线程：{e}"))?;

    report_status(
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
        0,
        0,
    );

    while !STOP_REQUESTED.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(100));
    }

    report_status(SERVICE_STOP_PENDING, 0, 0, 2000);
    controller_stop.store(true, Ordering::SeqCst);
    let _ = controller.join();
    pipe_server.stop();
    Ok(())
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let name = wide(SERVICE_NAME);
    let handle = match RegisterServiceCtrlHandlerExW(
        PCWSTR(name.as_ptr()),
        Some(service_handler),
        None,
    ) {
        Ok(handle) => handle,
        Err(_) => return,
    };
    STATUS_HANDLE.store(handle.0 as isize, Ordering::SeqCst);
    STOP_REQUESTED.store(false, Ordering::SeqCst);
    report_status(SERVICE_START_PENDING, 0, 0, 5000);
    match run_service() {
        Ok(()) => report_status(SERVICE_STOPPED, 0, 0, 0),
        Err(err) => {
            eprintln!("[soul-traffic-service] {err}");
            report_status(SERVICE_STOPPED, 0, 1, 0);
        }
    }
}

fn run_as_service() {
    let name = wide(SERVICE_NAME);
    let mut table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name.as_ptr() as *mut u16),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    let result = unsafe { StartServiceCtrlDispatcherW(table.as_mut_ptr()) };
    if result.is_err() {
        eprintln!("soul-traffic-service：无参数时只能由 Windows 服务管理器启动。");
        eprintln!("安装/卸载/查看状态请使用：soul-traffic-cli service install | uninstall | status");
        std::process::exit(1);
    }
}

fn service_usage() -> String {
    format!(
        "soul-traffic-service {VERSION}
（由管理员 UAC 拉起）
  install --user <SID>     复制到 Program Files、创建/更新服务并启动
  uninstall --user <SID>   移除用户；没有允许用户时停止并删除服务与程序
  start --user <SID>       启动服务
  stop                     停止服务
  status [--json]          查看服务状态
无参数：由 Windows 服务管理器（SCM）启动。"
    )
}

fn option(args: &[String], name: &str) -> Option<String> {
    let pos = args.iter().position(|a| a == name)?;
    args.get(pos + 1).cloned()
}

/// 把命令结果安全写到调用方创建的临时文件（无论成功/失败）；写失败不影响退出码。
///
/// 结果文件只对 `install/uninstall/start` 等带 `--user <SID>` 的命令写入：helper 以
/// `FILE_FLAG_OPEN_REPARSE_POINT` 打开已存在文件，校验非重解析点/单硬链接/空文件/属主为
/// `--user` SID 后用同一句柄写入。调用方在 UAC 期间持有拒绝 delete 共享的句柄，无法被替换。
fn write_result(
    result_file: Option<&str>,
    user_sid: Option<&str>,
    result: &Result<String, String>,
) {
    let (Some(path), Some(user_sid)) = (result_file, user_sid) else {
        return;
    };
    let payload = match result {
        Ok(message) => HelperResult {
            ok: true,
            message: message.clone(),
        },
        Err(message) => HelperResult {
            ok: false,
            message: message.clone(),
        },
    };
    if let Err(err) =
        win::write_helper_result_for_user(std::path::Path::new(path), user_sid, &payload)
    {
        eprintln!("无法写结果文件：{err}");
    }
}

fn finish(
    result_file: Option<&str>,
    user_sid: Option<&str>,
    result: Result<String, String>,
) -> ExitCode {
    write_result(result_file, user_sid, &result);
    match result {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(1)
        }
    }
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.is_empty() {
        run_as_service();
        return ExitCode::SUCCESS;
    }
    let json = raw.iter().any(|a| a == "--json");
    let result_file = option(&raw, "--result-file");
    let mut args: Vec<String> = Vec::new();
    let mut skip_next = false;
    for arg in raw {
        if arg == "--json" {
            continue;
        }
        if arg == "--result-file" {
            skip_next = true;
            continue;
        }
        if skip_next {
            skip_next = false;
            continue;
        }
        args.push(arg);
    }
    if args.is_empty() {
        eprintln!("缺少命令\n\n{}", service_usage());
        return ExitCode::from(64);
    }
    let user_sid = option(&args, "--user");
    match args[0].as_str() {
        "install" => finish(
            result_file.as_deref(),
            user_sid.as_deref(),
            match &user_sid {
                Some(sid) => service_ops::install_elevated(sid),
                None => Err("install 需要 --user <SID>".into()),
            },
        ),
        "uninstall" => finish(
            result_file.as_deref(),
            user_sid.as_deref(),
            match &user_sid {
                Some(sid) => service_ops::uninstall_elevated(sid),
                None => Err("uninstall 需要 --user <SID>".into()),
            },
        ),
        "start" => finish(
            result_file.as_deref(),
            user_sid.as_deref(),
            service_ops::start_elevated(user_sid.as_deref()),
        ),
        "stop" => finish(result_file.as_deref(), None, service_ops::stop_elevated()),
        "status" => {
            let report = service_ops::status_report_json();
            if json {
                match serde_json::to_string_pretty(&report) {
                    Ok(text) => println!("{text}"),
                    Err(_) => println!("{{}}"),
                }
            } else {
                println!(
                    "服务：{}（{}）",
                    if report["installed"].as_bool() == Some(true) { "已安装" } else { "未安装" },
                    report["state"].as_str().unwrap_or("unknown")
                );
                println!("程序：{}", report["expectedProgram"].as_str().unwrap_or(""));
                if let Some(account) = report["account"].as_str() {
                    println!("账户：{account}");
                }
                if let Some(path) = report["binaryPath"].as_str() {
                    println!("服务路径：{path}");
                }
                println!(
                    "允许用户：{}",
                    report["allowedUsers"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(", "))
                        .unwrap_or_default()
                );
            }
            ExitCode::SUCCESS
        }
        "version" | "--version" => {
            println!("{VERSION}");
            ExitCode::SUCCESS
        }
        "help" | "--help" | "-h" => {
            println!("{}", service_usage());
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("未知命令：{other}\n\n{}", service_usage());
            ExitCode::from(64)
        }
    }
}
