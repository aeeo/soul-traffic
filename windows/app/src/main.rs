//! 灵魂流量（Windows）：托盘常驻 + 小浮窗 + 小面板。Tauri 2 + Rust，本地 HTML/CSS/JS 前端。
//!
//! 启动参数：
//!   --demo         假数据，不读系统、不写数据库、不连接服务
//!   --show-panel   启动后直接显示面板（可与 --demo 组合，便于验收）
//!
//! 正常无参数启动：托盘常驻，不显示面板；浮窗按偏好显示。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg(windows)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Manager, PhysicalPosition, Position, Size, State, WebviewUrl, WebviewWindowBuilder,
    WindowEvent,
};

use soul_traffic_core::collector::{
    AppRateView, AppStatusView, Collector, ServiceView, SpeedView, TodayView, UiSnapshot,
    UsageViewRow,
};
use soul_traffic_core::config::Config;
use soul_traffic_core::format::{speed_parts, SpeedUnit};
use soul_traffic_core::timeutil::{local_day_bounds, local_day_hour_slots, now_ms, now_unix};
use soul_traffic_core::version::{DISPLAY_NAME, VERSION};
use soul_traffic_core::win;

const PANEL: &str = "panel";
const FLOAT: &str = "float";
const TRAY_ID: &str = "main";

#[derive(Clone, Copy)]
struct LaunchFlags {
    demo: bool,
    show_panel: bool,
}

fn parse_flags() -> LaunchFlags {
    let args: Vec<String> = std::env::args().skip(1).collect();
    LaunchFlags {
        demo: args.iter().any(|a| a == "--demo"),
        show_panel: args.iter().any(|a| a == "--show-panel"),
    }
}

// MARK: 演示数据

const DEMO_APPS: [(&str, f64, f64); 10] = [
    ("Microsoft Edge", 0.26, 0.06),
    ("Google Chrome", 0.19, 0.07),
    ("微信", 0.12, 0.30),
    ("Visual Studio Code", 0.10, 0.10),
    ("Docker Desktop", 0.09, 0.04),
    ("Steam", 0.08, 0.02),
    ("OneDrive", 0.06, 0.70),
    ("Windows Update", 0.05, 0.01),
    ("Spotify", 0.03, 0.02),
    ("Zoom", 0.02, 0.45),
];

const DEMO_HOURS: [f64; 24] = [
    0.16, 0.08, 0.05, 0.04, 0.04, 0.07, 0.22, 0.55, 0.80, 0.60, 0.55, 0.65, 0.85, 0.70, 0.55,
    0.55, 0.60, 0.75, 0.85, 0.90, 1.00, 1.10, 1.00, 0.55,
];

fn demo_rates(sec: u64) -> (f64, f64) {
    let s = sec as f64;
    let down = 4_200_000.0
        + 1_800_000.0 * (s * 0.31).sin()
        + 900_000.0 * (s * 0.73 + 1.1).sin()
        + if sec % 19 == 0 { 2_800_000.0 } else { 0.0 };
    let up = 640_000.0
        + 210_000.0 * (s * 0.27 + 0.6).sin()
        + 120_000.0 * (s * 0.9).sin().abs();
    (down.max(0.0), up.max(0.0))
}

struct DemoEngine {
    start: Instant,
}

impl DemoEngine {
    fn new() -> Self {
        DemoEngine {
            start: Instant::now(),
        }
    }

    fn snapshot(&self) -> UiSnapshot {
        let t = self.start.elapsed().as_secs();
        let now = now_ms();
        let (total_down, total_up) = demo_rates(t);
        let history = |offset: u64, down: bool| -> Vec<f64> {
            let mut values = Vec::with_capacity(60);
            for i in 0..60u64 {
                let sec = t.saturating_sub(59 - i);
                let (d, u) = demo_rates(sec);
                values.push(if down { d } else { u });
            }
            let _ = offset;
            values
        };
        let s = t as f64;
        let mut apps: Vec<AppRateView> = DEMO_APPS
            .iter()
            .enumerate()
            .map(|(i, (name, weight, up_ratio))| {
                let factor = 1.0 + 0.35 * (s * 0.4 + i as f64 * 0.9).sin();
                let down = total_down * weight * factor;
                let up = down * up_ratio;
                AppRateView {
                    id: format!("demo:{}", name.to_lowercase().replace(' ', "-")),
                    name: (*name).to_string(),
                    path: None,
                    down,
                    up,
                }
            })
            .collect();
        apps.sort_by(|a, b| {
            let x = a.down + a.up;
            let y = b.down + b.up;
            y.partial_cmp(&x)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.name.cmp(&b.name))
        });

        let unix_now = now_unix();
        let (from, to) = local_day_bounds(unix_now);
        let slots = local_day_hour_slots(unix_now);
        let hours: Vec<f64> = (0..slots.len())
            .map(|i| DEMO_HOURS[i % 24] * 1.05e8)
            .collect();
        let day_total: f64 = hours.iter().sum();
        let machine_down = (day_total * 0.82) as u64;
        let machine_up = (day_total * 0.18) as u64;
        let cumulative = machine_down + machine_up;
        let today_apps: Vec<UsageViewRow> = DEMO_APPS
            .iter()
            .map(|(name, weight, _)| UsageViewRow {
                id: format!("demo:{}", name.to_lowercase().replace(' ', "-")),
                name: (*name).to_string(),
                down: (cumulative as f64 * 0.86 * weight) as u64,
                up: (cumulative as f64 * 0.14 * weight) as u64,
            })
            .collect();

        UiSnapshot {
            demo: true,
            total: SpeedView {
                down: total_down,
                up: total_up,
                at_ms: now,
            },
            down_history: history(0, true),
            up_history: history(0, false),
            apps,
            apps_at_ms: Some(now),
            app_status: AppStatusView {
                code: "ok".into(),
                available: true,
                detail: None,
            },
            app_sampling_ok: true,
            store_error: None,
            machine_error: None,
            service: ServiceView {
                installed: true,
                running: true,
                state: "running".into(),
                pid: None,
                etw_ok: true,
                events_lost: 0,
                unparsed: 0,
                unknown_pid: 0,
                allowed_users: Vec::new(),
                program_exists: true,
                installed_version: Some(VERSION.into()),
                etw_error: None,
            },
            today: TodayView {
                from,
                to,
                machine_down,
                machine_up,
                apps: today_apps,
                hour_slots: slots,
                hours,
                error: None,
            },
        }
    }
}

// MARK: 应用状态

enum Engine {
    Live(Arc<Collector>),
    Demo(DemoEngine),
}

struct AppState {
    config: Mutex<Config>,
    engine: Engine,
    demo: bool,
    service_message: Mutex<Option<String>>,
    service_busy: AtomicBool,
    open_settings: AtomicBool,
    last_float_save: Mutex<Option<Instant>>,
}

impl AppState {
    fn snapshot(&self) -> UiSnapshot {
        match &self.engine {
            Engine::Live(collector) => collector.snapshot(),
            Engine::Demo(demo) => demo.snapshot(),
        }
    }

    fn set_live(&self, on: bool) {
        if let Engine::Live(collector) = &self.engine {
            collector.set_live(on);
        }
    }

    fn save_config(&self) {
        if self.demo {
            return;
        }
        let config = self.config.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let _ = config.save_default();
    }

    fn shutdown(&self) {
        if let Engine::Live(collector) = &self.engine {
            collector.stop();
        }
        self.save_config();
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InfoView {
    version: String,
    demo: bool,
    config: Config,
    autostart: bool,
    service_busy: bool,
    service_message: Option<String>,
    open_settings: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FrontendState {
    snapshot: UiSnapshot,
    info: InfoView,
}

// MARK: 窗口与托盘

fn panel_visible(app: &AppHandle) -> bool {
    app.get_webview_window(PANEL)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

fn hide_panel_now(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(PANEL) {
        let _ = window.hide();
    }
    if let Some(state) = app.try_state::<AppState>() {
        state.set_live(false);
    }
}

fn default_panel_position(app: &AppHandle) -> (i32, i32) {
    if let Ok(Some(monitor)) = app.primary_monitor() {
        let pos = monitor.position();
        let size = monitor.size();
        let scale = monitor.scale_factor();
        let width = 420.0 * scale;
        let height = 600.0 * scale;
        let x = pos.x as f64 + size.width as f64 - width - 12.0;
        let y = pos.y as f64 + size.height as f64 - height - 76.0;
        return (x.max(0.0) as i32, y.max(0.0) as i32);
    }
    (100, 100)
}

fn show_panel(app: &AppHandle, anchor: Option<(f64, f64, u32, u32)>) {
    let Some(window) = app.get_webview_window(PANEL) else {
        return;
    };
    if let Ok(size) = window.outer_size() {
        let w = size.width as f64;
        let h = size.height as f64;
        let (x, y) = match anchor {
            Some((ax, ay, aw, ah)) => {
                let x = ax + aw as f64 - w;
                let mut y = ay - h - 8.0;
                if y < 0.0 {
                    y = ay + ah as f64 + 8.0;
                }
                (x, y)
            }
            None => {
                let (x, y) = default_panel_position(app);
                (x as f64, y as f64)
            }
        };
        let _ = window.set_position(PhysicalPosition::new(x as i32, y as i32));
    }
    let _ = window.show();
    let _ = window.set_focus();
    if let Some(state) = app.try_state::<AppState>() {
        state.set_live(true);
    }
}

fn toggle_panel(app: &AppHandle, anchor: Option<(f64, f64, u32, u32)>) {
    if panel_visible(app) {
        hide_panel_now(app);
    } else {
        show_panel(app, anchor);
    }
}

fn set_float_visible(app: &AppHandle, show: bool) -> Result<(), String> {
    let state = app
        .try_state::<AppState>()
        .ok_or_else(|| "应用状态尚未初始化".to_string())?;
    let position = {
        let mut config = state.config.lock().unwrap_or_else(|p| p.into_inner());
        config.show_float = show;
        (config.float_x, config.float_y)
    };
    state.save_config();
    if show {
        if let Some(window) = app.get_webview_window(FLOAT) {
            if let (Some(x), Some(y)) = position {
                let _ = window.set_position(PhysicalPosition::new(x, y));
            }
        }
        show_float_no_activate(app);
    } else {
        hide_float_window(app);
    }
    Ok(())
}

/// 显示浮窗但不激活它：面板打开时切换浮窗不应把焦点抢走。
fn show_float_no_activate(app: &AppHandle) {
    let Some(window) = app.get_webview_window(FLOAT) else {
        return;
    };
    if let Ok(hwnd) = window.hwnd() {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE,
            );
        }
    } else {
        let _ = window.show();
    }
}

/// 浮窗的显示/隐藏都走原生 ShowWindow，不激活窗口；这与 Tauri 内部的可见性标记分离，
/// 所以不要对浮窗调用 Tauri 的 show/hide/is_visible。
fn hide_float_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window(FLOAT) else {
        return;
    };
    if let Ok(hwnd) = window.hwnd() {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
            );
        }
    } else {
        let _ = window.hide();
    }
}

fn shutdown_app(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.shutdown();
    }
}

// MARK: Tauri 命令

#[tauri::command]
fn get_state(state: State<'_, AppState>) -> FrontendState {
    let config = state.config.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let info = InfoView {
        version: VERSION.to_string(),
        demo: state.demo,
        config,
        autostart: if state.demo {
            false
        } else {
            win::autostart_enabled()
        },
        service_busy: state.service_busy.load(Ordering::SeqCst),
        service_message: state
            .service_message
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone(),
        open_settings: state.open_settings.load(Ordering::SeqCst),
    };
    FrontendState {
        snapshot: state.snapshot(),
        info,
    }
}

#[tauri::command]
fn set_unit(state: State<'_, AppState>, unit: String) -> Result<(), String> {
    let parsed = match unit.as_str() {
        "bytes" => SpeedUnit::Bytes,
        "bits" => SpeedUnit::Bits,
        _ => return Err(format!("未知速度单位：{unit}")),
    };
    {
        let mut config = state.config.lock().unwrap_or_else(|p| p.into_inner());
        if config.speed_unit == parsed {
            return Ok(());
        }
        config.speed_unit = parsed;
    }
    state.save_config();
    Ok(())
}

#[tauri::command]
fn set_show_float(app: AppHandle, show: bool) -> Result<(), String> {
    set_float_visible(&app, show)
}

#[tauri::command]
fn hide_float(app: AppHandle) -> Result<(), String> {
    set_float_visible(&app, false)
}

#[tauri::command]
fn hide_panel(app: AppHandle) {
    hide_panel_now(&app);
}

#[tauri::command]
fn start_drag(window: tauri::WebviewWindow) -> Result<(), String> {
    window.start_dragging().map_err(|e| e.to_string())
}

#[tauri::command]
fn set_autostart(state: State<'_, AppState>, on: bool) -> Result<(), String> {
    if state.demo {
        return Err("演示模式不修改系统设置".into());
    }
    let exe = std::env::current_exe().map_err(|e| format!("无法定位当前程序：{e}"))?;
    win::set_autostart(on, &exe)
}

#[tauri::command]
fn service_action(app: AppHandle, action: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.demo {
        return Err("演示模式不连接或安装服务".into());
    }
    if state.service_busy.swap(true, Ordering::SeqCst) {
        return Err("正在等待上一个服务操作完成".into());
    }
    *state.service_message.lock().unwrap_or_else(|p| p.into_inner()) = None;
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let result = match action.as_str() {
            "install" => win::install_service_interactive(),
            "uninstall" => win::uninstall_service_interactive(),
            "start" => win::start_service_interactive(),
            other => Err(format!("未知服务操作：{other}")),
        };
        if let Some(state) = handle.try_state::<AppState>() {
            *state.service_message.lock().unwrap_or_else(|p| p.into_inner()) = Some(match result {
                Ok(message) => message,
                Err(err) => err,
            });
            state.service_busy.store(false, Ordering::SeqCst);
        }
    });
    Ok(())
}

#[tauri::command]
fn ack_open_settings(state: State<'_, AppState>) {
    state.open_settings.store(false, Ordering::SeqCst);
}

#[tauri::command]
fn quit(app: AppHandle) {
    shutdown_app(&app);
    app.exit(0);
}

// MARK: 启动

fn setup(app: &mut tauri::App, flags: LaunchFlags) -> Result<(), Box<dyn std::error::Error>> {
    let (config, config_error) = Config::load_default();
    let demo = flags.demo;
    let engine = if demo {
        Engine::Demo(DemoEngine::new())
    } else {
        Engine::Live(Collector::start_default())
    };
    let initial_show_float = config.show_float;
    let initial_float_position = (config.float_x, config.float_y);
    app.manage(AppState {
        config: Mutex::new(config),
        engine,
        demo,
        service_message: Mutex::new(config_error),
        service_busy: AtomicBool::new(false),
        open_settings: AtomicBool::new(false),
        last_float_save: Mutex::new(None),
    });

    // 面板：无边框、无任务栏、透明圆角、点击外部或再点托盘收起。
    let panel = WebviewWindowBuilder::new(app, PANEL, WebviewUrl::App("index.html".into()))
        .title(DISPLAY_NAME)
        .inner_size(420.0, 600.0)
        .resizable(false)
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .skip_taskbar(true)
        .visible(false)
        .focused(false)
        .build()?;
    {
        let handle = app.handle().clone();
        panel.on_window_event(move |event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                hide_panel_now(&handle);
            }
            WindowEvent::Focused(false) => {
                let busy = handle
                    .try_state::<AppState>()
                    .map(|state| state.service_busy.load(Ordering::SeqCst))
                    .unwrap_or(false);
                if !busy {
                    hide_panel_now(&handle);
                }
            }
            _ => {}
        });
    }

    // 小浮窗：透明、置顶、无任务栏、不抢焦点、可拖动、可关闭。
    let float = WebviewWindowBuilder::new(app, FLOAT, WebviewUrl::App("float.html".into()))
        .title("SoulTrafficFloat")
        .inner_size(196.0, 88.0)
        .resizable(false)
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        .focused(false)
        .focusable(false)
        .build()?;
    if let (Some(x), Some(y)) = initial_float_position {
        let _ = float.set_position(PhysicalPosition::new(x, y));
    }
    {
        let handle = app.handle().clone();
        float.on_window_event(move |event| match event {
            WindowEvent::Moved(position) => {
                if let Some(state) = handle.try_state::<AppState>() {
                    {
                        let mut config = state.config.lock().unwrap_or_else(|p| p.into_inner());
                        config.float_x = Some(position.x);
                        config.float_y = Some(position.y);
                    }
                    let mut last = state.last_float_save.lock().unwrap_or_else(|p| p.into_inner());
                    let should_save = last
                        .map(|t| t.elapsed() >= Duration::from_secs(1))
                        .unwrap_or(true);
                    if should_save {
                        *last = Some(Instant::now());
                        drop(last);
                        state.save_config();
                    }
                }
            }
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = set_float_visible(&handle, false);
            }
            _ => {}
        });
    }

    // 托盘：左键打开/关闭面板，右键菜单（面板、浮窗、服务状态与设置、退出）。
    let panel_item = MenuItem::with_id(app, "toggle_panel", "打开/关闭面板", true, None::<&str>)?;
    let float_item = MenuItem::with_id(app, "toggle_float", "显示/隐藏浮窗", true, None::<&str>)?;
    let settings_item =
        MenuItem::with_id(app, "open_settings", "服务状态与设置", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, "quit", "退出灵魂流量", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[&panel_item, &float_item, &settings_item, &separator, &quit_item],
    )?;
    let tray_icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;
    let tray_app = app.handle().clone();
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(tray_icon)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip(DISPLAY_NAME)
        .on_menu_event(move |handle, event| match event.id().as_ref() {
            "toggle_panel" => toggle_panel(handle, None),
            "toggle_float" => {
                let show = handle
                    .try_state::<AppState>()
                    .map(|state| state.config.lock().unwrap_or_else(|p| p.into_inner()).show_float)
                    .unwrap_or(false);
                let _ = set_float_visible(handle, !show);
            }
            "open_settings" => {
                if let Some(state) = handle.try_state::<AppState>() {
                    state.open_settings.store(true, Ordering::SeqCst);
                }
                show_panel(handle, None);
            }
            "quit" => {
                shutdown_app(handle);
                handle.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(move |tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                rect,
                ..
            } = event
            {
                let anchor = match (rect.position, rect.size) {
                    (Position::Physical(p), Size::Physical(s)) => {
                        Some((p.x as f64, p.y as f64, s.width, s.height))
                    }
                    (Position::Logical(p), Size::Logical(s)) => {
                        Some((p.x, p.y, s.width as u32, s.height as u32))
                    }
                    _ => None,
                };
                toggle_panel(tray.app_handle(), anchor);
            }
        })
        .build(app)?;

    // 托盘 tooltip 每秒显示当前上下行速度。
    {
        let tip_app = tray_app;
        std::thread::Builder::new()
            .name("soul-traffic-tooltip".into())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_secs(1));
                let Some(state) = tip_app.try_state::<AppState>() else {
                    continue;
                };
                let unit = state
                    .config
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .speed_unit;
                let snapshot = state.snapshot();
                let (down_value, down_unit) = speed_parts(snapshot.total.down, unit);
                let (up_value, up_unit) = speed_parts(snapshot.total.up, unit);
                let suffix = if snapshot.demo { "（演示）" } else { "" };
                let text = format!(
                    "{DISPLAY_NAME} ↓ {down_value} {down_unit} ↑ {up_value} {up_unit}{suffix}"
                );
                if let Some(tray) = tip_app.tray_by_id(TRAY_ID) {
                    let _ = tray.set_tooltip(Some(text));
                }
            })
            .expect("spawn tooltip thread");
    }

    if initial_show_float {
        show_float_no_activate(app.handle());
    }
    if flags.show_panel {
        show_panel(app.handle(), None);
    }
    Ok(())
}

fn main() {
    let flags = parse_flags();
    let app = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            get_state,
            set_unit,
            set_show_float,
            hide_float,
            hide_panel,
            start_drag,
            set_autostart,
            service_action,
            ack_open_settings,
            quit
        ])
        .setup(move |app| setup(app, flags))
        .build(tauri::generate_context!())
        .expect("无法启动 SoulTraffic");
    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            shutdown_app(app_handle);
        }
    });
}
