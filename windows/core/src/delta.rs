//! 应用级速度：把服务给出的累计字节变成增量，再按可执行文件归并成应用。
//!
//! 基线语义（Windows）：服务的累计计数从「服务第一次看见该进程」开始；
//! 本模块第一次看到某个 `(pid, createTime)` 时只建基线，除非该进程的创建时间晚于 `epoch`
//! （应用开始采样的时刻），那样它累计的每个字节都发生在采样期间，首次出现就整段计入；
//! 同一个 `(pid, createTime)` 只整段计入一次。计数回退不记负数，也不把整段当增量。
//! 服务重启（epoch 变化）时调用方必须重建 tracker。

use std::collections::HashMap;

use crate::protocol::SnapshotProcess;

pub const DEFAULT_KEEP_MS: u64 = 300_000;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProcessKey {
    pub pid: u32,
    pub create_time: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessDelta {
    pub pid: u32,
    pub create_time: u64,
    pub name: String,
    pub path: String,
    pub down: u64,
    pub up: u64,
}

#[derive(Debug, Clone, Copy)]
struct Base {
    rx: u64,
    tx: u64,
    seen_ms: u64,
}

#[derive(Debug)]
pub struct ProcessDeltaTracker {
    bases: HashMap<ProcessKey, Base>,
    /// 每个 PID 最近一次按零基线整段计过的创建时间。条目数以 PID 空间为上限。
    counted: HashMap<u32, u64>,
    keep_ms: u64,
}

impl Default for ProcessDeltaTracker {
    fn default() -> Self {
        Self::new(DEFAULT_KEEP_MS)
    }
}

impl ProcessDeltaTracker {
    pub fn new(keep_ms: u64) -> Self {
        ProcessDeltaTracker {
            bases: HashMap::new(),
            counted: HashMap::new(),
            keep_ms,
        }
    }

    pub fn reset(&mut self) {
        self.bases.clear();
        self.counted.clear();
    }

    /// 输入一组进程累计值（rx = 下载，tx = 上传），返回这一次的增量。
    pub fn advance(
        &mut self,
        now_ms: u64,
        rows: &[SnapshotProcess],
        epoch_ms: Option<u64>,
    ) -> Vec<ProcessDelta> {
        let mut out = Vec::new();
        for row in rows {
            let key = ProcessKey {
                pid: row.pid,
                create_time: row.create_time,
            };
            let mut emit = |down: u64, up: u64| {
                if down > 0 || up > 0 {
                    out.push(ProcessDelta {
                        pid: row.pid,
                        create_time: row.create_time,
                        name: row.name.clone(),
                        path: row.path.clone(),
                        down,
                        up,
                    });
                }
            };
            if let Some(base) = self.bases.get(&key) {
                // 回退只更新基线，不记负数，也不整段计入。
                let down = if row.rx >= base.rx { row.rx - base.rx } else { 0 };
                let up = if row.tx >= base.tx { row.tx - base.tx } else { 0 };
                emit(down, up);
            } else if let Some(epoch) = epoch_ms {
                let started_during = row.create_time > epoch;
                let already_counted = self.counted.get(&row.pid) == Some(&row.create_time);
                if started_during && !already_counted {
                    emit(row.rx, row.tx);
                    self.counted.insert(row.pid, row.create_time);
                }
            }
            self.bases.insert(
                key,
                Base {
                    rx: row.rx,
                    tx: row.tx,
                    seen_ms: now_ms,
                },
            );
        }
        self.bases.retain(|_, base| now_ms.saturating_sub(base.seen_ms) <= self.keep_ms);
        out
    }
}

/// 应用身份；`path` 只在内存里（用于将来的图标解析），不进历史与报告。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AppIdentity {
    pub id: String,
    pub name: String,
    pub path: Option<String>,
}

/// 某个应用在一段时间内的平均速度，单位字节每秒。
#[derive(Debug, Clone, PartialEq)]
pub struct AppRate {
    pub id: String,
    pub name: String,
    pub path: Option<String>,
    pub down: f64,
    pub up: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppGroup {
    pub identity: AppIdentity,
    pub down: u64,
    pub up: u64,
}

/// 取路径里的可执行文件名（去掉 `.exe`）。两条路径分隔符都接受。
pub fn display_name_from_path(path: &str, fallback: &str) -> String {
    let base = path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .trim();
    let stem = strip_exe(base);
    if !stem.is_empty() {
        stem.to_string()
    } else {
        strip_exe(fallback.trim()).to_string()
    }
}

fn strip_exe(name: &str) -> &str {
    if name.len() > 4 && name.as_bytes()[name.len() - 4..].eq_ignore_ascii_case(b".exe") {
        &name[..name.len() - 4]
    } else {
        name
    }
}

/// `C:\Users\<name>\...` → `~\...`；其它路径原样（统一成反斜杠）。
/// NT 设备路径里的 `\Users\<name>\` 也做同样处理；`\Device\...` 前缀本身不含用户名。
pub fn portable_path(path: &str) -> String {
    let normalized = path.replace('/', "\\");
    let stripped = normalized.strip_prefix(r"\\?\").unwrap_or(&normalized);
    // 情况 1：`X:\Users\<name>\rest` 或 `X:\Users\<name>`。
    let bytes = stripped.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        let rest = &stripped[3..];
        if let Some(converted) = replace_user_segment(rest) {
            return format!("~\\{converted}");
        }
        return stripped.to_string();
    }
    // 情况 2：`\Device\HarddiskVolumeN\Users\<name>\rest`（服务若没能转成盘符路径）。
    if let Some(idx) = find_users_segment(stripped) {
        let _ = idx;
        // 找到 `\Users\` 前面的设备前缀并替换为 `~`。
        if let Some(users) = stripped.find("\\Users\\") {
            let tail = &stripped[users + 1..]; // "Users\<name>\rest"
            if let Some(converted) = replace_user_segment(tail) {
                return format!("~\\{converted}");
            }
        }
    }
    stripped.to_string()
}

fn find_users_segment(path: &str) -> Option<usize> {
    let lower = path.to_ascii_lowercase();
    lower.find("\\users\\")
}

/// 输入以 `Users\` 开头的剩余路径，返回 `<name>\` 之后的部分（没有则返回空串）。
fn replace_user_segment(rest: &str) -> Option<String> {
    let lower = rest.to_ascii_lowercase();
    if !lower.starts_with("users\\") {
        return None;
    }
    let after_users = &rest["users\\".len()..];
    let (name, tail) = match after_users.find('\\') {
        Some(idx) => (&after_users[..idx], &after_users[idx + 1..]),
        None => (after_users, ""),
    };
    if name.is_empty() {
        return None;
    }
    Some(tail.to_string())
}

/// 进程行 → 应用身份。空名称且空路径的进程返回 None（不伪造应用名）。
pub fn resolve_identity(name: &str, path: &str) -> Option<AppIdentity> {
    let path_trim = path.trim();
    let fallback = strip_exe(name.trim());
    if path_trim.is_empty() && fallback.is_empty() {
        return None;
    }
    let display = display_name_from_path(path_trim, fallback);
    if display.is_empty() {
        return None;
    }
    if !path_trim.is_empty() {
        let id = portable_path(path_trim);
        Some(AppIdentity {
            id,
            name: display,
            path: Some(path_trim.to_string()),
        })
    } else {
        Some(AppIdentity {
            id: format!("proc:{fallback}"),
            name: display,
            path: None,
        })
    }
}

pub fn group_deltas(deltas: &[ProcessDelta]) -> Vec<AppGroup> {
    let mut map: HashMap<String, AppGroup> = HashMap::new();
    for d in deltas {
        let Some(identity) = resolve_identity(&d.name, &d.path) else {
            continue;
        };
        let g = map.entry(identity.id.clone()).or_insert_with(|| AppGroup {
            identity: identity.clone(),
            down: 0,
            up: 0,
        });
        g.down = g.down.saturating_add(d.down);
        g.up = g.up.saturating_add(d.up);
    }
    let mut groups: Vec<AppGroup> = map.into_values().collect();
    groups.sort_by(|a, b| {
        let x = a.down.saturating_add(a.up);
        let y = b.down.saturating_add(b.up);
        y.cmp(&x).then_with(|| a.identity.name.cmp(&b.identity.name))
    });
    groups
}

/// 应用增量 → 平均速度，按下载加上传降序。
pub fn app_rates(groups: &[AppGroup], span_secs: f64) -> Vec<AppRate> {
    if span_secs <= 0.0 {
        return Vec::new();
    }
    let mut rates: Vec<AppRate> = groups
        .iter()
        .map(|g| AppRate {
            id: g.identity.id.clone(),
            name: g.identity.name.clone(),
            path: g.identity.path.clone(),
            down: g.down as f64 / span_secs,
            up: g.up as f64 / span_secs,
        })
        .collect();
    rates.sort_by(|a, b| {
        let x = a.down + a.up;
        let y = b.down + b.up;
        y.partial_cmp(&x)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.name.cmp(&b.name))
    });
    rates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u32, create: u64, name: &str, path: &str, rx: u64, tx: u64) -> SnapshotProcess {
        SnapshotProcess {
            pid,
            create_time: create,
            name: name.into(),
            path: path.into(),
            session: 1,
            rx,
            tx,
            exited: false,
        }
    }

    #[test]
    fn first_sight_is_baseline_and_then_diff() {
        let mut t = ProcessDeltaTracker::new(60_000);
        let rows = vec![row(100, 1_000, "chrome.exe", r"C:\Apps\chrome.exe", 1_000, 100)];
        assert!(t.advance(10_000, &rows, Some(5_000)).is_empty());
        let rows = vec![row(100, 1_000, "chrome.exe", r"C:\Apps\chrome.exe", 1_500, 130)];
        let d = t.advance(11_000, &rows, Some(5_000));
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].down, d[0].up), (500, 30));
    }

    #[test]
    fn process_started_after_epoch_is_counted_once_in_full() {
        let mut t = ProcessDeltaTracker::new(60_000);
        let rows = vec![row(200, 10_000, "curl.exe", r"C:\Tools\curl.exe", 700, 30)];
        let d = t.advance(11_000, &rows, Some(5_000));
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].down, d[0].up), (700, 30));
        // 下一次只算差值，不会再次整段计入
        let rows = vec![row(200, 10_000, "curl.exe", r"C:\Tools\curl.exe", 900, 30)];
        let d = t.advance(12_000, &rows, Some(5_000));
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].down, d[0].up), (200, 0));
    }

    #[test]
    fn counted_once_even_if_baseline_is_pruned() {
        let mut t = ProcessDeltaTracker::new(1_000);
        let rows = vec![row(300, 10_000, "a.exe", r"C:\a.exe", 50, 0)];
        assert_eq!(t.advance(11_000, &rows, Some(5_000)).len(), 1);
        // 很久没出现，基线被清理
        t.advance(20_000, &[], Some(5_000));
        assert!(t.bases.is_empty());
        let rows = vec![row(300, 10_000, "a.exe", r"C:\a.exe", 80, 0)];
        assert!(t.advance(21_000, &rows, Some(5_000)).is_empty());
    }

    #[test]
    fn counter_regression_does_not_go_negative_or_count_whole() {
        let mut t = ProcessDeltaTracker::new(60_000);
        let rows = vec![row(1, 1, "a.exe", r"C:\a.exe", 500, 500)];
        assert!(t.advance(1_000, &rows, None).is_empty());
        let rows = vec![row(1, 1, "a.exe", r"C:\a.exe", 100, 100)];
        assert!(t.advance(2_000, &rows, None).is_empty());
        let rows = vec![row(1, 1, "a.exe", r"C:\a.exe", 150, 100)];
        let d = t.advance(3_000, &rows, None);
        assert_eq!((d[0].down, d[0].up), (50, 0));
    }

    #[test]
    fn pid_reuse_with_new_create_time_gets_new_baseline() {
        let mut t = ProcessDeltaTracker::new(60_000);
        let rows = vec![row(1, 1_000, "a.exe", r"C:\a.exe", 500, 0)];
        assert!(t.advance(1_000, &rows, None).is_empty());
        let rows = vec![row(1, 2_000, "b.exe", r"C:\b.exe", 900, 0)];
        // 同一 PID 但新进程：首次出现只建基线，不把 900 当增量
        assert!(t.advance(2_000, &rows, None).is_empty());
        let rows = vec![row(1, 2_000, "b.exe", r"C:\b.exe", 950, 0)];
        let d = t.advance(3_000, &rows, None);
        assert_eq!(d[0].down, 50);
    }

    #[test]
    fn pid_reuse_after_epoch_counts_the_new_process_once() {
        let mut t = ProcessDeltaTracker::new(60_000);
        let rows = vec![row(1, 1_000, "a.exe", r"C:\a.exe", 500, 0)];
        assert!(t.advance(1_000, &rows, None).is_empty());
        let rows = vec![row(1, 2_000, "b.exe", r"C:\b.exe", 900, 0)];
        // 新进程创建于采样开始（1500）之后，首次出现就整段计入；旧进程的基线不沿用。
        let d = t.advance(2_000, &rows, Some(1_500));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].down, 900);
        let rows = vec![row(1, 2_000, "b.exe", r"C:\b.exe", 950, 0)];
        let d = t.advance(3_000, &rows, Some(1_500));
        assert_eq!(d[0].down, 50);
    }

    #[test]
    fn exited_process_final_delta_is_counted() {
        let mut t = ProcessDeltaTracker::new(60_000);
        let rows = vec![row(7, 1, "a.exe", r"C:\a.exe", 100, 0)];
        assert!(t.advance(1_000, &rows, None).is_empty());
        let mut exited = row(7, 1, "a.exe", r"C:\a.exe", 160, 10);
        exited.exited = true;
        let d = t.advance(2_000, &[exited], None);
        assert_eq!((d[0].down, d[0].up), (60, 10));
    }

    #[test]
    fn portable_paths_hide_user_name() {
        assert_eq!(
            portable_path(r"C:\Users\alice\AppData\Local\Programs\app.exe"),
            r"~\AppData\Local\Programs\app.exe"
        );
        assert_eq!(portable_path(r"C:\Users\alice\app.exe"), r"~\app.exe");
        assert_eq!(portable_path(r"C:\Program Files\App\app.exe"), r"C:\Program Files\App\app.exe");
        assert_eq!(portable_path(r"\\?\C:\Users\alice\x.exe"), r"~\x.exe");
        assert_eq!(portable_path(r"\Device\HarddiskVolume3\Users\alice\x.exe"), r"~\x.exe");
        assert_eq!(portable_path("C:/Users/alice/x.exe"), r"~\x.exe");
        assert!(!portable_path(r"C:\Users\alice\x.exe").contains("alice"));
        // 名字里带 Users 但不是用户目录的路径不被误改
        assert_eq!(portable_path(r"C:\MyUsers\alice\x.exe"), r"C:\MyUsers\alice\x.exe");
    }

    #[test]
    fn names_and_identities() {
        assert_eq!(display_name_from_path(r"C:\Apps\chrome.exe", ""), "chrome");
        assert_eq!(display_name_from_path("", "svchost.EXE"), "svchost");
        assert_eq!(display_name_from_path(r"C:\Apps\WeChat.exe", ""), "WeChat");
        assert!(resolve_identity("", "").is_none());
        let id = resolve_identity("curl.exe", r"C:\Tools\curl.exe").unwrap();
        assert_eq!(id.id, r"C:\Tools\curl.exe");
        assert_eq!(id.name, "curl");
        let fallback = resolve_identity("weird", "").unwrap();
        assert_eq!(fallback.id, "proc:weird");
        assert_eq!(fallback.name, "weird");
    }

    #[test]
    fn groups_by_executable_across_pids() {
        let deltas = vec![
            ProcessDelta { pid: 1, create_time: 1, name: "chrome.exe".into(), path: r"C:\Apps\chrome.exe".into(), down: 100, up: 10 },
            ProcessDelta { pid: 2, create_time: 2, name: "chrome.exe".into(), path: r"C:\Apps\chrome.exe".into(), down: 50, up: 5 },
            ProcessDelta { pid: 3, create_time: 3, name: "".into(), path: "".into(), down: 999, up: 0 },
        ];
        let groups = group_deltas(&deltas);
        assert_eq!(groups.len(), 1);
        assert_eq!((groups[0].down, groups[0].up), (150, 15));
        let rates = app_rates(&groups, 2.0);
        assert_eq!(rates[0].down, 75.0);
        assert_eq!(rates[0].up, 7.5);
        assert_eq!(rates[0].name, "chrome");
    }
}
