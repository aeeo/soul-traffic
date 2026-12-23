//! 应用内采集器：整机每秒采样（永不等待服务/ETW），应用级在独立线程按需采样，
//! 历史每分钟落库，写库失败整批保留重试；「今日」把内存未落库增量并进数据库读数。
//!
//! 应用级基线：服务累计计数从服务第一次看见进程开始；本采集器第一次看到某个进程只建基线，
//! 服务 epoch 变化或 ETW 从不可用恢复时重建基线。

#![cfg(windows)]

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::delta::{app_rates, group_deltas, AppRate, ProcessDeltaTracker, DEFAULT_KEEP_MS};
use crate::nic::NicMeter;
use crate::pipe::PipeClient;
use crate::store::Store;
use crate::timeutil::{hour_bucket, local_day_bounds, local_day_hour_slots, now_ms, now_unix};
use crate::usage::{merge_today, UsageBatch, UsageOrder, UsageRow};
use crate::win::{
    installed_service_exe, query_service_info, read_allowed_users, registry_version, ServiceQueryInfo,
};

const RETENTION_DAYS: i64 = 30;
const RETRY_CAP: usize = 240;
const APP_RETRY_AFTER_FAILURES: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SpeedView {
    pub down: f64,
    pub up: f64,
    pub at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AppStatusView {
    pub code: String,
    pub available: bool,
    pub detail: Option<String>,
}

impl AppStatusView {
    fn starting() -> Self {
        AppStatusView {
            code: "starting".into(),
            available: false,
            detail: None,
        }
    }

    fn ok() -> Self {
        AppStatusView {
            code: "ok".into(),
            available: true,
            detail: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppRateView {
    pub id: String,
    pub name: String,
    pub path: Option<String>,
    pub down: f64,
    pub up: f64,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UsageViewRow {
    pub id: String,
    pub name: String,
    pub down: u64,
    pub up: u64,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TodayView {
    pub from: i64,
    pub to: i64,
    pub machine_down: u64,
    pub machine_up: u64,
    pub apps: Vec<UsageViewRow>,
    pub hour_slots: Vec<i64>,
    pub hours: Vec<f64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ServiceView {
    pub installed: bool,
    pub running: bool,
    pub state: String,
    pub pid: Option<u32>,
    pub etw_ok: bool,
    pub events_lost: u64,
    pub unparsed: u64,
    pub unknown_pid: u64,
    pub allowed_users: Vec<String>,
    pub program_exists: bool,
    pub installed_version: Option<String>,
    pub etw_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UiSnapshot {
    /// 演示数据（--demo）：不读取系统、不写数据库，界面标注「演示数据」。
    pub demo: bool,
    pub total: SpeedView,
    pub down_history: Vec<f64>,
    pub up_history: Vec<f64>,
    pub apps: Vec<AppRateView>,
    pub apps_at_ms: Option<u64>,
    pub app_status: AppStatusView,
    pub app_sampling_ok: bool,
    pub store_error: Option<String>,
    pub machine_error: Option<String>,
    pub service: ServiceView,
    pub today: TodayView,
}

struct PendingApp {
    name: String,
    down: u64,
    up: u64,
}

#[derive(Default)]
struct AppView {
    apps: Vec<AppRateView>,
    apps_at_ms: Option<u64>,
    status: AppStatusView,
    etw_ok: bool,
    events_lost: u64,
    unparsed: u64,
    unknown_pid: u64,
    etw_error: Option<String>,
}

#[derive(Default)]
struct AppAccum {
    pending: HashMap<String, PendingApp>,
    view: AppView,
}

struct Inner {
    shared: Mutex<UiSnapshot>,
    app: Mutex<AppAccum>,
    live: AtomicBool,
    stop: AtomicBool,
    stop_tick: AtomicBool,
    tick_join: Mutex<Option<JoinHandle<()>>>,
    app_join: Mutex<Option<JoinHandle<()>>>,
}

pub struct Collector {
    inner: Arc<Inner>,
}

impl Collector {
    /// 用默认数据库路径启动（打不开时仍启动：整机速度继续，界面显示「历史无法保存」）。
    pub fn start_default() -> Arc<Collector> {
        let (store, open_error) = match Store::open_default() {
            Ok(store) => (Some(Arc::new(store)), None),
            Err(err) => (None, Some(format!("无法打开历史数据库：{err}"))),
        };
        Self::start_with_store(store, open_error)
    }

    pub fn start_with_store(store: Option<Arc<Store>>, open_error: Option<String>) -> Arc<Collector> {
        let inner = Arc::new(Inner {
            shared: Mutex::new(UiSnapshot {
                app_status: AppStatusView::starting(),
                down_history: vec![0.0; 60],
                up_history: vec![0.0; 60],
                ..Default::default()
            }),
            app: Mutex::new(AppAccum {
                pending: HashMap::new(),
                view: AppView {
                    status: AppStatusView::starting(),
                    ..Default::default()
                },
            }),
            live: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            stop_tick: AtomicBool::new(false),
            tick_join: Mutex::new(None),
            app_join: Mutex::new(None),
        });
        let collector = Collector {
            inner: inner.clone(),
        };

        let tick_inner = inner.clone();
        let tick_store = store.clone();
        let tick_handle = thread::Builder::new()
            .name("soul-traffic-tick".into())
            .spawn(move || tick_loop(tick_inner, tick_store, open_error))
            .expect("spawn tick thread");
        *collector.inner.tick_join.lock().unwrap_or_else(|p| p.into_inner()) = Some(tick_handle);

        let app_inner = inner.clone();
        let app_handle = thread::Builder::new()
            .name("soul-traffic-app".into())
            .spawn(move || app_loop(app_inner))
            .expect("spawn app thread");
        *collector.inner.app_join.lock().unwrap_or_else(|p| p.into_inner()) = Some(app_handle);

        Arc::new(collector)
    }

    /// 面板是否可见：可见时应用级每秒采样，否则每分钟。
    pub fn set_live(&self, on: bool) {
        self.inner.live.store(on, Ordering::SeqCst);
    }

    pub fn snapshot(&self) -> UiSnapshot {
        self.inner
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn stop(&self) {
        // 先让应用采样线程退出，再让 tick 线程做最后一次落库；
        // 两个停止标记分开，保证退出前最后的增量不会落在内存里。
        self.inner.stop.store(true, Ordering::SeqCst);
        let app = self
            .inner
            .app_join
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(handle) = app {
            let _ = handle.join();
        }
        self.inner.stop_tick.store(true, Ordering::SeqCst);
        let tick = self
            .inner
            .tick_join
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(handle) = tick {
            let _ = handle.join();
        }
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.stop();
    }
}

struct PendingState {
    machine_down: u64,
    machine_up: u64,
    retry: Vec<UsageBatch>,
    store_error: Option<String>,
}

fn tick_loop(inner: Arc<Inner>, store: Option<Arc<Store>>, open_error: Option<String>) {
    let mut meter = NicMeter::new();
    let _ = meter.sample(1.0); // 建基线
    let mut last_tick = Instant::now();
    let mut down_history: VecDeque<f64> = VecDeque::from(vec![0.0; 60]);
    let mut up_history: VecDeque<f64> = VecDeque::from(vec![0.0; 60]);
    let mut machine_error: Option<String>;
    let mut pending = PendingState {
        machine_down: 0,
        machine_up: 0,
        retry: Vec::new(),
        store_error: None,
    };
    let mut pending_hour = hour_bucket(now_unix());
    let mut last_flush = Instant::now();
    let mut last_purge: Option<Instant> = None;
    let mut last_service_query: Option<Instant> = None;
    let mut last_today: Option<Instant> = None;
    let mut service_view = ServiceView::default();
    let mut today_view = TodayView::default();

    loop {
        if inner.stop_tick.load(Ordering::SeqCst) {
            break;
        }
        let now = Instant::now();
        let dt = now.duration_since(last_tick).as_secs_f64().max(0.2);
        last_tick = now;
        let unix_now = now_unix();
        let bucket = hour_bucket(unix_now);
        if bucket != pending_hour {
            flush_pending(&inner.app, &mut pending, pending_hour, store.as_deref(), &mut last_purge);
            pending_hour = bucket;
        }

        let (total_down, total_up, machine_error_now) = match meter.sample(dt) {
            Ok(sample) => {
                if !sample.baseline_only {
                    pending.machine_down = pending.machine_down.saturating_add(sample.down);
                    pending.machine_up = pending.machine_up.saturating_add(sample.up);
                }
                (sample.down as f64 / dt, sample.up as f64 / dt, None)
            }
            Err(err) => (0.0, 0.0, Some(err)),
        };
        machine_error = machine_error_now;
        down_history.push_back(total_down);
        up_history.push_back(total_up);
        while down_history.len() > 60 {
            down_history.pop_front();
        }
        while up_history.len() > 60 {
            up_history.pop_front();
        }

        if last_flush.elapsed() >= Duration::from_secs(60) {
            flush_pending(&inner.app, &mut pending, pending_hour, store.as_deref(), &mut last_purge);
            last_flush = Instant::now();
        }

        if last_service_query.map(|t| t.elapsed() >= Duration::from_secs(2)).unwrap_or(true) {
            last_service_query = Some(Instant::now());
            service_view = build_service_view();
        }

        if last_today.map(|t| t.elapsed() >= Duration::from_secs(2)).unwrap_or(true) {
            last_today = Some(Instant::now());
            today_view = build_today(
                store.as_deref(),
                &inner.app,
                pending.machine_down,
                pending.machine_up,
                pending_hour,
                &pending.retry,
                unix_now,
            );
        }

        let view = {
            let app = inner.app.lock().unwrap_or_else(|p| p.into_inner());
            let mut service = service_view.clone();
            service.etw_ok = service.running && app.view.etw_ok;
            service.events_lost = if service.running { app.view.events_lost } else { 0 };
            service.unparsed = if service.running { app.view.unparsed } else { 0 };
            service.unknown_pid = if service.running { app.view.unknown_pid } else { 0 };
            service.etw_error = if service.running {
                app.view.etw_error.clone()
            } else {
                None
            };
            UiSnapshot {
                demo: false,
                total: SpeedView {
                    down: total_down,
                    up: total_up,
                    at_ms: now_ms(),
                },
                down_history: down_history.iter().copied().collect(),
                up_history: up_history.iter().copied().collect(),
                apps: app.view.apps.clone(),
                apps_at_ms: app.view.apps_at_ms,
                app_status: app.view.status.clone(),
                app_sampling_ok: app.view.status.available,
                store_error: if store.is_some() {
                    pending.store_error.clone()
                } else {
                    open_error.clone()
                },
                machine_error: machine_error.clone(),
                service,
                today: today_view.clone(),
            }
        };
        *inner.shared.lock().unwrap_or_else(|p| p.into_inner()) = view;

        // 睡到下一个整秒，期间可被 stop 打断。
        let target = now + Duration::from_secs(1);
        while Instant::now() < target {
            if inner.stop_tick.load(Ordering::SeqCst) {
                break;
            }
            let remaining = target.saturating_duration_since(Instant::now());
            thread::sleep(remaining.min(Duration::from_millis(100)));
        }
    }

    // 退出前把最后一批写进数据库。
    flush_pending(&inner.app, &mut pending, pending_hour, store.as_deref(), &mut last_purge);
}

fn flush_pending(
    app: &Mutex<AppAccum>,
    pending: &mut PendingState,
    hour: i64,
    store: Option<&Store>,
    last_purge: &mut Option<Instant>,
) {
    let drained: HashMap<String, PendingApp> = {
        let mut app = app.lock().unwrap_or_else(|p| p.into_inner());
        std::mem::take(&mut app.pending)
    };
    let apps: Vec<UsageRow> = drained
        .into_iter()
        .map(|(id, a)| UsageRow {
            id,
            name: a.name,
            down: a.down,
            up: a.up,
        })
        .collect();
    let batch = UsageBatch {
        hour,
        apps,
        machine_down: pending.machine_down,
        machine_up: pending.machine_up,
    };
    pending.machine_down = 0;
    pending.machine_up = 0;
    if !batch.is_empty() {
        pending.retry.push(batch);
    }
    let Some(store) = store else {
        // 没有数据库：丢弃，避免无限增长；原因由 open_error 报告。
        pending.retry.clear();
        return;
    };
    let mut failed = false;
    let mut remaining: Vec<UsageBatch> = Vec::new();
    for b in pending.retry.drain(..) {
        if failed {
            remaining.push(b);
            continue;
        }
        let tuples: Vec<(String, String, u64, u64)> = b
            .apps
            .iter()
            .map(|r| (r.id.clone(), r.name.clone(), r.down, r.up))
            .collect();
        match store.add(b.hour, &tuples, b.machine_down, b.machine_up) {
            Ok(()) => {}
            Err(err) => {
                failed = true;
                pending.store_error = Some(format!("历史无法保存：{err}"));
                remaining.push(b);
            }
        }
    }
    if failed {
        if remaining.len() > RETRY_CAP {
            let skip = remaining.len() - RETRY_CAP;
            remaining.drain(..skip);
        }
        pending.retry = remaining;
        return;
    }
    pending.store_error = None;
    let need_purge = last_purge.map(|t| t.elapsed() >= Duration::from_secs(86_400)).unwrap_or(true);
    if need_purge {
        let before = hour_bucket(now_unix()) - RETENTION_DAYS * 86_400;
        match store.purge(before) {
            Ok(()) => *last_purge = Some(Instant::now()),
            Err(err) => pending.store_error = Some(format!("历史清理失败：{err}")),
        }
    }
}

fn build_service_view() -> ServiceView {
    let info: ServiceQueryInfo = query_service_info();
    ServiceView {
        installed: info.installed,
        running: info.running,
        state: info.state,
        pid: info.pid,
        etw_ok: false,
        events_lost: 0,
        unparsed: 0,
        unknown_pid: 0,
        allowed_users: read_allowed_users(),
        program_exists: installed_service_exe().is_file(),
        installed_version: registry_version(),
        etw_error: None,
    }
}

fn build_today(
    store: Option<&Store>,
    app: &Mutex<AppAccum>,
    machine_down: u64,
    machine_up: u64,
    pending_hour: i64,
    retry: &[UsageBatch],
    unix_now: i64,
) -> TodayView {
    let (from, to) = local_day_bounds(unix_now);
    let slots = local_day_hour_slots(unix_now);
    let mut view = TodayView {
        from,
        to,
        hour_slots: slots.clone(),
        hours: vec![0.0; slots.len()],
        ..Default::default()
    };
    let Some(store) = store else {
        view.error = Some("历史未启用".into());
        return view;
    };
    let pending_apps: Vec<UsageRow> = {
        let app = app.lock().unwrap_or_else(|p| p.into_inner());
        app.pending
            .iter()
            .map(|(id, a)| UsageRow {
                id: id.clone(),
                name: a.name.clone(),
                down: a.down,
                up: a.up,
            })
            .collect()
    };
    let mut pending_batches: Vec<UsageBatch> = retry.to_vec();
    if !pending_apps.is_empty() || machine_down > 0 || machine_up > 0 {
        pending_batches.push(UsageBatch {
            hour: pending_hour,
            apps: pending_apps,
            machine_down,
            machine_up,
        });
    }
    let result = (|| -> Result<TodayView, String> {
        // 按下载与按上传各取前 200 再合并，切换排序列时不会漏掉只在某个方向靠前的应用。
        let by_down = store
            .top_apps(from, to, 200, UsageOrder::Down)
            .map_err(|e| e.to_string())?;
        let by_up = store
            .top_apps(from, to, 200, UsageOrder::Up)
            .map_err(|e| e.to_string())?;
        let mut seen = std::collections::HashSet::new();
        let mut db_apps: Vec<UsageRow> = Vec::new();
        for row in by_down.into_iter().chain(by_up.into_iter()) {
            if seen.insert(row.id.clone()) {
                db_apps.push(row);
            }
        }
        let machine = store.machine_total(from, to).map_err(|e| e.to_string())?;
        let db_hours = store.hours(from, to).map_err(|e| e.to_string())?;
        let merged = merge_today(
            db_apps,
            machine,
            db_hours,
            &pending_batches,
            from,
            to,
        );
        let slots = local_day_hour_slots(unix_now);
        let hours: Vec<f64> = slots
            .iter()
            .map(|slot| merged.hours.get(slot).copied().unwrap_or(0.0))
            .collect();
        Ok(TodayView {
            from,
            to,
            machine_down: merged.machine_down,
            machine_up: merged.machine_up,
            apps: merged
                .apps
                .into_iter()
                .map(|r| UsageViewRow {
                    id: r.id,
                    name: r.name,
                    down: r.down,
                    up: r.up,
                })
                .collect(),
            hour_slots: slots,
            hours,
            error: None,
        })
    })();
    match result {
        Ok(today) => today,
        Err(_) => {
            let mut failed = view;
            failed.error = Some("无法读取历史".into());
            failed
        }
    }
}

fn app_loop(inner: Arc<Inner>) {
    let mut client: Option<PipeClient> = None;
    let mut tracker = ProcessDeltaTracker::new(DEFAULT_KEEP_MS);
    let tracker_epoch = now_ms();
    let mut last_epoch: Option<u64> = None;
    let mut last_success: Option<Instant> = None;
    let mut last_attempt: Option<Instant> = None;
    let mut fail_streak: u32 = 0;

    loop {
        if inner.stop.load(Ordering::SeqCst) {
            break;
        }
        let live = inner.live.load(Ordering::SeqCst);
        let now = Instant::now();
        let gap = if live {
            if fail_streak >= 2 {
                APP_RETRY_AFTER_FAILURES
            } else {
                Duration::from_secs(1)
            }
        } else {
            Duration::from_secs(60)
        };
        let due = last_attempt
            .map(|t| now.saturating_duration_since(t) >= gap)
            .unwrap_or(true);
        if due {
            last_attempt = Some(now);
            if client.is_none() {
                match PipeClient::connect_default(Duration::from_millis(250)) {
                    Ok(c) => client = Some(c),
                    Err(err) => {
                        let (code, detail) = classify_connect_failure(&err);
                        set_failure(&inner, &code, detail);
                        fail_streak = fail_streak.saturating_add(1);
                    }
                }
            }
            if let Some(c) = client.as_mut() {
                match c.snapshot(Duration::from_millis(1000)) {
                    Ok(snap) => {
                        {
                            let mut app = inner.app.lock().unwrap_or_else(|p| p.into_inner());
                            app.view.etw_ok = snap.etw_ok;
                            app.view.events_lost = snap.events_lost;
                            app.view.unparsed = snap.unparsed;
                            app.view.unknown_pid = snap.unknown_pid;
                        }
                        if !snap.etw_ok {
                            client = None;
                            set_failure(
                                &inner,
                                "etw-unavailable",
                                Some("服务已连接，但 ETW 实时会话没有运行".into()),
                            );
                            fail_streak = fail_streak.saturating_add(1);
                        } else {
                            if last_epoch != Some(snap.epoch) {
                                tracker.reset();
                                last_epoch = Some(snap.epoch);
                                last_success = None;
                            }
                            let now_ms_value = now_ms();
                            let deltas =
                                tracker.advance(now_ms_value, &snap.processes, Some(tracker_epoch));
                            let groups = group_deltas(&deltas);
                            let rates: Vec<AppRate> = match last_success {
                                Some(prev) => {
                                    let span = now
                                        .saturating_duration_since(prev)
                                        .as_secs_f64()
                                        .max(0.2);
                                    app_rates(&groups, span)
                                }
                                None => Vec::new(),
                            };
                            let views: Vec<AppRateView> = rates
                                .iter()
                                .map(|r| AppRateView {
                                    id: r.id.clone(),
                                    name: r.name.clone(),
                                    path: r.path.clone(),
                                    down: r.down,
                                    up: r.up,
                                })
                                .collect();
                            {
                                let mut app = inner.app.lock().unwrap_or_else(|p| p.into_inner());
                                for g in &groups {
                                    let entry = app
                                        .pending
                                        .entry(g.identity.id.clone())
                                        .or_insert_with(|| PendingApp {
                                            name: g.identity.name.clone(),
                                            down: 0,
                                            up: 0,
                                        });
                                    entry.name = g.identity.name.clone();
                                    entry.down = entry.down.saturating_add(g.down);
                                    entry.up = entry.up.saturating_add(g.up);
                                }
                                app.view.apps = views;
                                app.view.apps_at_ms = Some(now_ms_value);
                                app.view.status = AppStatusView::ok();
                                app.view.etw_ok = true;
                                app.view.etw_error = None;
                            }
                            last_success = Some(now);
                            fail_streak = 0;
                        }
                    }
                    Err(err) => {
                        client = None;
                        let (code, detail) = classify_connect_failure(&err);
                        set_failure(&inner, &code, detail);
                        fail_streak = fail_streak.saturating_add(1);
                    }
                }
            }
        }
        let sleep = if inner.live.load(Ordering::SeqCst) { 100 } else { 250 };
        thread::sleep(Duration::from_millis(sleep));
    }
}

fn classify_connect_failure(detail: &str) -> (String, Option<String>) {
    let info = query_service_info();
    let code = if !info.installed {
        "no-service"
    } else if !info.running {
        "service-stopped"
    } else if detail.contains("访问被拒绝") {
        "access-denied"
    } else {
        "error"
    };
    (code.to_string(), Some(detail.to_string()))
}

fn set_failure(inner: &Inner, code: &str, detail: Option<String>) {
    let mut app = inner.app.lock().unwrap_or_else(|p| p.into_inner());
    app.view.status = AppStatusView {
        code: code.to_string(),
        available: false,
        detail: detail.clone(),
    };
    app.view.apps.clear();
    app.view.apps_at_ms = None;
    app.view.etw_ok = false;
    app.view.etw_error = detail;
}
