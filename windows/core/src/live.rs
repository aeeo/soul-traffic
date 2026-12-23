//! CLI `live`：连续采样整机网速与（来自服务的）应用级平均速度。
//! 整机速度不依赖服务；应用级不可用时 `app_sampling_ok = false`，调用方以退出码 2 结束。

#![cfg(windows)]

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::delta::{group_deltas, ProcessDeltaTracker};
use crate::nic::NicMeter;
use crate::pipe::PipeClient;
use crate::timeutil::now_ms;

#[derive(Debug, Clone)]
pub struct LiveApp {
    pub id: String,
    pub name: String,
    pub down: f64,
    pub up: f64,
    /// 采样窗口内累计收到的字节数（与文件大小对照用）。
    pub bytes_down: u64,
    /// 采样窗口内累计发出的字节数。
    pub bytes_up: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ProbeResult {
    pub seconds: f64,
    pub total_down: f64,
    pub total_up: f64,
    pub app_sampling_ok: bool,
    pub processes_seen: usize,
    pub apps: Vec<LiveApp>,
    /// 应用级不可用/失败时的说明（不伪造数据）。
    pub detail: Option<String>,
}

struct ProbeState {
    client: Option<PipeClient>,
    tracker: ProcessDeltaTracker,
    epoch_ms: u64,
    failures: u32,
    gave_up: bool,
    ok: bool,
    seen: usize,
    detail: Option<String>,
    totals: HashMap<String, (String, u64, u64)>,
}

impl ProbeState {
    fn new() -> Self {
        ProbeState {
            client: None,
            tracker: ProcessDeltaTracker::default(),
            epoch_ms: now_ms(),
            failures: 0,
            gave_up: false,
            ok: false,
            seen: 0,
            detail: None,
            totals: HashMap::new(),
        }
    }

    fn sample_apps(&mut self, timeout: Duration) {
        if self.gave_up {
            return;
        }
        if self.client.is_none() {
            match PipeClient::connect_default(timeout) {
                Ok(client) => self.client = Some(client),
                Err(err) => {
                    self.failures += 1;
                    self.detail = Some(err);
                    if self.failures >= 2 {
                        self.gave_up = true;
                    }
                    return;
                }
            }
        }
        let Some(client) = self.client.as_mut() else {
            return;
        };
        match client.snapshot(timeout) {
            Ok(snapshot) => {
                if !snapshot.etw_ok {
                    self.failures += 1;
                    self.detail = Some("服务已连接，但 ETW 实时会话没有运行".into());
                    if self.failures >= 2 {
                        self.gave_up = true;
                    }
                    return;
                }
                self.failures = 0;
                self.ok = true;
                self.seen = snapshot.processes.len();
                let deltas = self
                    .tracker
                    .advance(now_ms(), &snapshot.processes, Some(self.epoch_ms));
                for group in group_deltas(&deltas) {
                    let entry = self
                        .totals
                        .entry(group.identity.id.clone())
                        .or_insert_with(|| (group.identity.name.clone(), 0, 0));
                    entry.0 = group.identity.name.clone();
                    entry.1 = entry.1.saturating_add(group.down);
                    entry.2 = entry.2.saturating_add(group.up);
                }
            }
            Err(err) => {
                self.client = None;
                self.failures += 1;
                self.detail = Some(err);
                if self.failures >= 2 {
                    self.gave_up = true;
                }
            }
        }
    }
}

pub fn run(seconds: u32) -> ProbeResult {
    let seconds = seconds.clamp(1, 3600);
    let start = Instant::now();
    let mut meter = NicMeter::new();
    let _ = meter.sample(1.0);
    let mut state = ProbeState::new();
    let mut sum_down = 0u64;
    let mut sum_up = 0u64;
    let mut last = start;
    let mut last_total = (0.0f64, 0.0f64);

    state.sample_apps(Duration::from_millis(300));
    for _ in 0..seconds {
        std::thread::sleep(Duration::from_secs(1));
        let now = Instant::now();
        let elapsed = now.duration_since(last).as_secs_f64().max(0.2);
        last = now;
        match meter.sample(elapsed) {
            Ok(sample) => {
                sum_down = sum_down.saturating_add(sample.down);
                sum_up = sum_up.saturating_add(sample.up);
                last_total = (sample.down as f64 / elapsed, sample.up as f64 / elapsed);
            }
            Err(err) => {
                state.detail = Some(err);
            }
        }
        state.sample_apps(Duration::from_millis(300));
    }
    let span = start.elapsed().as_secs_f64().max(0.001);
    let mut apps: Vec<LiveApp> = state
        .totals
        .iter()
        .map(|(id, (name, down, up))| LiveApp {
            id: id.clone(),
            name: name.clone(),
            down: *down as f64 / span,
            up: *up as f64 / span,
            bytes_down: *down,
            bytes_up: *up,
        })
        .collect();
    apps.sort_by(|a, b| {
        let x = a.down + a.up;
        let y = b.down + b.up;
        y.partial_cmp(&x)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.name.cmp(&b.name))
    });
    let _ = last_total;
    ProbeResult {
        seconds: span,
        total_down: sum_down as f64 / span,
        total_up: sum_up as f64 / span,
        app_sampling_ok: state.ok,
        processes_seen: state.seen,
        apps,
        detail: if state.ok { None } else { state.detail.or_else(|| Some("服务不可用".into())) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_probe_without_service_reports_unavailable_not_zero_success() {
        // 不启动服务：仍然能采整机（至少非负），但应用级必须为不可用。
        // 这个测试不依赖服务是否真的没装：如果本机已装服务并在运行，应用级可能可用。
        let result = run(1);
        assert!(result.seconds >= 0.9);
        assert!(result.total_down >= 0.0 && result.total_up >= 0.0);
        if !result.app_sampling_ok {
            assert!(result.apps.is_empty());
            assert!(result.detail.is_some());
        }
    }
}
