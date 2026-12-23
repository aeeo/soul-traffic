//! 服务安装/卸载/管理（高权限 helper 与 GUI/CLI 共用；GUI/CLI 只通过 UAC runas 调 helper）。

#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    ERROR_SERVICE_DOES_NOT_EXIST,
};
use windows::Win32::Security::DACL_SECURITY_INFORMATION;
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT,
};
use windows::Win32::System::Services::{
    ChangeServiceConfigW, CloseServiceHandle, ControlService, CreateServiceW, DeleteService,
    OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SetServiceObjectSecurity, StartServiceW,
    SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_CREATE_SERVICE, SC_STATUS_PROCESS_INFO,
    SERVICE_ALL_ACCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL, SERVICE_QUERY_STATUS,
    SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS_PROCESS, SERVICE_STOP,
    SERVICE_STOPPED, SERVICE_WIN32_OWN_PROCESS,
};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

use crate::etw;
use crate::protocol::{
    ETW_SESSION_NAME, SERVICE_DISPLAY_NAME, SERVICE_EXE_NAME, SERVICE_NAME,
};
use crate::timeutil::{now_unix, unix_to_iso};
use crate::version::{PROTOCOL_VERSION, VERSION};
use crate::win::{
    installed_program_dir, installed_service_exe, is_elevated_admin, read_allowed_users,
    read_reg_dword, read_reg_sz, registry_key_exists, registry_version, service_sddl,
    validate_user_sid, write_allowed_users, write_install_metadata, OwnedSecurityDescriptor,
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn code_of(err: &windows::core::Error) -> u32 {
    (err.code().0 as u32) & 0xFFFF
}

fn err_text(err: &windows::core::Error) -> String {
    format!("{}（Win32 {}）", err.message(), code_of(err))
}

const ACCOUNT_LOCALSERVICE: &str = "NT AUTHORITY\\LocalService";

fn query_state_of(service: SC_HANDLE) -> Option<u32> {
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0u32;
    unsafe {
        let bytes = std::slice::from_raw_parts_mut(
            &mut status as *mut SERVICE_STATUS_PROCESS as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>(),
        );
        QueryServiceStatusEx(service, SC_STATUS_PROCESS_INFO, Some(bytes), &mut needed).ok()?;
    }
    Some(status.dwCurrentState.0)
}

fn wait_for_state(target: u32, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        let state = {
            unsafe {
                let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
                    .map_err(|e| err_text(&e))?;
                let name = wide(SERVICE_NAME);
                let service = match OpenServiceW(scm, PCWSTR(name.as_ptr()), SERVICE_QUERY_STATUS) {
                    Ok(service) => service,
                    Err(err) => {
                        let _ = CloseServiceHandle(scm);
                        return Err(err_text(&err));
                    }
                };
                let state = query_state_of(service);
                let _ = CloseServiceHandle(service);
                let _ = CloseServiceHandle(scm);
                state
            }
        };
        match state {
            Some(value) if value == target => return Ok(()),
            Some(value) if value == SERVICE_STOPPED.0 && target == SERVICE_RUNNING.0 => {
                if Instant::now() >= deadline {
                    return Err("服务没有在超时时间内启动".into());
                }
            }
            Some(_) => {
                if Instant::now() >= deadline {
                    return Err(format!("服务状态未在超时时间内变为 {target}"));
                }
            }
            None => return Err("无法查询服务状态".into()),
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub fn stop_service(timeout: Duration) -> Result<(), String> {
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
            .map_err(|e| err_text(&e))?;
        let name = wide(SERVICE_NAME);
        let service = match OpenServiceW(
            scm,
            PCWSTR(name.as_ptr()),
            SERVICE_STOP | SERVICE_QUERY_STATUS,
        ) {
            Ok(service) => service,
            Err(err) => {
                let _ = CloseServiceHandle(scm);
                let code = code_of(&err);
                if code == ERROR_SERVICE_DOES_NOT_EXIST.0 {
                    return Ok(());
                }
                return Err(format!("无法打开服务：{}", err_text(&err)));
            }
        };
        let mut status = windows::Win32::System::Services::SERVICE_STATUS::default();
        // 注意：ControlService 的第二个参数是控制码 SERVICE_CONTROL_STOP(=1)，
        // 不是 OpenService 用的访问掩码 SERVICE_STOP(=0x20)。
        match ControlService(service, SERVICE_CONTROL_STOP, &mut status) {
            Ok(()) => {}
            Err(err) => {
                if code_of(&err) != 1062 {
                    // 1062 ERROR_SERVICE_NOT_ACTIVE
                    let _ = CloseServiceHandle(service);
                    let _ = CloseServiceHandle(scm);
                    return Err(format!("停止服务失败：{}", err_text(&err)));
                }
            }
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if query_state_of(service) == Some(SERVICE_STOPPED.0) {
                let _ = CloseServiceHandle(service);
                let _ = CloseServiceHandle(scm);
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        let _ = CloseServiceHandle(service);
        let _ = CloseServiceHandle(scm);
        Err("服务没有在超时时间内停止".into())
    }
}

pub fn start_service() -> Result<(), String> {
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
            .map_err(|e| err_text(&e))?;
        let name = wide(SERVICE_NAME);
        let service = OpenServiceW(scm, PCWSTR(name.as_ptr()), SERVICE_START | SERVICE_QUERY_STATUS)
            .map_err(|e| err_text(&e))?;
        if let Err(err) = StartServiceW(service, None) {
            if code_of(&err) != 1056 {
                // ERROR_SERVICE_ALREADY_RUNNING
                let _ = CloseServiceHandle(service);
                let _ = CloseServiceHandle(scm);
                return Err(format!("启动服务失败：{}", err_text(&err)));
            }
        }
        let _ = CloseServiceHandle(service);
        let _ = CloseServiceHandle(scm);
    }
    wait_for_state(SERVICE_RUNNING.0, Duration::from_secs(10))
}

fn delete_service() -> Result<(), String> {
    unsafe {
        let scm = OpenSCManagerW(
            PCWSTR::null(),
            PCWSTR::null(),
            SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE,
        )
        .map_err(|e| err_text(&e))?;
        let name = wide(SERVICE_NAME);
        let service = match OpenServiceW(scm, PCWSTR(name.as_ptr()), SERVICE_ALL_ACCESS) {
            Ok(service) => service,
            Err(err) => {
                let _ = CloseServiceHandle(scm);
                let code = code_of(&err);
                if code == ERROR_SERVICE_DOES_NOT_EXIST.0 {
                    return Ok(());
                }
                return Err(format!("无法打开服务：{}", err_text(&err)));
            }
        };
        let result = DeleteService(service);
        let _ = CloseServiceHandle(service);
        let _ = CloseServiceHandle(scm);
        result.map_err(|e| format!("删除服务失败：{}", err_text(&e)))
    }
}

fn create_or_update_service(binary_path: &str, users: &[String]) -> Result<(), String> {
    unsafe {
        let scm = OpenSCManagerW(
            PCWSTR::null(),
            PCWSTR::null(),
            SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE,
        )
        .map_err(|e| format!("无法打开服务管理器：{}", err_text(&e)))?;
        let name = wide(SERVICE_NAME);
        let display = wide(SERVICE_DISPLAY_NAME);
        let bin = wide(binary_path);
        let account = wide(ACCOUNT_LOCALSERVICE);
        let service = match OpenServiceW(scm, PCWSTR(name.as_ptr()), SERVICE_ALL_ACCESS) {
            Ok(service) => {
                if let Err(err) = ChangeServiceConfigW(
                    service,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    PCWSTR(bin.as_ptr()),
                    PCWSTR::null(),
                    None,
                    PCWSTR::null(),
                    PCWSTR(account.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR(display.as_ptr()),
                ) {
                    let _ = CloseServiceHandle(service);
                    let _ = CloseServiceHandle(scm);
                    return Err(format!("更新服务配置失败：{}", err_text(&err)));
                }
                service
            }
            Err(err) if code_of(&err) == ERROR_SERVICE_DOES_NOT_EXIST.0 => {
                let created = CreateServiceW(
                    scm,
                    PCWSTR(name.as_ptr()),
                    PCWSTR(display.as_ptr()),
                    SERVICE_ALL_ACCESS,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    PCWSTR(bin.as_ptr()),
                    PCWSTR::null(),
                    None,
                    PCWSTR::null(),
                    PCWSTR(account.as_ptr()),
                    PCWSTR::null(),
                );
                match created {
                    Ok(service) => service,
                    Err(err) => {
                        let _ = CloseServiceHandle(scm);
                        return Err(format!("创建服务失败：{}", err_text(&err)));
                    }
                }
            }
            Err(err) => {
                let _ = CloseServiceHandle(scm);
                return Err(format!("无法打开服务：{}", err_text(&err)));
            }
        };
        let sddl = service_sddl(users);
        let result = (|| -> Result<(), String> {
            let sd = OwnedSecurityDescriptor::from_sddl(&sddl)?;
            SetServiceObjectSecurity(service, DACL_SECURITY_INFORMATION, sd.ptr)
                .map_err(|e| format!("设置服务 DACL 失败：{}", err_text(&e)))
        })();
        let _ = CloseServiceHandle(service);
        let _ = CloseServiceHandle(scm);
        result
    }
}

fn ensure_program_dir(dir: &Path) -> Result<(), String> {
    if let Ok(meta) = std::fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!("{} 不是普通目录（可能是重解析点），拒绝安装", dir.display()));
        }
    } else {
        std::fs::create_dir_all(dir).map_err(|e| format!("无法创建 {}：{e}", dir.display()))?;
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn copy_service_exe(source: &Path, target: &Path) -> Result<(), String> {
    if same_file(source, target) {
        return Ok(());
    }
    if let Ok(meta) = std::fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            return Err(format!("{} 是链接，拒绝覆盖", target.display()));
        }
    }
    let bytes = std::fs::read(source).map_err(|e| format!("无法读取服务程序自身：{e}"))?;
    if bytes.len() > 64 * 1024 * 1024 {
        return Err("服务程序异常大，拒绝安装".into());
    }
    let temp = target.with_extension("exe.new");
    std::fs::write(&temp, &bytes).map_err(|e| format!("无法写入 {}：{e}", temp.display()))?;
    let read_back = std::fs::read(&temp).map_err(|e| format!("无法校验新服务程序：{e}"))?;
    if read_back != bytes {
        let _ = std::fs::remove_file(&temp);
        return Err("写入的服务程序校验不一致".into());
    }
    if std::fs::rename(&temp, target).is_err() {
        let _ = std::fs::remove_file(target);
        std::fs::rename(&temp, target).map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            format!("无法替换 {}：{e}", target.display())
        })?;
    }
    Ok(())
}

/// 删除单个文件；被占用时尝试安排重启后删除。返回是否已安排重启后删除。
fn remove_file_or_schedule(path: &Path) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    if !path.is_file() {
        return Err(format!("{} 不是普通文件，拒绝清理", path.display()));
    }
    match std::fs::remove_file(path) {
        Ok(()) => Ok(false),
        Err(remove_err) => {
            let wide_path = wide(&path.to_string_lossy());
            match unsafe {
                MoveFileExW(
                    PCWSTR(wide_path.as_ptr()),
                    PCWSTR::null(),
                    MOVEFILE_DELAY_UNTIL_REBOOT,
                )
            } {
                Ok(()) => Ok(true),
                Err(schedule_err) => Err(format!(
                    "无法删除 {}：{remove_err}；也无法安排重启后删除：{schedule_err}",
                    path.display()
                )),
            }
        }
    }
}

struct CleanupOutcome {
    /// 程序文件已安排重启后删除，当前仍留在磁盘上。
    deferred: bool,
}

/// 清理安装目录里的服务 exe/.new 并删除目录；有无法清理的残留时返回错误。
fn cleanup_program_files(dir: &Path) -> Result<CleanupOutcome, String> {
    let mut deferred = false;
    let exe = dir.join(SERVICE_EXE_NAME);
    let temp = dir.join(format!("{SERVICE_EXE_NAME}.new"));
    deferred |= remove_file_or_schedule(&exe)?;
    deferred |= remove_file_or_schedule(&temp)?;

    if !dir.exists() {
        return Ok(CleanupOutcome { deferred });
    }
    match std::fs::remove_dir(dir) {
        Ok(()) => Ok(CleanupOutcome { deferred: false }),
        Err(remove_err) => {
            let mut leftovers: Vec<String> = std::fs::read_dir(dir)
                .map_err(|e| format!("无法读取程序目录 {}：{e}", dir.display()))?
                .filter_map(|entry| entry.ok().map(|entry| entry.file_name().to_string_lossy().into_owned()))
                .collect();
            leftovers.sort();
            let only_expected = leftovers
                .iter()
                .all(|name| name == SERVICE_EXE_NAME || name == &format!("{SERVICE_EXE_NAME}.new"));
            if deferred && only_expected {
                Ok(CleanupOutcome { deferred: true })
            } else if leftovers.is_empty() {
                Err(format!("无法删除程序目录 {}：{remove_err}", dir.display()))
            } else {
                Err(format!(
                    "卸载后程序目录仍有残留：{}（{}；无法删除目录：{remove_err}）",
                    dir.display(),
                    leftovers.join(", ")
                ))
            }
        }
    }
}

fn current_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("无法定位服务程序：{e}"))
}

/// 高权限 helper：`install --user <SID>`。复制自身到 Program Files、配置服务与 DACL、启动服务。
pub fn install_elevated(user_sid: &str) -> Result<String, String> {
    if !is_elevated_admin() {
        return Err("安装服务需要管理员权限（请由 GUI/CLI 通过 UAC 触发）".into());
    }
    let user_sid = validate_user_sid(user_sid)?;
    let source = current_exe()?;
    let program_dir = installed_program_dir();
    let target = installed_service_exe();

    // 先停旧服务、清理残留 ETW 会话，再替换受保护目录里的 exe。
    stop_service(Duration::from_secs(6)).map_err(|e| format!("安装前无法停止旧服务：{e}"))?;
    etw::stop_session_by_name(ETW_SESSION_NAME).map_err(|code| {
        format!("安装前无法停止旧 ETW 会话 {ETW_SESSION_NAME}（Win32 {code}）")
    })?;
    ensure_program_dir(&program_dir)?;
    copy_service_exe(&source, &target)?;

    let mut users = read_allowed_users();
    users.retain(|sid| validate_user_sid(sid).is_ok());
    if !users.iter().any(|sid| sid.eq_ignore_ascii_case(&user_sid)) {
        if users.len() >= 64 {
            return Err("允许的用户已达上限（64）".into());
        }
        users.push(user_sid.clone());
    }
    write_allowed_users(&users)?;
    write_install_metadata(VERSION, PROTOCOL_VERSION, &unix_to_iso(now_unix()))?;

    let binary_path = format!("\"{}\"", target.display());
    create_or_update_service(&binary_path, &users)?;
    start_service()?;
    Ok(format!(
        "服务已安装并启动：{}（允许用户 {} 个）",
        target.display(),
        users.len()
    ))
}

/// 高权限 helper：`uninstall --user <SID>`。移除该用户；没有允许用户时删除服务、程序目录、注册表与 ETW 会话。
/// 历史数据库不动。
pub fn uninstall_elevated(user_sid: &str) -> Result<String, String> {
    if !is_elevated_admin() {
        return Err("卸载服务需要管理员权限（请由 GUI/CLI 通过 UAC 触发）".into());
    }
    let user_sid = validate_user_sid(user_sid)?;
    uninstall_with_ops(&SystemUninstallOps, &user_sid)
}

/// 通过 OpenService 核对服务是否仍注册（区分已被标记为删除但尚未消失的服务）。
fn service_present_now() -> Result<bool, String> {
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
            .map_err(|e| format!("无法打开服务管理器：{}", err_text(&e)))?;
        let name = wide(SERVICE_NAME);
        let result = match OpenServiceW(scm, PCWSTR(name.as_ptr()), SERVICE_QUERY_STATUS) {
            Ok(service) => {
                let _ = CloseServiceHandle(service);
                Ok(true)
            }
            Err(err) => {
                let code = code_of(&err);
                if code == ERROR_SERVICE_DOES_NOT_EXIST.0 {
                    Ok(false)
                } else if code == 1072 {
                    // ERROR_SERVICE_MARKED_FOR_DELETE：句柄全部关闭/重启前仍算存在。
                    Ok(true)
                } else {
                    Err(format!("无法确认服务是否已删除：{}", err_text(&err)))
                }
            }
        };
        let _ = CloseServiceHandle(scm);
        result
    }
}

trait UninstallOps {
    fn stop_service_cmd(&self) -> Result<(), String>;
    fn stop_etw_cmd(&self) -> Result<(), String>;
    fn etw_present(&self) -> bool;
    fn read_users(&self) -> Vec<String>;
    fn write_users(&self, users: &[String]) -> Result<(), String>;
    fn start_service_cmd(&self) -> Result<(), String>;
    fn delete_service_cmd(&self) -> Result<(), String>;
    fn service_present(&self) -> Result<bool, String>;
    fn delete_registry_cmd(&self) -> Result<(), String>;
    fn registry_present(&self) -> Result<bool, String>;
    fn program_dir(&self) -> PathBuf;
}

struct SystemUninstallOps;

impl UninstallOps for SystemUninstallOps {
    fn stop_service_cmd(&self) -> Result<(), String> {
        stop_service(Duration::from_secs(6))
    }

    fn stop_etw_cmd(&self) -> Result<(), String> {
        etw::stop_session_by_name(ETW_SESSION_NAME).map_err(|code| {
            format!("无法停止 ETW 会话 {ETW_SESSION_NAME}（Win32 {code}）")
        })
    }

    fn etw_present(&self) -> bool {
        etw::session_exists(ETW_SESSION_NAME)
    }

    fn read_users(&self) -> Vec<String> {
        read_allowed_users()
    }

    fn write_users(&self, users: &[String]) -> Result<(), String> {
        write_allowed_users(users)
    }

    fn start_service_cmd(&self) -> Result<(), String> {
        start_service()
    }

    fn delete_service_cmd(&self) -> Result<(), String> {
        delete_service()
    }

    fn service_present(&self) -> Result<bool, String> {
        service_present_now()
    }

    fn delete_registry_cmd(&self) -> Result<(), String> {
        crate::win::delete_registry_key()
    }

    fn registry_present(&self) -> Result<bool, String> {
        registry_key_exists(HKEY_LOCAL_MACHINE, crate::protocol::REGISTRY_KEY)
    }

    fn program_dir(&self) -> PathBuf {
        installed_program_dir()
    }
}

fn uninstall_with_ops(ops: &dyn UninstallOps, user_sid: &str) -> Result<String, String> {
    ops.stop_service_cmd()
        .map_err(|e| format!("停止服务失败，未继续卸载：{e}"))?;
    ops.stop_etw_cmd()
        .map_err(|e| format!("停止 ETW 会话失败，未继续卸载：{e}"))?;

    let mut users = ops.read_users();
    users.retain(|sid| !sid.eq_ignore_ascii_case(user_sid));
    if !users.is_empty() {
        ops.write_users(&users)
            .map_err(|e| format!("更新允许用户失败：{e}"))?;
        // 重新启动服务，让管道 DACL 按新的允许用户列表重建。
        if let Err(err) = ops.start_service_cmd() {
            return Err(format!(
                "已移除当前用户，仍有 {} 个允许用户；但服务重启失败：{err}。允许列表已更新，可重试启动服务。",
                users.len()
            ));
        }
        return Ok(format!("已移除当前用户，仍有 {} 个允许用户；服务已重启", users.len()));
    }

    ops.delete_service_cmd()
        .map_err(|e| format!("卸载中止：{e}"))?;
    let mut still_present = ops
        .service_present()
        .map_err(|e| format!("卸载后无法确认服务状态：{e}"))?;
    if still_present {
        // DeleteService 在仍有未关闭句柄时会短暂保留服务项；等一小会儿再判定残留。
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(100));
            still_present = ops
                .service_present()
                .map_err(|e| format!("卸载后无法确认服务状态：{e}"))?;
            if !still_present {
                break;
            }
        }
    }
    if still_present {
        return Err("卸载后服务仍然存在（可能仍有进程占用服务句柄；请重试或重启后再试）".into());
    }

    let cleanup = cleanup_program_files(&ops.program_dir())?;
    ops.delete_registry_cmd()
        .map_err(|e| format!("删除注册表失败：{e}"))?;
    if ops.registry_present().map_err(|e| format!("无法核对注册表清理结果：{e}"))? {
        return Err(format!(
            "卸载后注册表项仍存在：{}",
            crate::protocol::REGISTRY_KEY
        ));
    }
    if ops.etw_present() {
        return Err(format!("卸载后 ETW 会话仍存在：{ETW_SESSION_NAME}"));
    }
    if cleanup.deferred {
        Ok("服务已卸载；注册表项与 ETW 会话已清理；程序文件将在重启后删除；历史数据库保留".into())
    } else {
        Ok("服务已卸载；程序目录、注册表与 ETW 会话已清理；历史数据库保留".into())
    }
}

/// 高权限 helper：`start --user <SID>`（GUI 的「重试/启动服务」）。
pub fn start_elevated(user_sid: Option<&str>) -> Result<String, String> {
    if !is_elevated_admin() {
        return Err("启动服务需要管理员权限".into());
    }
    if let Some(sid) = user_sid {
        let sid = validate_user_sid(sid)?;
        let users = read_allowed_users();
        if !users.iter().any(|u| u.eq_ignore_ascii_case(&sid)) {
            return Err("当前用户不在服务的允许列表里，请重新安装服务".into());
        }
    }
    let info = crate::win::query_service_info();
    if !info.installed {
        return Err("服务尚未安装".into());
    }
    start_service()?;
    Ok("服务已启动".into())
}

pub fn stop_elevated() -> Result<String, String> {
    if !is_elevated_admin() {
        return Err("停止服务需要管理员权限".into());
    }
    stop_service(Duration::from_secs(6))?;
    Ok("服务已停止".into())
}

/// `soul-traffic-service.exe status [--json]` 的报告。
pub fn status_report_json() -> Value {
    let info = crate::win::query_service_info();
    let mut report = Map::new();
    report.insert("version".into(), json!(1));
    report.insert("name".into(), json!(SERVICE_NAME));
    report.insert("serviceVersion".into(), json!(VERSION));
    report.insert("installed".into(), json!(info.installed));
    report.insert("state".into(), json!(info.state));
    report.insert("running".into(), json!(info.running));
    report.insert("pid".into(), json!(info.pid));
    report.insert("binaryPath".into(), json!(info.binary_path));
    report.insert("account".into(), json!(info.account));
    report.insert("expectedProgram".into(), json!(installed_service_exe().to_string_lossy()));
    report.insert("programExists".into(), json!(installed_service_exe().is_file()));
    report.insert("allowedUsers".into(), json!(read_allowed_users()));
    report.insert("installedVersion".into(), json!(registry_version()));
    report.insert(
        "installedProtocol".into(),
        json!(read_reg_dword(HKEY_LOCAL_MACHINE, crate::protocol::REGISTRY_KEY, "Protocol").ok().flatten()),
    );
    report.insert(
        "installedAt".into(),
        json!(read_reg_sz(HKEY_LOCAL_MACHINE, crate::protocol::REGISTRY_KEY, "InstalledAt").ok().flatten()),
    );
    report.insert("etwSessionExists".into(), json!(etw::session_exists(ETW_SESSION_NAME)));
    Value::Object(report)
}

/// 供非管理员状态显示用：已安装版本。
pub fn installed_version() -> Option<String> {
    registry_version()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const USER_SID: &str = "S-1-5-21-1-2-3-1001";
    const OTHER_SID: &str = "S-1-5-21-1-2-3-1002";

    struct FakeOps {
        dir: PathBuf,
        stop: Result<(), String>,
        stop_etw: Result<(), String>,
        start: Result<(), String>,
        delete: Result<(), String>,
        delete_registry: Result<(), String>,
        users: RefCell<Vec<String>>,
        service_present: Cell<bool>,
        etw_present: Cell<bool>,
        registry_present: Cell<bool>,
        clear_service_on_delete: bool,
        clear_etw_on_stop: bool,
        clear_registry_on_delete: bool,
        calls: RefCell<Vec<&'static str>>,
    }

    impl FakeOps {
        fn new(dir: PathBuf, users: Vec<String>) -> Self {
            FakeOps {
                dir,
                stop: Ok(()),
                stop_etw: Ok(()),
                start: Ok(()),
                delete: Ok(()),
                delete_registry: Ok(()),
                users: RefCell::new(users),
                service_present: Cell::new(true),
                etw_present: Cell::new(true),
                registry_present: Cell::new(true),
                clear_service_on_delete: true,
                clear_etw_on_stop: true,
                clear_registry_on_delete: true,
                calls: RefCell::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.borrow().clone()
        }
    }

    impl UninstallOps for FakeOps {
        fn stop_service_cmd(&self) -> Result<(), String> {
            self.calls.borrow_mut().push("stop");
            self.stop.clone()
        }

        fn stop_etw_cmd(&self) -> Result<(), String> {
            self.calls.borrow_mut().push("stop_etw");
            if self.stop_etw.is_ok() && self.clear_etw_on_stop {
                self.etw_present.set(false);
            }
            self.stop_etw.clone()
        }

        fn etw_present(&self) -> bool {
            self.etw_present.get()
        }

        fn read_users(&self) -> Vec<String> {
            self.users.borrow().clone()
        }

        fn write_users(&self, users: &[String]) -> Result<(), String> {
            self.calls.borrow_mut().push("write_users");
            *self.users.borrow_mut() = users.to_vec();
            Ok(())
        }

        fn start_service_cmd(&self) -> Result<(), String> {
            self.calls.borrow_mut().push("start");
            self.start.clone()
        }

        fn delete_service_cmd(&self) -> Result<(), String> {
            self.calls.borrow_mut().push("delete");
            if self.delete.is_ok() && self.clear_service_on_delete {
                self.service_present.set(false);
            }
            self.delete.clone()
        }

        fn service_present(&self) -> Result<bool, String> {
            Ok(self.service_present.get())
        }

        fn delete_registry_cmd(&self) -> Result<(), String> {
            self.calls.borrow_mut().push("delete_registry");
            if self.delete_registry.is_ok() && self.clear_registry_on_delete {
                self.registry_present.set(false);
            }
            self.delete_registry.clone()
        }

        fn registry_present(&self) -> Result<bool, String> {
            Ok(self.registry_present.get())
        }

        fn program_dir(&self) -> PathBuf {
            self.dir.clone()
        }
    }

    fn temp_program_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "soul-traffic-uninstall-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("创建测试目录");
        std::fs::write(dir.join(SERVICE_EXE_NAME), b"exe").expect("写测试 exe");
        std::fs::write(dir.join(format!("{SERVICE_EXE_NAME}.new")), b"new").expect("写测试 .new");
        dir
    }

    fn cleanup_dir(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn uninstall_stops_etw_deletes_service_and_verifies_cleanup() {
        let dir = temp_program_dir("ok");
        let ops = FakeOps::new(dir.clone(), vec![USER_SID.into()]);
        let message = uninstall_with_ops(&ops, USER_SID).expect("卸载应成功");
        assert!(message.contains("服务已卸载"), "{message}");
        assert!(message.contains("程序目录"), "{message}");
        assert!(!message.contains("重启后"), "{message}");
        assert!(!dir.exists(), "程序目录应已删除");
        let calls = ops.calls();
        assert!(calls.contains(&"stop"), "{calls:?}");
        assert!(calls.contains(&"stop_etw"), "{calls:?}");
        assert!(calls.contains(&"delete"), "{calls:?}");
        assert!(calls.contains(&"delete_registry"), "{calls:?}");
        assert!(!ops.registry_present.get());
        cleanup_dir(&dir);
    }

    #[test]
    fn uninstall_aborts_when_stopping_service_fails() {
        let dir = temp_program_dir("stop-fail");
        let mut ops = FakeOps::new(dir.clone(), vec![USER_SID.into()]);
        ops.stop = Err("停止超时".into());
        let err = uninstall_with_ops(&ops, USER_SID).expect_err("停止失败必须返回错误");
        assert!(err.contains("停止服务失败"), "{err}");
        assert!(err.contains("停止超时"), "{err}");
        let calls = ops.calls();
        assert!(!calls.contains(&"stop_etw"), "停止失败后不应停 ETW：{calls:?}");
        assert!(!calls.contains(&"delete"), "停止失败后不应删服务：{calls:?}");
        assert!(dir.exists(), "失败时不应删除程序目录");
        cleanup_dir(&dir);
    }

    #[test]
    fn uninstall_aborts_when_stopping_etw_fails() {
        let dir = temp_program_dir("etw-stop-fail");
        let mut ops = FakeOps::new(dir.clone(), vec![USER_SID.into()]);
        ops.stop_etw = Err("ETW 拒绝访问".into());
        let err = uninstall_with_ops(&ops, USER_SID).expect_err("ETW 停止失败必须返回错误");
        assert!(err.contains("停止 ETW 会话失败"), "{err}");
        assert!(err.contains("ETW 拒绝访问"), "{err}");
        assert!(!ops.calls().contains(&"delete"), "ETW 失败后不应删除服务");
        assert!(dir.exists());
        cleanup_dir(&dir);
    }

    #[test]
    fn uninstall_aborts_when_deleting_service_fails() {
        let dir = temp_program_dir("delete-fail");
        let mut ops = FakeOps::new(dir.clone(), vec![USER_SID.into()]);
        ops.delete = Err("删除服务失败：拒绝访问".into());
        let err = uninstall_with_ops(&ops, USER_SID).expect_err("删除服务失败必须返回错误");
        assert!(err.contains("卸载中止"), "{err}");
        assert!(err.contains("删除服务失败"), "{err}");
        let calls = ops.calls();
        assert!(calls.contains(&"delete"), "{calls:?}");
        assert!(!calls.contains(&"delete_registry"), "{calls:?}");
        assert!(dir.exists());
        cleanup_dir(&dir);
    }

    #[test]
    fn uninstall_reports_program_files_residual() {
        let dir = temp_program_dir("leftover");
        std::fs::write(dir.join("leftover.txt"), b"x").expect("写残留文件");
        let ops = FakeOps::new(dir.clone(), vec![USER_SID.into()]);
        let err = uninstall_with_ops(&ops, USER_SID).expect_err("残留文件必须导致失败");
        assert!(err.contains("残留"), "{err}");
        assert!(err.contains("leftover.txt"), "{err}");
        assert!(dir.exists());
        assert!(!ops.calls().contains(&"delete_registry"), "清理失败后不应继续删注册表");
        cleanup_dir(&dir);
    }

    #[test]
    fn uninstall_reports_service_that_still_exists() {
        let dir = temp_program_dir("service-remains");
        let mut ops = FakeOps::new(dir.clone(), vec![USER_SID.into()]);
        ops.clear_service_on_delete = false;
        let err = uninstall_with_ops(&ops, USER_SID).expect_err("服务仍在时必须失败");
        assert!(err.contains("服务仍然存在"), "{err}");
        assert!(dir.exists());
        cleanup_dir(&dir);
    }

    #[test]
    fn uninstall_reports_registry_residual() {
        let dir = temp_program_dir("registry-remains");
        let mut ops = FakeOps::new(dir.clone(), vec![USER_SID.into()]);
        ops.clear_registry_on_delete = false;
        let err = uninstall_with_ops(&ops, USER_SID).expect_err("注册表仍在时必须失败");
        assert!(err.contains("注册表项仍存在"), "{err}");
        assert!(!dir.exists(), "文件清理应已完成");
        cleanup_dir(&dir);
    }

    #[test]
    fn uninstall_reports_etw_residual() {
        let dir = temp_program_dir("etw-remains");
        let mut ops = FakeOps::new(dir.clone(), vec![USER_SID.into()]);
        ops.clear_etw_on_stop = false;
        let err = uninstall_with_ops(&ops, USER_SID).expect_err("ETW 仍在时必须失败");
        assert!(err.contains("ETW 会话仍存在"), "{err}");
        cleanup_dir(&dir);
    }

    #[test]
    fn uninstall_keeps_service_when_other_users_remain() {
        let dir = temp_program_dir("other-user");
        let ops = FakeOps::new(dir.clone(), vec![USER_SID.into(), OTHER_SID.into()]);
        let message = uninstall_with_ops(&ops, USER_SID).expect("保留其他用户应成功");
        assert!(message.contains("仍有 1 个允许用户"), "{message}");
        assert_eq!(ops.users.borrow().clone(), vec![OTHER_SID.to_string()]);
        let calls = ops.calls();
        assert!(calls.contains(&"write_users"), "{calls:?}");
        assert!(calls.contains(&"start"), "{calls:?}");
        assert!(!calls.contains(&"delete"), "{calls:?}");
        assert!(dir.exists(), "还有用户时不应删程序目录");
        cleanup_dir(&dir);
    }

    #[test]
    fn uninstall_reports_restart_failure_after_removing_user() {
        let dir = temp_program_dir("restart-fail");
        let mut ops = FakeOps::new(dir.clone(), vec![USER_SID.into(), OTHER_SID.into()]);
        ops.start = Err("服务没有在超时时间内启动".into());
        let err = uninstall_with_ops(&ops, USER_SID).expect_err("重启失败必须返回错误");
        assert!(err.contains("服务重启失败"), "{err}");
        assert!(err.contains("仍有 1 个允许用户"), "{err}");
        assert!(err.contains("允许列表已更新"), "{err}");
        assert_eq!(ops.users.borrow().clone(), vec![OTHER_SID.to_string()]);
        cleanup_dir(&dir);
    }

    #[test]
    fn control_stop_uses_control_code_not_service_access_mask() {
        // ControlService 要的是控制码 1；SERVICE_STOP(0x20) 是 OpenService 的访问掩码。
        assert_eq!(SERVICE_CONTROL_STOP, 1);
        assert_eq!(SERVICE_STOP, 0x20);
        assert_ne!(SERVICE_STOP, SERVICE_CONTROL_STOP);
    }
}
