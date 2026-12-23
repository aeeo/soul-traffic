//! 服务运行时状态：进程表 + ETW 计数 + 响应 hello/snapshot。纯逻辑部分可在非 Windows 上测试。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use crate::process::{
    classify_network_event, EtwEvent, EventOutcome, ProcessInfo, ProcessTable,
};
use crate::protocol::{
    HelloResponse, SnapshotProcess, SnapshotResponse, SERVICE_NAME,
};
use crate::timeutil::now_ms;
use crate::version::{PROTOCOL_VERSION, VERSION};

pub struct TrafficState {
    pub epoch_ms: u64,
    pub table: Mutex<ProcessTable>,
    pub etw_ok: AtomicBool,
    pub events_lost: AtomicU64,
    pub etw_last_error: Mutex<Option<String>>,
}

impl TrafficState {
    pub fn new(epoch_ms: u64) -> Self {
        TrafficState {
            epoch_ms,
            table: Mutex::new(ProcessTable::new()),
            etw_ok: AtomicBool::new(false),
            events_lost: AtomicU64::new(0),
            etw_last_error: Mutex::new(None),
        }
    }

    pub fn set_etw_ok(&self, ok: bool) {
        self.etw_ok.store(ok, Ordering::SeqCst);
    }

    pub fn set_events_lost(&self, lost: u64) {
        self.events_lost.store(lost, Ordering::SeqCst);
    }

    pub fn set_etw_error(&self, message: Option<String>) {
        *self.etw_last_error.lock().unwrap_or_else(|p| p.into_inner()) = message;
    }

    pub fn etw_error(&self) -> Option<String> {
        self.etw_last_error
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn apply_process_snapshot(&self, now: u64, processes: &[ProcessInfo]) {
        let mut table = self.table.lock().unwrap_or_else(|p| p.into_inner());
        table.update_snapshot(now, processes);
    }

    /// 过滤、计数一条 ETW 事件。未解析事件计入 `unparsed`。
    pub fn on_etw_event(&self, event: EtwEvent) {
        let mut table = self.table.lock().unwrap_or_else(|p| p.into_inner());
        match event {
            EtwEvent::Unparsed(_) => table.note_unparsed(),
            EtwEvent::Network(record) => match classify_network_event(
                record.event_id,
                record.version,
                record.pid,
                record.size,
                &record.daddr,
                &record.saddr,
            ) {
                EventOutcome::Count { pid, recv, size } => {
                    table.credit_event(now_ms(), record.time_ms, pid, recv, size);
                }
                EventOutcome::Drop => {}
                EventOutcome::Unparsed(_) => table.note_unparsed(),
            },
        }
    }

    fn table_stats(&self) -> (u64, u64) {
        let table = self.table.lock().unwrap_or_else(|p| p.into_inner());
        let stats = table.stats();
        (stats.unparsed, stats.unknown_pid)
    }

    pub fn hello(&self) -> HelloResponse {
        let (unparsed, unknown_pid) = self.table_stats();
        HelloResponse {
            version: PROTOCOL_VERSION,
            ok: true,
            service: SERVICE_NAME.into(),
            service_version: VERSION.into(),
            protocol: PROTOCOL_VERSION,
            epoch: self.epoch_ms,
            etw_ok: self.etw_ok.load(Ordering::SeqCst),
            events_lost: self.events_lost.load(Ordering::SeqCst),
            unparsed,
            unknown_pid,
        }
    }

    pub fn snapshot(&self, client_session: u32) -> SnapshotResponse {
        let now = now_ms();
        let (processes, unparsed, unknown_pid) = {
            let table = self.table.lock().unwrap_or_else(|p| p.into_inner());
            let rows: Vec<SnapshotProcess> = table.snapshot_for_session(client_session, now);
            let stats = table.stats();
            (rows, stats.unparsed, stats.unknown_pid)
        };
        SnapshotResponse {
            version: PROTOCOL_VERSION,
            ok: true,
            epoch: self.epoch_ms,
            sampled_at: now,
            etw_ok: self.etw_ok.load(Ordering::SeqCst),
            events_lost: self.events_lost.load(Ordering::SeqCst),
            unparsed,
            unknown_pid,
            processes,
        }
    }
}

#[cfg(windows)]
impl crate::pipe::SnapshotProvider for TrafficState {
    fn hello(&self) -> HelloResponse {
        TrafficState::hello(self)
    }

    fn snapshot(&self, client_session: u32) -> SnapshotResponse {
        TrafficState::snapshot(self, client_session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::NetworkRecord;

    fn record(event_id: u16, pid: u32, size: u32, daddr: &[u8]) -> EtwEvent {
        EtwEvent::Network(NetworkRecord {
            event_id,
            version: 0,
            pid,
            size,
            daddr: daddr.to_vec(),
            saddr: vec![10, 0, 0, 1],
            time_ms: 1_000,
        })
    }

    #[test]
    fn hello_and_snapshot_report_status() {
        let state = TrafficState::new(42);
        let hello = state.hello();
        assert_eq!(hello.version, 1);
        assert_eq!(hello.epoch, 42);
        assert!(!hello.etw_ok);
        state.set_etw_ok(true);
        let snap = state.snapshot(1);
        assert!(snap.etw_ok);
        assert!(snap.processes.is_empty());
        assert_eq!(snap.epoch, 42);
    }

    #[test]
    fn events_are_filtered_and_counted() {
        let state = TrafficState::new(1);
        // 未在表里的进程先挂起，不立即出现在快照里
        state.on_etw_event(record(11, 100, 500, &[8, 8, 8, 8]));
        state.on_etw_event(record(11, 100, 500, &[127, 0, 0, 1])); // 回环丢弃
        state.on_etw_event(EtwEvent::Unparsed("test"));
        let (unparsed, _) = state.table_stats();
        assert_eq!(unparsed, 1);
        assert!(state.snapshot(1).processes.is_empty());
    }
}
