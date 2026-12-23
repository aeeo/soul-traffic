//! 整机网速：Windows `GetIfTable2` 的物理网卡 64 位累计计数，按网卡分别差分后累加。
//! 适配器重置/计数回退只更新基线，不记负数。

use std::collections::{HashMap, HashSet};

pub struct NicCounter {
    pub key: String,
    pub alias: String,
    pub description: String,
    pub in_octets: u64,
    pub out_octets: u64,
}

/// 只用于纯逻辑判断的网卡属性。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceMeta {
    pub hardware: bool,
    pub filter: bool,
    pub oper_up: bool,
    pub interface_type: u32,
}

pub const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
pub const IF_TYPE_TUNNEL: u32 = 131;

/// 只统计物理网卡：HardwareInterface、非 Filter、非 Loopback/Tunnel、OperStatus=Up。
pub fn should_count(meta: &InterfaceMeta) -> bool {
    meta.hardware
        && !meta.filter
        && meta.oper_up
        && meta.interface_type != 0
        && meta.interface_type != IF_TYPE_SOFTWARE_LOOPBACK
        && meta.interface_type != IF_TYPE_TUNNEL
}

/// 64 位回退：计数回退（重置/重插）返回 0，当作新基线。
pub fn delta_u64(current: u64, previous: u64) -> u64 {
    current.saturating_sub(previous)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NicSample {
    /// 距上次采样的下载增量（字节）。
    pub down: u64,
    /// 距上次采样的上传增量（字节）。
    pub up: u64,
    /// 本次参与统计的网卡数。
    pub interfaces: usize,
    /// 首次采样（只建基线）为 true。
    pub baseline_only: bool,
}

#[derive(Debug, Default)]
pub struct NicMeter {
    last: HashMap<String, (u64, u64)>,
    last_names: Vec<String>,
}

impl NicMeter {
    pub fn new() -> Self {
        Self::default()
    }

    /// 采样一次；`_elapsed_secs` 目前只用于未来限速判断，64 位计数不需要回绕换算。
    pub fn sample(&mut self, _elapsed_secs: f64) -> Result<NicSample, String> {
        let counters = read_counters()?;
        let baseline_only = self.last.is_empty();
        let mut down = 0u64;
        let mut up = 0u64;
        let mut seen = HashSet::new();
        for c in &counters {
            seen.insert(c.key.clone());
            if let Some((prev_in, prev_out)) = self.last.get(&c.key) {
                down = down.saturating_add(delta_u64(c.in_octets, *prev_in));
                up = up.saturating_add(delta_u64(c.out_octets, *prev_out));
            }
            self.last.insert(c.key.clone(), (c.in_octets, c.out_octets));
        }
        // 消失的网卡（拔掉/禁用）移除基线，重新出现时重新建基线而不是拿旧值相减。
        self.last.retain(|key, _| seen.contains(key));
        let interfaces = counters.len();
        self.last_names = counters.into_iter().map(|c| c.alias).collect();
        Ok(NicSample {
            down,
            up,
            interfaces,
            baseline_only,
        })
    }

    pub fn interface_names(&self) -> &[String] {
        &self.last_names
    }
}

#[cfg(windows)]
pub fn read_counters() -> Result<Vec<NicCounter>, String> {
    use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_ROW2, MIB_IF_TABLE2};
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;

    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        let rc = GetIfTable2(&mut table);
        if rc.0 != 0 {
            return Err(format!("GetIfTable2 失败：Win32 错误 {}", rc.0));
        }
        if table.is_null() {
            return Err("GetIfTable2 返回空表".into());
        }
        let count = (*table).NumEntries as usize;
        let first = std::ptr::addr_of!((*table).Table) as *const MIB_IF_ROW2;
        let rows = std::slice::from_raw_parts(first, count);
        let mut out = Vec::new();
        for row in rows {
            let flags = row.InterfaceAndOperStatusFlags._bitfield;
            let meta = InterfaceMeta {
                hardware: flags & 0x01 != 0,
                filter: flags & 0x02 != 0,
                oper_up: row.OperStatus == IfOperStatusUp,
                interface_type: row.Type,
            };
            if !should_count(&meta) {
                continue;
            }
            out.push(NicCounter {
                key: format!("{:?}", row.InterfaceGuid),
                alias: wide_to_string(&row.Alias),
                description: wide_to_string(&row.Description),
                in_octets: row.InOctets,
                out_octets: row.OutOctets,
            });
        }
        FreeMibTable(table as *const core::ffi::c_void);
        Ok(out)
    }
}

#[cfg(windows)]
fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(not(windows))]
pub fn read_counters() -> Result<Vec<NicCounter>, String> {
    Err("整机网卡采集只在 Windows 上实现".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_interface_filter() {
        let physical = InterfaceMeta {
            hardware: true,
            filter: false,
            oper_up: true,
            interface_type: 6,
        };
        assert!(should_count(&physical));
        // Wi-Fi
        assert!(should_count(&InterfaceMeta { interface_type: 71, ..physical.clone() }));
        // 过滤驱动、未启用、回环、隧道、虚拟（非硬件）
        assert!(!should_count(&InterfaceMeta { filter: true, ..physical.clone() }));
        assert!(!should_count(&InterfaceMeta { oper_up: false, ..physical.clone() }));
        assert!(!should_count(&InterfaceMeta { hardware: false, ..physical.clone() }));
        assert!(!should_count(&InterfaceMeta { interface_type: IF_TYPE_SOFTWARE_LOOPBACK, ..physical.clone() }));
        assert!(!should_count(&InterfaceMeta { interface_type: IF_TYPE_TUNNEL, ..physical.clone() }));
        assert!(!should_count(&InterfaceMeta { interface_type: 0, ..physical.clone() }));
    }

    #[test]
    fn delta_is_never_negative() {
        assert_eq!(delta_u64(100, 40), 60);
        assert_eq!(delta_u64(40, 100), 0);
        assert_eq!(delta_u64(5, 5), 0);
        assert_eq!(delta_u64(u64::MAX, 0), u64::MAX);
    }
}
