//! 服务端的进程表与 ETW 事件计数规则（纯逻辑，可单测）。
//!
//! - 进程身份是 `(pid, createTime)`；PID 被复用时新身份重置计数。
//! - 退出进程保留 `EXITED_RETENTION_MS`（15 秒），让应用看到最终累计值。
//! - 未入表的 PID 事件短暂等待（最多 `ORPHAN_RETENTION_MS` = 5 秒），超时丢弃并计入 `unknown_pid`。
//! - 过滤 PID ≤ 4、size = 0、回环地址（127.0.0.0/8、::1、::ffff:127.0.0.0/104）。
//! - 事件时间早于进程创建时间则丢弃（旧 PID 的残留事件）。

use std::collections::{HashMap, HashSet};

use crate::protocol::SnapshotProcess;

pub const EXITED_RETENTION_MS: u64 = 15_000;
pub const ORPHAN_RETENTION_MS: u64 = 5_000;
pub const MAX_PROCESS_ENTRIES: usize = 16_384;
pub const MAX_ORPHANS: usize = 1024;
pub const MIN_PID: u32 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub create_time_ms: u64,
    pub name: String,
    pub path: String,
    pub session: u32,
}

/// ETW 提取出的网络事件（地址已由 TDH 读取，只用于回环判断，不保存）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkRecord {
    pub event_id: u16,
    pub version: u8,
    pub pid: u32,
    pub size: u32,
    pub daddr: Vec<u8>,
    pub saddr: Vec<u8>,
    pub time_ms: u64,
}

/// ETW 回调给服务状态的事件：可解析的网络事件，或布局/字段异常（计入 unparsed）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EtwEvent {
    Network(NetworkRecord),
    Unparsed(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    TcpSendV4,
    TcpRecvV4,
    TcpSendV6,
    TcpRecvV6,
    UdpSendV4,
    UdpRecvV4,
    UdpSendV6,
    UdpRecvV6,
}

impl EventKind {
    /// Kernel-Network 的事件 ID；其它事件（connect/retransmit 等）返回 None，由调用方忽略。
    pub fn from_event_id(id: u16) -> Option<EventKind> {
        Some(match id {
            10 => EventKind::TcpSendV4,
            11 => EventKind::TcpRecvV4,
            26 => EventKind::TcpSendV6,
            27 => EventKind::TcpRecvV6,
            42 => EventKind::UdpSendV4,
            43 => EventKind::UdpRecvV4,
            58 => EventKind::UdpSendV6,
            59 => EventKind::UdpRecvV6,
            _ => return None,
        })
    }

    pub fn is_recv(self) -> bool {
        matches!(
            self,
            EventKind::TcpRecvV4
                | EventKind::TcpRecvV6
                | EventKind::UdpRecvV4
                | EventKind::UdpRecvV6
        )
    }

    pub fn is_ipv6(self) -> bool {
        matches!(
            self,
            EventKind::TcpSendV6
                | EventKind::TcpRecvV6
                | EventKind::UdpSendV6
                | EventKind::UdpRecvV6
        )
    }

    pub fn address_len(self) -> usize {
        if self.is_ipv6() {
            16
        } else {
            4
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventOutcome {
    Count { pid: u32, recv: bool, size: u64 },
    Drop,
    Unparsed(&'static str),
}

/// 判断一个 ETW 网络事件是否计数。`version` 只接受 0（已验证的布局版本）。
pub fn classify_network_event(
    event_id: u16,
    version: u8,
    pid: u32,
    size: u32,
    daddr: &[u8],
    saddr: &[u8],
) -> EventOutcome {
    let Some(kind) = EventKind::from_event_id(event_id) else {
        return EventOutcome::Drop;
    };
    if version != 0 {
        return EventOutcome::Unparsed("event version");
    }
    if pid < MIN_PID {
        return EventOutcome::Drop;
    }
    if size == 0 {
        return EventOutcome::Drop;
    }
    let expected = kind.address_len();
    if daddr.len() != expected || saddr.len() != expected {
        return EventOutcome::Unparsed("address length");
    }
    let loopback = if kind.is_ipv6() {
        is_loopback_ipv6(daddr) || is_loopback_ipv6(saddr)
    } else {
        is_loopback_ipv4(daddr) || is_loopback_ipv4(saddr)
    };
    if loopback {
        return EventOutcome::Drop;
    }
    EventOutcome::Count {
        pid,
        recv: kind.is_recv(),
        size: size as u64,
    }
}

/// 127.0.0.0/8，按网络字节序（地址在数据里的原始字节）。
pub fn is_loopback_ipv4(address: &[u8]) -> bool {
    address.len() == 4 && address[0] == 127
}

/// ::1 与 ::ffff:127.0.0.0/104，按网络字节序。
pub fn is_loopback_ipv6(address: &[u8]) -> bool {
    if address.len() != 16 {
        return false;
    }
    if address[..10].iter().any(|&b| b != 0) {
        return false;
    }
    if address[10] == 0 && address[11] == 0 {
        return address[12..15].iter().all(|&b| b == 0) && address[15] == 1;
    }
    address[10] == 0xFF && address[11] == 0xFF && address[12] == 127
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TableStats {
    /// 事件计数后仍然找不到进程、等待超时被丢弃的事件数。
    pub unknown_pid: u64,
    /// 布局不符或缺少字段的事件数。
    pub unparsed: u64,
    /// 事件时间早于进程创建时间、被丢弃的事件数。
    pub stale_events: u64,
}

#[derive(Debug, Clone)]
struct Entry {
    info: ProcessInfo,
    rx: u64,
    tx: u64,
    last_seen_ms: u64,
    exited_at_ms: Option<u64>,
}

#[derive(Debug, Clone)]
struct Orphan {
    rx: u64,
    tx: u64,
    first_ms: u64,
}

#[derive(Debug)]
pub struct ProcessTable {
    entries: HashMap<u32, Entry>,
    orphans: HashMap<u32, Orphan>,
    stats: TableStats,
    max_entries: usize,
}

impl Default for ProcessTable {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessTable {
    pub fn new() -> Self {
        ProcessTable {
            entries: HashMap::new(),
            orphans: HashMap::new(),
            stats: TableStats::default(),
            max_entries: MAX_PROCESS_ENTRIES,
        }
    }

    pub fn stats(&self) -> TableStats {
        self.stats
    }

    pub fn note_unparsed(&mut self) {
        self.stats.unparsed = self.stats.unparsed.saturating_add(1);
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn live_count(&self) -> usize {
        self.entries.values().filter(|e| e.exited_at_ms.is_none()).count()
    }

    /// 用一次系统进程快照更新表：新进程建条目；同 PID 不同创建时间视为复用并重置计数；
    /// 快照里消失的条目标记退出；退出超过保留期后删除。
    pub fn update_snapshot(&mut self, now_ms: u64, processes: &[ProcessInfo]) {
        let mut seen: HashSet<u32> = HashSet::with_capacity(processes.len());
        for info in processes {
            if info.pid < MIN_PID {
                continue;
            }
            seen.insert(info.pid);
            let reused = match self.entries.get(&info.pid) {
                Some(entry) => entry.info.create_time_ms != info.create_time_ms,
                None => false,
            };
            if reused {
                self.entries.remove(&info.pid);
            }
            if let Some(entry) = self.entries.get_mut(&info.pid) {
                entry.info.name = info.name.clone();
                entry.info.path = info.path.clone();
                entry.info.session = info.session;
                entry.exited_at_ms = None;
                entry.last_seen_ms = now_ms;
            } else {
                let mut entry = Entry {
                    info: info.clone(),
                    rx: 0,
                    tx: 0,
                    last_seen_ms: now_ms,
                    exited_at_ms: None,
                };
                if let Some(orphan) = self.orphans.remove(&info.pid) {
                    // 只把进程创建之后的孤儿事件记给它；更早的事件属于旧进程或未知。
                    if orphan.first_ms >= info.create_time_ms {
                        entry.rx = orphan.rx;
                        entry.tx = orphan.tx;
                    }
                }
                self.entries.insert(info.pid, entry);
            }
        }
        for (pid, entry) in self.entries.iter_mut() {
            if !seen.contains(pid) && entry.exited_at_ms.is_none() {
                entry.exited_at_ms = Some(now_ms);
            }
        }
        self.expire_exited(now_ms);
        self.expire_orphans(now_ms);
        self.enforce_limit();
    }

    /// 记一条通过过滤的 ETW 事件。`event_ts_ms` 是事件发生时刻。
    pub fn credit_event(
        &mut self,
        now_ms: u64,
        event_ts_ms: u64,
        pid: u32,
        recv: bool,
        size: u64,
    ) {
        if pid < MIN_PID || size == 0 {
            return;
        }
        if let Some(entry) = self.entries.get_mut(&pid) {
            if event_ts_ms < entry.info.create_time_ms {
                self.stats.stale_events = self.stats.stale_events.saturating_add(1);
                return;
            }
            if recv {
                entry.rx = entry.rx.saturating_add(size);
            } else {
                entry.tx = entry.tx.saturating_add(size);
            }
            return;
        }
        // 表里暂时没有这个 PID：短暂等待（最多 5 秒 / 1024 个 PID）。
        if let Some(orphan) = self.orphans.get_mut(&pid) {
            orphan.first_ms = orphan.first_ms.min(event_ts_ms);
            if recv {
                orphan.rx = orphan.rx.saturating_add(size);
            } else {
                orphan.tx = orphan.tx.saturating_add(size);
            }
            return;
        }
        if self.orphans.len() >= MAX_ORPHANS {
            self.stats.unknown_pid = self.stats.unknown_pid.saturating_add(1);
            return;
        }
        self.orphans.insert(
            pid,
            Orphan {
                rx: if recv { size } else { 0 },
                tx: if recv { 0 } else { size },
                first_ms: event_ts_ms,
            },
        );
        // 用事件时间与当前时间中较早的一个做保留基准，避免时钟差异导致永不过期。
        let _ = now_ms;
    }

    pub fn expire_orphans(&mut self, now_ms: u64) {
        let mut dropped = 0u64;
        let mut expired = Vec::new();
        for (pid, orphan) in &self.orphans {
            let age = now_ms.saturating_sub(orphan.first_ms);
            if age > ORPHAN_RETENTION_MS || orphan.first_ms > now_ms.saturating_add(ORPHAN_RETENTION_MS) {
                expired.push(*pid);
            }
        }
        for pid in expired {
            if self.orphans.remove(&pid).is_some() {
                dropped += 1;
            }
        }
        self.stats.unknown_pid = self.stats.unknown_pid.saturating_add(dropped);
    }

    fn expire_exited(&mut self, now_ms: u64) {
        let before = self.entries.len();
        self.entries.retain(|_, entry| match entry.exited_at_ms {
            Some(at) => now_ms.saturating_sub(at) < EXITED_RETENTION_MS,
            None => true,
        });
        let _ = before;
    }

    fn enforce_limit(&mut self) {
        if self.entries.len() <= self.max_entries {
            return;
        }
        // 先丢最早退出的，再丢最久没见的。
        let mut keys: Vec<(u32, Option<u64>, u64)> = self
            .entries
            .iter()
            .map(|(pid, e)| (*pid, e.exited_at_ms, e.last_seen_ms))
            .collect();
        keys.sort_by_key(|(pid, exited, seen)| (if exited.is_some() { 0 } else { 1 }, *exited, *seen, *pid));
        let remove = self.entries.len() - self.max_entries;
        for (pid, _, _) in keys.into_iter().take(remove) {
            self.entries.remove(&pid);
        }
    }

    /// 返回某个会话里给应用看的进程快照：只含该会话、且有流量或刚退出的进程。
    pub fn snapshot_for_session(&self, session: u32, _now_ms: u64) -> Vec<SnapshotProcess> {
        let mut rows: Vec<SnapshotProcess> = self
            .entries
            .values()
            .filter(|e| e.info.session == session)
            .filter(|e| e.rx > 0 || e.tx > 0 || e.exited_at_ms.is_some())
            .map(|e| SnapshotProcess {
                pid: e.info.pid,
                create_time: e.info.create_time_ms,
                name: e.info.name.clone(),
                path: e.info.path.clone(),
                session: e.info.session,
                rx: e.rx,
                tx: e.tx,
                exited: e.exited_at_ms.is_some(),
            })
            .collect();
        rows.sort_by_key(|p| (p.pid, p.create_time));
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(pid: u32, create: u64, session: u32) -> ProcessInfo {
        ProcessInfo {
            pid,
            create_time_ms: create,
            name: format!("proc{pid}.exe"),
            path: format!(r"C:\Tools\proc{pid}.exe"),
            session,
        }
    }

    #[test]
    fn event_id_mapping_and_filters() {
        assert_eq!(EventKind::from_event_id(10), Some(EventKind::TcpSendV4));
        assert_eq!(EventKind::from_event_id(11), Some(EventKind::TcpRecvV4));
        assert_eq!(EventKind::from_event_id(59), Some(EventKind::UdpRecvV6));
        assert_eq!(EventKind::from_event_id(12), None);

        let v4 = [8, 8, 8, 8];
        let v4_src = [10, 0, 0, 1];
        assert_eq!(
            classify_network_event(11, 0, 100, 500, &v4, &v4_src),
            EventOutcome::Count { pid: 100, recv: true, size: 500 }
        );
        assert_eq!(
            classify_network_event(10, 0, 100, 500, &v4, &v4_src),
            EventOutcome::Count { pid: 100, recv: false, size: 500 }
        );
        // PID ≤ 4、size = 0 丢弃
        assert_eq!(classify_network_event(11, 0, 4, 500, &v4, &v4_src), EventOutcome::Drop);
        assert_eq!(classify_network_event(11, 0, 100, 0, &v4, &v4_src), EventOutcome::Drop);
        // 回环地址丢弃
        let loopback = [127, 0, 0, 1];
        assert_eq!(classify_network_event(11, 0, 100, 500, &loopback, &v4_src), EventOutcome::Drop);
        assert_eq!(classify_network_event(11, 0, 100, 500, &v4, &[127, 5, 6, 7]), EventOutcome::Drop);
        // IPv4 长度不对计为未解析
        assert_eq!(
            classify_network_event(11, 0, 100, 500, &[8, 8], &v4_src),
            EventOutcome::Unparsed("address length")
        );
        // 事件版本未知计为未解析
        assert_eq!(
            classify_network_event(11, 1, 100, 500, &v4, &v4_src),
            EventOutcome::Unparsed("event version")
        );
        // 未知事件 ID 忽略
        assert_eq!(classify_network_event(99, 0, 100, 500, &v4, &v4_src), EventOutcome::Drop);
    }

    #[test]
    fn ipv6_loopback_detection() {
        let mut v6 = [0u8; 16];
        v6[15] = 1;
        assert!(is_loopback_ipv6(&v6));
        let mut mapped = [0u8; 16];
        mapped[10] = 0xFF;
        mapped[11] = 0xFF;
        mapped[12] = 127;
        mapped[15] = 9;
        assert!(is_loopback_ipv6(&mapped));
        let mut public = [0u8; 16];
        public[0] = 0x20;
        public[1] = 0x01;
        public[15] = 1;
        assert!(!is_loopback_ipv6(&public));
        assert!(!is_loopback_ipv6(&[0u8; 4]));
        assert!(!is_loopback_ipv4(&[0u8; 16]));
        assert!(is_loopback_ipv4(&[127, 255, 255, 255]));
    }

    #[test]
    fn events_credit_known_process_and_orphans_wait() {
        let mut table = ProcessTable::new();
        table.update_snapshot(1_000_000, &[info(100, 900_000, 1), info(200, 1_000_000, 1)]);
        table.credit_event(1_000_000, 1_000_000, 100, true, 500);
        table.credit_event(1_000_000, 1_000_000, 100, false, 100);
        // 事件时间早于进程创建时间：丢弃并计数
        table.credit_event(1_000_000, 800_000, 100, true, 9);
        assert_eq!(table.stats().stale_events, 1);
        // 未知 PID 先挂起
        table.credit_event(1_000_000, 1_000_000, 300, true, 42);
        let snap = table.snapshot_for_session(1, 1_000_000);
        assert_eq!(snap.len(), 1);
        assert_eq!((snap[0].rx, snap[0].tx), (500, 100));
        // 进程出现后，孤儿事件记给它
        table.update_snapshot(1_001_000, &[info(100, 900_000, 1), info(200, 1_000_000, 1), info(300, 999_000, 1)]);
        let snap = table.snapshot_for_session(1, 1_001_000);
        let p300 = snap.iter().find(|p| p.pid == 300).unwrap();
        assert_eq!(p300.rx, 42);
        // 超过 5 秒仍未出现的孤儿丢弃并计数
        table.credit_event(1_010_000, 2_000_000, 400, false, 7);
        table.expire_orphans(2_010_000);
        assert_eq!(table.stats().unknown_pid, 1);
    }

    #[test]
    fn pid_reuse_resets_counters() {
        let mut table = ProcessTable::new();
        table.update_snapshot(1_000, &[info(100, 500, 1)]);
        table.credit_event(1_000, 1_000, 100, true, 900);
        // 同 PID 新创建时间（PID 被复用）
        table.update_snapshot(2_000, &[info(100, 1_500, 1)]);
        // 新进程还没有流量：不出现在快照里，但表里的旧计数已经清零
        assert!(table.snapshot_for_session(1, 2_000).is_empty());
        table.credit_event(2_000, 2_000, 100, true, 5);
        let row = table.snapshot_for_session(1, 2_000).into_iter().find(|p| p.pid == 100).unwrap();
        assert_eq!(row.create_time, 1_500);
        assert_eq!(row.rx, 5);
    }

    #[test]
    fn exited_processes_kept_then_removed_and_zero_byte_hidden() {
        let mut table = ProcessTable::new();
        table.update_snapshot(0, &[info(100, 0, 1), info(101, 0, 1), info(102, 0, 2)]);
        table.credit_event(0, 0, 100, true, 10);
        // 100 退出；101 没有流量；102 在另一个会话
        table.update_snapshot(1_000, &[info(101, 0, 1), info(102, 0, 2)]);
        let snap = table.snapshot_for_session(1, 1_000);
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].pid, 100);
        assert!(snap[0].exited);
        // 102 有流量，但只出现在会话 2
        table.credit_event(1_000, 1_000, 102, true, 5);
        assert!(table.snapshot_for_session(1, 1_000).iter().all(|p| p.pid != 102));
        assert_eq!(table.snapshot_for_session(2, 1_000).len(), 1);
        // 15 秒后退出条目被删除
        let later = 1_000 + EXITED_RETENTION_MS + 1;
        table.update_snapshot(later, &[info(101, 0, 1)]);
        assert!(table.snapshot_for_session(1, later).iter().all(|p| p.pid != 100));
        assert!(table.entries.values().all(|e| e.info.pid != 100));
    }

    #[test]
    fn snapshot_marks_missing_as_exited_only_once() {
        let mut table = ProcessTable::new();
        table.update_snapshot(0, &[info(100, 0, 1)]);
        table.update_snapshot(100, &[]);
        assert!(table.snapshot_for_session(1, 100)[0].exited);
        // 再次快照不刷新退出时间
        table.update_snapshot(10_000, &[]);
        table.update_snapshot(16_000, &[]);
        assert!(table.snapshot_for_session(1, 16_000).is_empty());
    }
}
