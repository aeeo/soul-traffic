//! 时间与小时桶。小时桶按 UTC 整点对齐，与 macOS 一致。

use chrono::{DateTime, Datelike, Local, TimeZone, Utc};

/// 1601-01-01 到 1970-01-01 之间的 100ns 数。
pub const FILETIME_UNIX_EPOCH_DIFF_100NS: i64 = 116_444_736_000_000_000;

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// UTC 整点对齐的小时桶（秒）。输入为负时也向下取整。
pub fn hour_bucket(unix_secs: i64) -> i64 {
    unix_secs - unix_secs.rem_euclid(3600)
}

/// Windows FILETIME（100ns，自 1601 起）→ Unix 毫秒。早于 1970 或非法值返回 0。
pub fn filetime_to_unix_ms(filetime: i64) -> u64 {
    let delta = filetime.saturating_sub(FILETIME_UNIX_EPOCH_DIFF_100NS);
    if delta <= 0 {
        0
    } else {
        (delta / 10_000) as u64
    }
}

pub fn unix_ms_to_filetime(unix_ms: u64) -> i64 {
    FILETIME_UNIX_EPOCH_DIFF_100NS + (unix_ms as i64) * 10_000
}

pub fn unix_to_iso(secs: i64) -> String {
    DateTime::<Utc>::from_timestamp(secs, 0)
        .map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default()
}

/// 本地日历「今天」对应的小时桶范围 `[from, to)`（秒，均为 UTC 整点）。
/// 夏令时切换日会得到 23 或 25 个 3600 秒的槽。
pub fn local_day_bounds(now_unix: i64) -> (i64, i64) {
    let dt = Local
        .timestamp_opt(now_unix, 0)
        .earliest()
        .unwrap_or_else(|| Local.timestamp_opt(now_unix, 0).unwrap());
    let date = dt.date_naive();
    let start = date.and_hms_opt(0, 0, 0).expect("midnight");
    let end = date
        .checked_add_days(chrono::Days::new(1))
        .unwrap_or(date)
        .and_hms_opt(0, 0, 0)
        .expect("midnight");
    let start_ts = Local
        .from_local_datetime(&start)
        .earliest()
        .or_else(|| Local.from_local_datetime(&start).latest())
        .map(|d| d.timestamp())
        .unwrap_or(now_unix);
    let end_ts = Local
        .from_local_datetime(&end)
        .earliest()
        .or_else(|| Local.from_local_datetime(&end).latest())
        .map(|d| d.timestamp())
        .unwrap_or(now_unix + 86_400);
    let from = hour_bucket(start_ts);
    let to = hour_bucket(end_ts - 1) + 3600;
    (from, to)
}

/// 今天的小时槽起点（UTC 整点），从本地 0 点到次日 0 点。
pub fn local_day_hour_slots(now_unix: i64) -> Vec<i64> {
    let (from, to) = local_day_bounds(now_unix);
    let mut out = Vec::new();
    let mut h = from;
    while h < to {
        out.push(h);
        h += 3600;
    }
    out
}

/// 本地日期字符串，用于展示（不参与存储）。
pub fn local_date_string(now_unix: i64) -> String {
    Local
        .timestamp_opt(now_unix, 0)
        .earliest()
        .map(|d| format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hour_buckets_align_to_utc_hours() {
        assert_eq!(hour_bucket(0), 0);
        assert_eq!(hour_bucket(3599), 0);
        assert_eq!(hour_bucket(3600), 3600);
        assert_eq!(hour_bucket(3661), 3600);
        assert_eq!(hour_bucket(-1), -3600);
        assert_eq!(hour_bucket(-3600), -3600);
        assert_eq!(hour_bucket(-3601), -7200);
        // 半小时时区也按 UTC 对齐
        assert_eq!(hour_bucket(1_800), 0);
    }

    #[test]
    fn filetime_conversion() {
        assert_eq!(filetime_to_unix_ms(FILETIME_UNIX_EPOCH_DIFF_100NS), 0);
        assert_eq!(filetime_to_unix_ms(FILETIME_UNIX_EPOCH_DIFF_100NS + 10_000), 1);
        assert_eq!(filetime_to_unix_ms(FILETIME_UNIX_EPOCH_DIFF_100NS + 1_234_567_890 * 10_000), 1_234_567_890);
        assert_eq!(filetime_to_unix_ms(0), 0);
        assert_eq!(unix_ms_to_filetime(1_700_000_000_000), FILETIME_UNIX_EPOCH_DIFF_100NS + 1_700_000_000_000 * 10_000);
        assert_eq!(unix_to_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(unix_to_iso(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn local_day_is_whole_hours_and_has_23_to_25_slots() {
        // 2026-12-22 12:00:00 UTC 附近；任何时区下都应是 23–25 个整点槽，且包含当前小时。
        let now = 1_797_854_400 + 12 * 3600;
        let (from, to) = local_day_bounds(now);
        assert_eq!(from % 3600, 0);
        assert_eq!(to % 3600, 0);
        let slots = local_day_hour_slots(now);
        assert_eq!(slots.len() as i64, (to - from) / 3600);
        assert!(slots.len() == 23 || slots.len() == 24 || slots.len() == 25, "slots={}", slots.len());
        let current = hour_bucket(now);
        assert!(slots.contains(&current));
        assert!(from <= current && current < to);
    }
}
