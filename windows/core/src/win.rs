//! Windows 平台辅助：当前用户 SID、管理员校验、注册表、服务状态、UAC runas、开机自启。

#![cfg(windows)]

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::Serialize;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SERVICE_DOES_NOT_EXIST,
    GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSidToSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetSecurityInfo, SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    CheckTokenMembership, CreateWellKnownSid, GetTokenInformation, LookupAccountSidW, SidTypeUser,
    TokenElevation, TokenUser, OWNER_SECURITY_INFORMATION, PSID, SID_NAME_USE, TOKEN_ELEVATION,
    TOKEN_QUERY, TOKEN_USER, WinBuiltinAdministratorsSid,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetFileInformationByHandle, WriteFile, BY_HANDLE_FILE_INFORMATION,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_MODE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE,
    REG_MULTI_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceConfigW, QueryServiceStatusEx,
    SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS,
    SERVICE_STATUS_PROCESS, QUERY_SERVICE_CONFIGW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

use crate::protocol::{HelperResult, SERVICE_NAME};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn win32_code(err: &windows::core::Error) -> u32 {
    (err.code().0 as u32) & 0xFFFF
}

fn err_text(err: &windows::core::Error) -> String {
    format!("{}（Win32 {}）", err.message(), win32_code(err))
}

pub fn is_elevated_admin() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0u32;
        let elevation_ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
        .is_ok();
        let mut admin = false;
        if elevation_ok && elevation.TokenIsElevated != 0 {
            let mut sid_buf = [0u8; 68];
            let mut sid_size = sid_buf.len() as u32;
            let sid = PSID(sid_buf.as_mut_ptr() as *mut c_void);
            let created = CreateWellKnownSid(WinBuiltinAdministratorsSid, None, Some(sid), &mut sid_size).is_ok();
            if created {
                let mut member = windows::core::BOOL(0);
                if CheckTokenMembership(None, sid, &mut member).is_ok() {
                    admin = member.as_bool();
                }
            }
        }
        let _ = CloseHandle(token);
        elevation_ok && elevation.TokenIsElevated != 0 && admin
    }
}

fn sid_to_string(sid: PSID) -> Result<String, String> {
    unsafe {
        let mut ptr = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut ptr).map_err(|e| err_text(&e))?;
        let text = ptr.to_string().unwrap_or_default();
        LocalFree(Some(HLOCAL(ptr.0 as *mut c_void)));
        Ok(text)
    }
}

pub fn current_user_sid() -> Result<String, String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(|e| err_text(&e))?;
        let result = (|| {
            let mut needed = 0u32;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
            if needed == 0 {
                return Err("无法取得当前用户令牌信息".to_string());
            }
            let mut buffer = vec![0u8; needed as usize];
            GetTokenInformation(
                token,
                TokenUser,
                Some(buffer.as_mut_ptr() as *mut c_void),
                needed,
                &mut needed,
            )
            .map_err(|e| err_text(&e))?;
            let user = &*(buffer.as_ptr() as *const TOKEN_USER);
            sid_to_string(user.User.Sid)
        })();
        let _ = CloseHandle(token);
        result
    }
}

/// 校验 SID 必须是本机/域用户账户（SidTypeUser），返回规范化字符串；拒绝组 SID 与非法字符串。
pub fn validate_user_sid(sid: &str) -> Result<String, String> {
    let trimmed = sid.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return Err("SID 为空或过长".into());
    }
    let wide_sid = wide(trimmed);
    unsafe {
        let mut psid = PSID(std::ptr::null_mut());
        ConvertStringSidToSidW(PCWSTR(wide_sid.as_ptr()), &mut psid).map_err(|_| "SID 格式不正确".to_string())?;
        let mut name = [0u16; 256];
        let mut domain = [0u16; 256];
        let mut name_len = name.len() as u32;
        let mut domain_len = domain.len() as u32;
        let mut sid_type = SID_NAME_USE(0);
        let lookup = LookupAccountSidW(
            PCWSTR::null(),
            psid,
            Some(PWSTR(name.as_mut_ptr())),
            &mut name_len,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut domain_len,
            &mut sid_type,
        );
        let result = match lookup {
            Ok(()) if sid_type == SidTypeUser => sid_to_string(psid),
            Ok(()) => Err("SID 不是用户账户".into()),
            Err(_) => Err("无法解析 SID 对应的用户账户".into()),
        };
        if !psid.0.is_null() {
            LocalFree(Some(HLOCAL(psid.0)));
        }
        result
    }
}

// MARK: 注册表

fn open_key(root: HKEY, subkey: &str) -> Result<HKEY, windows::core::Error> {
    let wide_sub = wide(subkey);
    let mut key = HKEY::default();
    unsafe {
        let rc = RegOpenKeyExW(root, PCWSTR(wide_sub.as_ptr()), None, KEY_READ, &mut key);
        if rc.0 != 0 {
            return Err(windows::core::Error::from(rc));
        }
    }
    Ok(key)
}

fn read_value_bytes(root: HKEY, subkey: &str, value: &str) -> Result<Option<(u32, Vec<u8>)>, String> {
    let key = match open_key(root, subkey) {
        Ok(key) => key,
        Err(err) => {
            if win32_code(&err) == ERROR_FILE_NOT_FOUND.0 {
                return Ok(None);
            }
            return Err(err_text(&err));
        }
    };
    let result = (|| {
        let wide_value = wide(value);
        let mut kind = REG_VALUE_TYPE(0);
        let mut size = 0u32;
        unsafe {
            let rc = RegQueryValueExW(
                key,
                PCWSTR(wide_value.as_ptr()),
                None,
                Some(&mut kind),
                None,
                Some(&mut size),
            );
            if rc.0 != 0 {
                if rc.0 == ERROR_FILE_NOT_FOUND.0 {
                    return Ok(None);
                }
                return Err(format!("读取注册表失败（Win32 {}）", rc.0));
            }
        }
        let mut data = vec![0u8; size as usize];
        unsafe {
            let rc = RegQueryValueExW(
                key,
                PCWSTR(wide_value.as_ptr()),
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut size),
            );
            if rc.0 != 0 {
                return Err(format!("读取注册表失败（Win32 {}）", rc.0));
            }
        }
        data.truncate(size as usize);
        Ok(Some((kind.0, data)))
    })();
    unsafe {
        let _ = RegCloseKey(key);
    }
    result
}

fn decode_utf16z(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_multi_sz(bytes: &[u8]) -> Vec<String> {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let mut out = Vec::new();
    let mut current: Vec<u16> = Vec::new();
    for unit in units {
        if unit == 0 {
            if current.is_empty() {
                break;
            }
            out.push(String::from_utf16_lossy(&current));
            current.clear();
        } else {
            current.push(unit);
        }
    }
    if !current.is_empty() {
        out.push(String::from_utf16_lossy(&current));
    }
    out
}

pub fn read_reg_sz(root: HKEY, subkey: &str, value: &str) -> Result<Option<String>, String> {
    Ok(read_value_bytes(root, subkey, value)?
        .filter(|(kind, _)| *kind == REG_SZ.0)
        .map(|(_, data)| decode_utf16z(&data)))
}

pub fn read_reg_dword(root: HKEY, subkey: &str, value: &str) -> Result<Option<u32>, String> {
    Ok(read_value_bytes(root, subkey, value)?
        .filter(|(kind, _)| *kind == 4)
        .and_then(|(_, data)| {
            if data.len() >= 4 {
                Some(u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
            } else {
                None
            }
        }))
}

fn write_value_bytes(
    root: HKEY,
    subkey: &str,
    value: &str,
    kind: REG_VALUE_TYPE,
    data: &[u8],
) -> Result<(), String> {
    let wide_sub = wide(subkey);
    let mut key = HKEY::default();
    unsafe {
        let rc = RegCreateKeyExW(
            root,
            PCWSTR(wide_sub.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        );
        if rc.0 != 0 {
            return Err(format!("无法打开注册表项 {subkey}（Win32 {}）", rc.0));
        }
        let wide_value = wide(value);
        let rc = RegSetValueExW(key, PCWSTR(wide_value.as_ptr()), None, kind, Some(data));
        let _ = RegCloseKey(key);
        if rc.0 != 0 {
            return Err(format!("写入注册表失败（Win32 {}）", rc.0));
        }
    }
    Ok(())
}

pub fn write_reg_sz(root: HKEY, subkey: &str, value: &str, data: &str) -> Result<(), String> {
    let units: Vec<u16> = data.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    write_value_bytes(root, subkey, value, REG_SZ, &bytes)
}

pub fn write_reg_dword(root: HKEY, subkey: &str, value: &str, data: u32) -> Result<(), String> {
    write_value_bytes(root, subkey, value, REG_VALUE_TYPE(4), &data.to_le_bytes())
}

pub fn write_reg_multi_sz(root: HKEY, subkey: &str, value: &str, values: &[String]) -> Result<(), String> {
    let mut units: Vec<u16> = Vec::new();
    for item in values {
        units.extend(item.encode_utf16());
        units.push(0);
    }
    units.push(0);
    let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    write_value_bytes(root, subkey, value, REG_MULTI_SZ, &bytes)
}

pub fn read_reg_multi_sz(root: HKEY, subkey: &str, value: &str) -> Result<Option<Vec<String>>, String> {
    Ok(read_value_bytes(root, subkey, value)?
        .filter(|(kind, _)| *kind == REG_MULTI_SZ.0)
        .map(|(_, data)| decode_multi_sz(&data)))
}

pub fn delete_reg_value(root: HKEY, subkey: &str, value: &str) -> Result<(), String> {
    let wide_sub = wide(subkey);
    unsafe {
        let mut key = HKEY::default();
        let rc = RegOpenKeyExW(root, PCWSTR(wide_sub.as_ptr()), None, KEY_WRITE, &mut key);
        if rc.0 != 0 {
            if rc.0 == ERROR_FILE_NOT_FOUND.0 {
                return Ok(());
            }
            return Err(format!("无法打开注册表项 {subkey}（Win32 {}）", rc.0));
        }
        let wide_value = wide(value);
        let rc = RegDeleteValueW(key, PCWSTR(wide_value.as_ptr()));
        let _ = RegCloseKey(key);
        if rc.0 != 0 && rc.0 != ERROR_FILE_NOT_FOUND.0 {
            return Err(format!("删除注册表值失败（Win32 {}）", rc.0));
        }
    }
    Ok(())
}

pub fn delete_reg_tree(root: HKEY, subkey: &str) -> Result<(), String> {
    let wide_sub = wide(subkey);
    unsafe {
        let rc = RegDeleteTreeW(root, PCWSTR(wide_sub.as_ptr()));
        if rc.0 != 0 && rc.0 != ERROR_FILE_NOT_FOUND.0 {
            return Err(format!("删除注册表项 {subkey} 失败（Win32 {}）", rc.0));
        }
    }
    Ok(())
}

// MARK: 服务状态

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceQueryInfo {
    pub installed: bool,
    pub state: String,
    pub running: bool,
    pub pid: Option<u32>,
    pub binary_path: Option<String>,
    pub account: Option<String>,
}

pub fn query_service_info() -> ServiceQueryInfo {
    unsafe {
        let scm = match OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) {
            Ok(h) => h,
            Err(_) => {
                return ServiceQueryInfo {
                    installed: false,
                    state: "unknown".into(),
                    running: false,
                    pid: None,
                    binary_path: None,
                    account: None,
                }
            }
        };
        let name = wide(SERVICE_NAME);
        let service = match OpenServiceW(scm, PCWSTR(name.as_ptr()), SERVICE_QUERY_STATUS) {
            Ok(h) => h,
            Err(err) => {
                let _ = CloseServiceHandle(scm);
                if win32_code(&err) == ERROR_SERVICE_DOES_NOT_EXIST.0 {
                    return ServiceQueryInfo {
                        installed: false,
                        state: "not-installed".into(),
                        running: false,
                        pid: None,
                        binary_path: None,
                        account: None,
                    };
                }
                return ServiceQueryInfo {
                    installed: false,
                    state: "unknown".into(),
                    running: false,
                    pid: None,
                    binary_path: None,
                    account: None,
                };
            }
        };
        let mut status = SERVICE_STATUS_PROCESS::default();
        let mut needed = 0u32;
        let bytes = std::slice::from_raw_parts_mut(
            &mut status as *mut SERVICE_STATUS_PROCESS as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>(),
        );
        let (state, running, pid) = match QueryServiceStatusEx(service, SC_STATUS_PROCESS_INFO, Some(bytes), &mut needed) {
            Ok(()) => {
                let code = status.dwCurrentState.0;
                let state = match code {
                    1 => "stopped",
                    2 => "start-pending",
                    3 => "stop-pending",
                    4 => "running",
                    5 => "continue-pending",
                    6 => "pause-pending",
                    7 => "paused",
                    _ => "unknown",
                };
                (state.to_string(), code == 4, (code == 4).then_some(status.dwProcessId))
            }
            Err(_) => ("unknown".to_string(), false, None),
        };
        let _ = CloseServiceHandle(service);

        // 配置查询可能被默认 DACL 拒绝，失败时保持 None。
        let name2 = wide(SERVICE_NAME);
        let mut binary_path = None;
        let mut account = None;
        if let Ok(config_service) = OpenServiceW(scm, PCWSTR(name2.as_ptr()), SERVICE_QUERY_CONFIG) {
            let mut needed_cfg = 0u32;
            let _ = QueryServiceConfigW(config_service, None, 0, &mut needed_cfg);
            if needed_cfg > 0 {
                let mut buffer = vec![0u8; needed_cfg as usize];
                let cfg_ptr = buffer.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
                if QueryServiceConfigW(config_service, Some(cfg_ptr), needed_cfg, &mut needed_cfg).is_ok() {
                    let cfg = &*cfg_ptr;
                    if !cfg.lpBinaryPathName.0.is_null() {
                        binary_path = cfg.lpBinaryPathName.to_string().ok();
                    }
                    if !cfg.lpServiceStartName.0.is_null() {
                        account = cfg.lpServiceStartName.to_string().ok();
                    }
                }
            }
            let _ = CloseServiceHandle(config_service);
        }
        let _ = CloseServiceHandle(scm);
        ServiceQueryInfo {
            installed: true,
            state,
            running,
            pid,
            binary_path,
            account,
        }
    }
}

// MARK: 安装路径

pub fn program_files_dir() -> PathBuf {
    read_reg_sz(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion",
        "ProgramFilesDir",
    )
    .ok()
    .flatten()
    .filter(|s| !s.trim().is_empty())
    .map(PathBuf::from)
    .or_else(|| std::env::var("ProgramFiles").ok().map(PathBuf::from))
    .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
}

pub fn installed_program_dir() -> PathBuf {
    program_files_dir().join(crate::protocol::PROGRAM_DIR_NAME)
}

pub fn installed_service_exe() -> PathBuf {
    installed_program_dir().join(crate::protocol::SERVICE_EXE_NAME)
}

/// 便携目录（或开发构建目录）里与当前 exe 同级的服务 helper。
pub fn sibling_service_exe() -> Result<PathBuf, String> {
    if let Ok(value) = std::env::var("SOUL_TRAFFIC_SERVICE_EXE") {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_file() {
                return Ok(path);
            }
            return Err(format!("SOUL_TRAFFIC_SERVICE_EXE 指向的文件不存在：{}", path.display()));
        }
    }
    let current = std::env::current_exe().map_err(|e| format!("无法定位当前程序：{e}"))?;
    let dir = current.parent().ok_or_else(|| "无法定位程序目录".to_string())?;
    let candidate = dir.join(crate::protocol::SERVICE_EXE_NAME);
    if candidate.is_file() {
        Ok(candidate)
    } else {
        Err(format!(
            "找不到服务程序 {}；请确认它与当前程序在同一目录（或设置 SOUL_TRAFFIC_SERVICE_EXE）",
            candidate.display()
        ))
    }
}

// MARK: UAC runas

/// 以管理员权限（UAC runas）启动 helper 并等待退出，返回退出码。GUI/CLI 自身不提权。
pub fn runas_wait(exe: &Path, args: &str) -> Result<u32, String> {
    if !exe.is_file() {
        return Err(format!("找不到要提权运行的程序：{}", exe.display()));
    }
    unsafe {
        // ShellExecuteEx 建议先初始化 COM；失败不致命。
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT(2 | 4),
        );
        let verb = wide("runas");
        let file = wide(&exe.to_string_lossy());
        let params = wide(args);
        let dir = exe
            .parent()
            .map(|p| wide(&p.to_string_lossy()))
            .unwrap_or_else(|| wide(r"C:\Windows\System32"));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            lpDirectory: PCWSTR(dir.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        if let Err(err) = ShellExecuteExW(&mut info) {
            let code = win32_code(&err);
            if code == 1223 {
                return Err("已取消管理员授权（UAC）".into());
            }
            if code == ERROR_ACCESS_DENIED.0 {
                return Err("UAC 提权被拒绝，或当前账户不是管理员".into());
            }
            return Err(format!("无法启动管理员进程：{}", err_text(&err)));
        }
        if info.hProcess.is_invalid() {
            return Err("管理员进程已启动但没有返回进程句柄".into());
        }
        WaitForSingleObject(info.hProcess, u32::MAX);
        let mut exit_code = 0u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut exit_code);
        let _ = CloseHandle(info.hProcess);
        Ok(exit_code)
    }
}

fn helper_success_fallback(action: &str) -> &'static str {
    match action {
        "install" => "服务已安装并启动",
        "uninstall" => "服务已卸载",
        "start" => "服务已启动",
        _ => "服务操作完成",
    }
}

fn helper_failure_fallback(action: &str, code: u32) -> String {
    let prefix = match action {
        "install" => "服务安装失败",
        "uninstall" => "服务卸载失败",
        "start" => "启动服务失败",
        _ => "服务操作失败",
    };
    format!("{prefix}（helper 退出码 {code}）")
}

/// helper 的 `{ok, message}` 是首要事实来源；文件缺失/不可解析时退回退出码与旧文案。
fn interpret_helper_result(action: &str, code: u32, result: Option<HelperResult>) -> Result<String, String> {
    match result {
        Some(result) if result.ok => {
            let message = result.message.trim();
            if message.is_empty() {
                Ok(helper_success_fallback(action).into())
            } else {
                Ok(message.to_string())
            }
        }
        Some(result) => {
            let message = result.message.trim();
            if message.is_empty() {
                Err(helper_failure_fallback(action, code))
            } else {
                Err(message.to_string())
            }
        }
        None => {
            if code == 0 {
                Ok(helper_success_fallback(action).into())
            } else {
                Err(helper_failure_fallback(action, code))
            }
        }
    }
}

/// 调用方创建的临时结果文件。
///
/// 安全防线：打开时 `share_mode` 只含 READ|WRITE，**不含 FILE_SHARE_DELETE**，并在整个 UAC
/// 过程持有该句柄；同用户 medium-integrity 进程无法 delete/rename 替换这个目录项（会得到
/// sharing violation）。helper 写完后，调用方也从这个已持有的句柄读回结果，不按路径重开。
/// 临时文件名随机 + create_new 只用于避免碰撞/预置，不是主要防线。
struct HelperResultFile {
    file: Option<std::fs::File>,
    path: PathBuf,
}

impl HelperResultFile {
    fn create() -> Option<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id();
        for attempt in 0..16u32 {
            let path = std::env::temp_dir().join(format!(
                "soul-traffic-helper-{pid}-{nanos}-{attempt}.json"
            ));
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
                .open(&path)
            {
                Ok(file) => {
                    return Some(HelperResultFile {
                        file: Some(file),
                        path,
                    })
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return None,
            }
        }
        None
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn read(&mut self) -> Option<HelperResult> {
        let file = self.file.as_mut()?;
        file.seek(SeekFrom::Start(0)).ok()?;
        let len = file.metadata().ok()?.len();
        if len == 0 || len > 64 * 1024 {
            return None;
        }
        let mut text = String::new();
        file.read_to_string(&mut text).ok()?;
        serde_json::from_str::<HelperResult>(&text).ok()
    }
}

impl Drop for HelperResultFile {
    fn drop(&mut self) {
        // 先关闭（释放拒绝 delete 的句柄），再按路径清理。
        drop(self.file.take());
        let _ = std::fs::remove_file(&self.path);
    }
}

/// 校验 helper 打开的结果文件句柄：普通文件、非重解析点、单硬链接、空文件、属主匹配。
///
/// 这些检查针对**已打开的句柄**（不是路径），配合调用方持有的拒绝删除共享句柄使用。
fn validate_helper_result_file(
    info: &BY_HANDLE_FILE_INFORMATION,
    owner_sid: &str,
    expected_owner_sid: &str,
) -> Result<(), String> {
    let attributes = info.dwFileAttributes;
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err("结果文件是重解析点，拒绝写入".into());
    }
    if attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        return Err("结果文件是目录，拒绝写入".into());
    }
    if info.nNumberOfLinks != 1 {
        return Err(format!(
            "结果文件硬链接数为 {}（要求 1），拒绝写入",
            info.nNumberOfLinks
        ));
    }
    if info.nFileSizeHigh != 0 || info.nFileSizeLow != 0 {
        return Err("结果文件在写入前不是空文件，拒绝写入".into());
    }
    let expected = expected_owner_sid.trim();
    if expected.is_empty() {
        return Err("缺少 --user SID，无法校验结果文件属主".into());
    }
    if !owner_sid.eq_ignore_ascii_case(expected) {
        return Err(format!(
            "结果文件属主 {} 与 --user SID {} 不一致，拒绝写入",
            owner_sid, expected
        ));
    }
    Ok(())
}

fn file_owner_sid(handle: HANDLE) -> Result<String, String> {
    unsafe {
        let mut owner = PSID(std::ptr::null_mut());
        let mut sd = windows::Win32::Security::PSECURITY_DESCRIPTOR(std::ptr::null_mut());
        let rc = GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut sd),
        );
        // 即使失败也把可能分配的安全描述符释放掉。
        let guard = OwnedSecurityDescriptor { ptr: sd };
        if rc.0 != 0 {
            return Err(format!("无法读取结果文件属主（Win32 {}）", rc.0));
        }
        if owner.0.is_null() {
            return Err("结果文件没有属主".into());
        }
        let sid = sid_to_string(owner)?;
        drop(guard);
        Ok(sid)
    }
}

/// helper 侧写结果：以 `FILE_FLAG_OPEN_REPARSE_POINT` 打开调用方已存在的文件，校验句柄属性后
/// 用同一个句柄写入；不按路径重开、不使用 `fs::write`。
pub fn write_helper_result_for_user(
    path: &Path,
    expected_owner_sid: &str,
    result: &HelperResult,
) -> Result<(), String> {
    let text = serde_json::to_string(result).map_err(|e| format!("无法序列化 helper 结果：{e}"))?;
    let expected_owner_sid = expected_owner_sid.trim();
    if expected_owner_sid.is_empty() {
        return Err("缺少 --user SID，拒绝写结果文件".into());
    }
    let wide_path = wide(&path.to_string_lossy());
    unsafe {
        let handle = CreateFileW(
            PCWSTR(wide_path.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0 | READ_CONTROL.0,
            FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0),
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(
                FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0,
            ),
            None,
        )
        .map_err(|e| format!("无法打开结果文件 {}：{}", path.display(), err_text(&e)))?;
        let outcome = (|| -> Result<(), String> {
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            GetFileInformationByHandle(handle, &mut info)
                .map_err(|e| format!("无法读取结果文件属性：{}", err_text(&e)))?;
            let owner_sid = file_owner_sid(handle)?;
            validate_helper_result_file(&info, &owner_sid, expected_owner_sid)?;
            let mut written = 0u32;
            WriteFile(handle, Some(text.as_bytes()), Some(&mut written), None)
                .map_err(|e| format!("写入结果文件失败：{}", err_text(&e)))?;
            if written as usize != text.len() {
                return Err(format!(
                    "结果文件写入不完整（{written}/{} 字节）",
                    text.len()
                ));
            }
            Ok(())
        })();
        let _ = CloseHandle(handle);
        outcome
    }
}

/// 通过 UAC 运行 helper，并把调用方创建的结果文件传给它；读不到结果时按退出码兜底。
fn run_helper_interactive(action: &str, base_args: &str) -> Result<String, String> {
    let exe = sibling_service_exe()?;
    let mut result_file = HelperResultFile::create();
    let mut args = base_args.to_string();
    if let Some(file) = &result_file {
        args.push_str(" --result-file \"");
        args.push_str(&file.path().to_string_lossy());
        args.push('"');
    }
    let code = runas_wait(&exe, &args)?;
    let result = result_file.as_mut().and_then(|file| file.read());
    interpret_helper_result(action, code, result)
}

/// 以 UAC 安装/更新服务：`soul-traffic-service.exe install --user <SID>`。
pub fn install_service_interactive() -> Result<String, String> {
    let sid = current_user_sid()?;
    run_helper_interactive("install", &format!("install --user \"{sid}\""))
}

/// 以 UAC 卸载服务：`soul-traffic-service.exe uninstall --user <SID>`。
pub fn uninstall_service_interactive() -> Result<String, String> {
    let sid = current_user_sid()?;
    run_helper_interactive("uninstall", &format!("uninstall --user \"{sid}\""))
}

pub fn start_service_interactive() -> Result<String, String> {
    let sid = current_user_sid()?;
    run_helper_interactive("start", &format!("start --user \"{sid}\""))
}

// MARK: 开机自启（仅 HKCU Run）

pub const AUTOSTART_VALUE: &str = "SoulTraffic";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub fn autostart_enabled() -> bool {
    read_reg_sz(HKEY_CURRENT_USER, RUN_KEY, AUTOSTART_VALUE)
        .ok()
        .flatten()
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

pub fn set_autostart(enabled: bool, exe: &Path) -> Result<(), String> {
    if enabled {
        let value = format!("\"{}\"", exe.display());
        write_reg_sz(HKEY_CURRENT_USER, RUN_KEY, AUTOSTART_VALUE, &value)
    } else {
        delete_reg_value(HKEY_CURRENT_USER, RUN_KEY, AUTOSTART_VALUE)
    }
}

/// 创建服务 DACL 用的 SDDL：SYSTEM/管理员完全控制、认证用户可查询状态、允许用户可查询/启停。
pub fn service_sddl(allowed_users: &[String]) -> String {
    let mut sddl = String::from("D:P(A;;0xf01ff;;;SY)(A;;0xf01ff;;;BA)(A;;0x20004;;;AU)");
    for sid in allowed_users {
        if validate_user_sid(sid).is_ok() {
            sddl.push_str(&format!("(A;;0x200b4;;;{sid})"));
        }
    }
    sddl
}

/// 管道 DACL：SYSTEM/管理员完全控制；LocalService 是服务自身，需要其创建后续管道实例；
/// 每个允许用户读写；显式拒绝 NETWORK（拒绝远程由管道标志再加一层）。
pub fn pipe_sddl(allowed_users: &[String]) -> String {
    let mut sddl = String::from("D:P(D;;0x1fffff;;;NU)(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12019f;;;LS)");
    for sid in allowed_users {
        if validate_user_sid(sid).is_ok() {
            sddl.push_str(&format!("(A;;0x12019f;;;{sid})"));
        }
    }
    sddl
}

/// 把 SDDL 转成安全描述符，返回指针与原文本；调用方负责 `free_security_descriptor`。
pub struct OwnedSecurityDescriptor {
    pub ptr: windows::Win32::Security::PSECURITY_DESCRIPTOR,
}

impl OwnedSecurityDescriptor {
    pub fn from_sddl(sddl: &str) -> Result<Self, String> {
        let wide_sddl = wide(sddl);
        let mut psd = windows::Win32::Security::PSECURITY_DESCRIPTOR(std::ptr::null_mut());
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(wide_sddl.as_ptr()),
                1,
                &mut psd,
                None,
            )
            .map_err(|e| format!("无法构造安全描述符：{}", err_text(&e)))?;
        }
        Ok(OwnedSecurityDescriptor { ptr: psd })
    }
}

impl Drop for OwnedSecurityDescriptor {
    fn drop(&mut self) {
        if !self.ptr.0.is_null() {
            unsafe {
                LocalFree(Some(HLOCAL(self.ptr.0)));
            }
        }
    }
}

/// 仅用于测试/状态：把注册表里记录的允许用户读出来。
pub fn read_allowed_users() -> Vec<String> {
    read_reg_multi_sz(HKEY_LOCAL_MACHINE, crate::protocol::REGISTRY_KEY, crate::protocol::ALLOWED_USERS_VALUE)
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub fn write_allowed_users(users: &[String]) -> Result<(), String> {
    write_reg_multi_sz(
        HKEY_LOCAL_MACHINE,
        crate::protocol::REGISTRY_KEY,
        crate::protocol::ALLOWED_USERS_VALUE,
        users,
    )
}

pub fn write_install_metadata(version: &str, protocol: u32, installed_at: &str) -> Result<(), String> {
    write_reg_sz(HKEY_LOCAL_MACHINE, crate::protocol::REGISTRY_KEY, "Version", version)?;
    write_reg_dword(HKEY_LOCAL_MACHINE, crate::protocol::REGISTRY_KEY, "Protocol", protocol)?;
    write_reg_sz(HKEY_LOCAL_MACHINE, crate::protocol::REGISTRY_KEY, "InstalledAt", installed_at)?;
    Ok(())
}

pub fn delete_registry_key() -> Result<(), String> {
    delete_reg_tree(HKEY_LOCAL_MACHINE, crate::protocol::REGISTRY_KEY)
}

/// 注册表键是否存在；用于卸载后核对残留。
pub fn registry_key_exists(root: HKEY, subkey: &str) -> Result<bool, String> {
    match open_key(root, subkey) {
        Ok(key) => {
            unsafe {
                let _ = RegCloseKey(key);
            }
            Ok(true)
        }
        Err(err) if win32_code(&err) == ERROR_FILE_NOT_FOUND.0 => Ok(false),
        Err(err) => Err(err_text(&err)),
    }
}

pub fn registry_allowed_users_raw() -> Result<Option<Vec<String>>, String> {
    read_reg_multi_sz(HKEY_LOCAL_MACHINE, crate::protocol::REGISTRY_KEY, crate::protocol::ALLOWED_USERS_VALUE)
}

pub fn registry_version() -> Option<String> {
    read_reg_sz(HKEY_LOCAL_MACHINE, crate::protocol::REGISTRY_KEY, "Version")
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;

    #[test]
    fn service_dacl_only_grants_status_and_start_to_users() {
        let sid = current_user_sid().expect("当前用户 SID");
        let sddl = service_sddl(&[sid.clone()]);
        assert!(sddl.starts_with("D:P"), "{sddl}");
        assert!(sddl.contains("(A;;0x20004;;;AU)"), "{sddl}");
        assert!(sddl.contains(&format!("(A;;0x200b4;;;{sid})")), "{sddl}");
        assert!(sddl.contains("(A;;0xf01ff;;;BA)"), "{sddl}");
        assert!(!sddl.contains("0x2;;;AU"), "不应给认证用户 SERVICE_CHANGE_CONFIG：{sddl}");
        // 非法 SID 不会被拼进 SDDL
        let bad = service_sddl(&["not-a-sid".into(), "S-1-5-32-544".into()]);
        assert!(!bad.contains("not-a-sid"), "{bad}");
        assert!(!bad.contains("S-1-5-32-544"), "组 SID 应被拒绝：{bad}");
    }

    #[test]
    fn pipe_dacl_rejects_network_and_allows_user() {
        let sid = current_user_sid().expect("当前用户 SID");
        let sddl = pipe_sddl(&[sid.clone()]);
        assert!(sddl.starts_with("D:P"), "{sddl}");
        assert!(sddl.contains("(D;;0x1fffff;;;NU)"), "{sddl}");
        assert!(sddl.contains("(A;;GA;;;SY)"), "{sddl}");
        assert!(
            sddl.contains("(A;;0x12019f;;;LS)"),
            "LocalService 需要创建后续管道实例（启动 4 个实例）：{sddl}"
        );
        assert!(!sddl.contains("(A;;GA;;;LS)"), "LocalService 不需要完全控制：{sddl}");
        assert!(sddl.contains(&format!("(A;;0x12019f;;;{sid})")), "{sddl}");
        // 管道安全描述符必须能真正构造出来
        OwnedSecurityDescriptor::from_sddl(&sddl).expect("管道 SDDL 应可解析");
    }

    #[test]
    fn elevated_check_and_service_query_do_not_panic() {
        // 非管理员下应返回 false；管理员下 true。只要求不 panic 且服务状态可读。
        let _ = is_elevated_admin();
        let info = query_service_info();
        assert!(!info.state.is_empty());
        assert!(info.installed || info.state == "not-installed" || info.state == "unknown");
    }

    #[test]
    fn helper_result_messages_drive_caller_outcomes() {
        // 多用户卸载：helper 的“仍有 N 个允许用户”必须原样回传，不能显示成服务已卸载。
        let multi = HelperResult {
            ok: true,
            message: "已移除当前用户，仍有 2 个允许用户；服务已重启".into(),
        };
        let shown = interpret_helper_result("uninstall", 0, Some(multi.clone())).expect("应成功");
        assert_eq!(shown, multi.message);
        assert_ne!(shown, "服务已卸载");
        assert!(shown.contains("仍有 2 个允许用户"), "{shown}");

        // 失败原因透传（退出码仍由调用方以 Err 表达）。
        let failure = HelperResult {
            ok: false,
            message: "停止服务失败，未继续卸载：停止超时".into(),
        };
        let err = interpret_helper_result("uninstall", 1, Some(failure.clone())).expect_err("应失败");
        assert_eq!(err, failure.message);

        // 结果文件缺失：退回原有成功/失败文案与退出码。
        assert_eq!(
            interpret_helper_result("install", 0, None).unwrap(),
            "服务已安装并启动"
        );
        assert_eq!(interpret_helper_result("uninstall", 0, None).unwrap(), "服务已卸载");
        assert_eq!(interpret_helper_result("start", 0, None).unwrap(), "服务已启动");
        assert_eq!(
            interpret_helper_result("install", 5, None).unwrap_err(),
            "服务安装失败（helper 退出码 5）"
        );
        assert_eq!(
            interpret_helper_result("uninstall", 1, None).unwrap_err(),
            "服务卸载失败（helper 退出码 1）"
        );
        assert_eq!(
            interpret_helper_result("start", 3, None).unwrap_err(),
            "启动服务失败（helper 退出码 3）"
        );

        // 结构正确但 message 为空：仍按 ok/退出码决定成功或失败。
        assert_eq!(
            interpret_helper_result(
                "start",
                0,
                Some(HelperResult { ok: true, message: "  ".into() })
            )
            .unwrap(),
            "服务已启动"
        );
        assert_eq!(
            interpret_helper_result(
                "install",
                7,
                Some(HelperResult { ok: false, message: "".into() })
            )
            .unwrap_err(),
            "服务安装失败（helper 退出码 7）"
        );
    }

    fn valid_result_file_info() -> BY_HANDLE_FILE_INFORMATION {
        BY_HANDLE_FILE_INFORMATION {
            dwFileAttributes: 0,
            nNumberOfLinks: 1,
            ..Default::default()
        }
    }

    #[test]
    fn helper_result_file_secure_roundtrip_and_caller_hold() {
        let mut file = HelperResultFile::create().expect("应能创建临时结果文件");
        let path = file.path().to_path_buf();
        // GitHub 的 Windows runner 默认提权，文件属主会是 BUILTIN\Administrators，
        // 不一定是 current_user_sid()。产品里的 GUI/CLI 应始终以普通用户启动；
        // 这个低层往返测试只验证 helper 接受调用方结果文件的实际属主。
        let sid = {
            let handle = file
                .file
                .as_ref()
                .expect("结果文件句柄")
                .as_raw_handle();
            file_owner_sid(HANDLE(handle as _)).expect("读取结果文件属主")
        };
        assert!(path.is_file(), "调用方先创建空结果文件");
        assert_eq!(file.read(), None, "helper 未写入时按缺失处理");

        // 调用方持有不含 FILE_SHARE_DELETE 的句柄时，同用户进程不能删除或改名替换目录项。
        assert!(
            std::fs::remove_file(&path).is_err(),
            "持有拒绝 delete 共享的句柄时，不应能删除结果文件"
        );
        let renamed = path.with_extension("renamed");
        assert!(
            std::fs::rename(&path, &renamed).is_err(),
            "持有拒绝 delete 共享的句柄时，不应能改名替换结果文件"
        );
        assert!(!renamed.exists());

        // 属主不匹配（例如冒充 SYSTEM）必须拒绝，不写入。
        let wrong = write_helper_result_for_user(
            &path,
            "S-1-5-18",
            &HelperResult {
                ok: false,
                message: "伪造结果".into(),
            },
        );
        assert!(wrong.is_err(), "属主不匹配时必须拒绝写入");
        assert_eq!(file.read(), None, "拒绝写入后文件应保持为空");

        // 正确属主写入成功；调用方从同一个已持有句柄读回。
        let result = HelperResult {
            ok: true,
            message: "已移除当前用户，仍有 2 个允许用户；服务已重启".into(),
        };
        write_helper_result_for_user(&path, &sid, &result).expect("正确属主应写入");
        assert_eq!(file.read(), Some(result));

        drop(file);
        assert!(!path.exists(), "读取后必须清理临时结果文件");
    }

    #[test]
    fn helper_result_validator_rejects_reparse_links_owner_and_nonempty() {
        let sid = "S-1-5-21-1-2-3-1001";
        let mut info = valid_result_file_info();
        assert!(validate_helper_result_file(&info, sid, sid).is_ok());

        info.dwFileAttributes = FILE_ATTRIBUTE_REPARSE_POINT.0;
        assert!(
            validate_helper_result_file(&info, sid, sid)
                .unwrap_err()
                .contains("重解析点")
        );
        info.dwFileAttributes = FILE_ATTRIBUTE_DIRECTORY.0;
        assert!(
            validate_helper_result_file(&info, sid, sid)
                .unwrap_err()
                .contains("目录")
        );
        info.dwFileAttributes = 0;
        info.nNumberOfLinks = 2;
        assert!(
            validate_helper_result_file(&info, sid, sid)
                .unwrap_err()
                .contains("硬链接数")
        );
        info.nNumberOfLinks = 1;
        info.nFileSizeLow = 1;
        assert!(
            validate_helper_result_file(&info, sid, sid)
                .unwrap_err()
                .contains("不是空文件")
        );
        info.nFileSizeLow = 0;
        assert!(
            validate_helper_result_file(&info, "S-1-5-18", sid)
                .unwrap_err()
                .contains("属主")
        );
        assert!(
            validate_helper_result_file(&info, sid, "  ")
                .unwrap_err()
                .contains("缺少 --user SID")
        );
    }

    #[test]
    fn helper_result_rejects_real_hardlinked_file() {
        let sid = current_user_sid().expect("当前用户 SID");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "soul-traffic-hardlink-test-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("创建测试目录");
        let path = dir.join("result.json");
        std::fs::write(&path, b"").expect("创建空结果文件");
        let link = dir.join("other.json");
        std::fs::hard_link(&path, &link).expect("创建硬链接");

        let err = write_helper_result_for_user(
            &path,
            &sid,
            &HelperResult {
                ok: true,
                message: "服务已启动".into(),
            },
        )
        .expect_err("硬链接数不为 1 时应拒绝");
        assert!(err.contains("硬链接数"), "{err}");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0, "拒绝后不应写入内容");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
