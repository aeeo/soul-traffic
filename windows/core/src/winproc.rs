//! 进程表快照：`NtQuerySystemInformation(SystemProcessInformation)`。
//! 取 PID、CreateTime、ImageName、SessionId；不打开任何进程句柄。

use crate::process::ProcessInfo;

/// `\Device\HarddiskVolumeN` → `C:` 的映射；用于把内核镜像路径转成普通路径。
#[derive(Debug, Clone, Default)]
pub struct DeviceMap {
    pairs: Vec<(String, String)>,
}

impl DeviceMap {
    pub fn from_entries(entries: Vec<(String, String)>) -> Self {
        DeviceMap { pairs: entries }
    }

    pub fn to_dos(&self, nt_path: &str) -> String {
        if nt_path.is_empty() {
            return String::new();
        }
        let lower = nt_path.to_ascii_lowercase();
        for (device, drive) in &self.pairs {
            let device_lower = device.to_ascii_lowercase();
            if lower == device_lower {
                return drive.clone();
            }
            if lower.starts_with(&device_lower) && nt_path.as_bytes().get(device.len()) == Some(&b'\\') {
                return format!("{}{}", drive, &nt_path[device.len()..]);
            }
        }
        nt_path.to_string()
    }
}

pub fn file_name_of(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

#[cfg(windows)]
pub fn load_device_map() -> DeviceMap {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::QueryDosDeviceW;

    let mut pairs = Vec::new();
    let mut buffer = [0u16; 1024];
    for letter in b'A'..=b'Z' {
        let drive = format!("{}:", letter as char);
        let wide: Vec<u16> = drive.encode_utf16().chain(std::iter::once(0)).collect();
        let written = unsafe { QueryDosDeviceW(PCWSTR(wide.as_ptr()), Some(&mut buffer)) };
        if written == 0 {
            continue;
        }
        let units = written as usize;
        let target = String::from_utf16_lossy(&buffer[..units.min(buffer.len())]);
        let target = target.trim_end_matches('\0').to_string();
        if !target.is_empty() && target.starts_with(r"\Device\") {
            pairs.push((target, drive));
        }
    }
    DeviceMap::from_entries(pairs)
}

#[cfg(not(windows))]
pub fn load_device_map() -> DeviceMap {
    DeviceMap::default()
}

#[cfg(windows)]
pub fn query_processes() -> Result<Vec<ProcessInfo>, String> {
    use std::ffi::c_void;
    use windows::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;
    use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};

    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
    // 编译期确认 windows crate 结构与原生 x64 布局一致：CreateTime 在 Reserved1[24..32]，ImageName 偏移 56。
    const _: () = {
        assert!(std::mem::offset_of!(SYSTEM_PROCESS_INFORMATION, ImageName) == 56);
        assert!(std::mem::offset_of!(SYSTEM_PROCESS_INFORMATION, SessionId) == 100);
    };

    let mut size: usize = 256 * 1024;
    let mut buffer: Vec<u8>;
    loop {
        buffer = vec![0u8; size];
        let mut returned = 0u32;
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buffer.as_mut_ptr() as *mut c_void,
                size as u32,
                &mut returned,
            )
        };
        if status.0 >= 0 {
            break;
        }
        if status.0 == STATUS_INFO_LENGTH_MISMATCH {
            size = (returned as usize).max(size + 64 * 1024);
            if size > 64 * 1024 * 1024 {
                return Err("系统进程列表过大".into());
            }
            continue;
        }
        return Err(format!("NtQuerySystemInformation 失败：0x{:08X}", status.0 as u32));
    }

    let device_map = load_device_map();
    let mut out = Vec::new();
    let base = buffer.as_ptr();
    let mut offset = 0usize;
    loop {
        if offset + std::mem::size_of::<SYSTEM_PROCESS_INFORMATION>() > buffer.len() {
            break;
        }
        let info = unsafe { &*(base.add(offset) as *const SYSTEM_PROCESS_INFORMATION) };
        let pid = info.UniqueProcessId.0 as usize as u32;
        if pid >= crate::process::MIN_PID {
            let create_ft = i64::from_le_bytes(info.Reserved1[24..32].try_into().unwrap_or([0; 8]));
            let create_time_ms = crate::timeutil::filetime_to_unix_ms(create_ft);
            let nt_path = unicode_to_string(&info.ImageName);
            if !nt_path.is_empty() && create_time_ms > 0 {
                let path = device_map.to_dos(&nt_path);
                let name = file_name_of(&path);
                out.push(ProcessInfo {
                    pid,
                    create_time_ms,
                    name,
                    path,
                    session: info.SessionId,
                });
            }
        }
        let next = info.NextEntryOffset as usize;
        if next == 0 {
            break;
        }
        offset = match offset.checked_add(next) {
            Some(value) if value > offset => value,
            _ => break,
        };
    }
    Ok(out)
}

#[cfg(windows)]
fn unicode_to_string(unicode: &windows::Win32::Foundation::UNICODE_STRING) -> String {
    let length = unicode.Length as usize / 2;
    if length == 0 || unicode.Buffer.0.is_null() {
        return String::new();
    }
    let slice = unsafe { std::slice::from_raw_parts(unicode.Buffer.0, length) };
    String::from_utf16_lossy(slice)
}

#[cfg(not(windows))]
pub fn query_processes() -> Result<Vec<ProcessInfo>, String> {
    Err("进程表查询只在 Windows 上实现".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_map_and_basename() {
        let map = DeviceMap::from_entries(vec![(
            r"\Device\HarddiskVolume3".into(),
            "C:".into(),
        )]);
        assert_eq!(
            map.to_dos(r"\Device\HarddiskVolume3\Windows\System32\svchost.exe"),
            r"C:\Windows\System32\svchost.exe"
        );
        assert_eq!(
            map.to_dos(r"\Device\HarddiskVolume9\Windows\x.exe"),
            r"\Device\HarddiskVolume9\Windows\x.exe"
        );
        assert_eq!(file_name_of(r"C:\Windows\System32\svchost.exe"), "svchost.exe");
        assert_eq!(file_name_of(""), "");
    }

    #[cfg(windows)]
    #[test]
    fn process_list_is_available_without_admin() {
        let rows = query_processes().expect("NtQuerySystemInformation 应可读");
        assert!(rows.len() > 10, "rows={}", rows.len());
        assert!(rows.iter().any(|p| p.create_time_ms > 0 && !p.name.is_empty()));
        // 进程表里不应该有 PID ≤ 4
        assert!(rows.iter().all(|p| p.pid >= 5));
    }
}
