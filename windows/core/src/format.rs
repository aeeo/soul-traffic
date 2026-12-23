//! 速度与大小格式化。十进制（1000），与 macOS `Format.swift` 一致。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SpeedUnit {
    #[default]
    Bytes,
    Bits,
}

impl SpeedUnit {
    pub fn title(self) -> &'static str {
        match self {
            SpeedUnit::Bytes => "MB/s",
            SpeedUnit::Bits => "Mbps",
        }
    }
}

/// 数字与单位分开返回，界面可以把单位缩小。
pub fn speed_parts(bytes_per_second: f64, unit: SpeedUnit) -> (String, String) {
    let v = if bytes_per_second.is_finite() {
        bytes_per_second.max(0.0)
    } else {
        0.0
    };
    match unit {
        SpeedUnit::Bytes => {
            if v >= 1e6 {
                (fmt(v / 1e6, if v >= 1e7 { 0 } else { 1 }), "MB/s".into())
            } else if v >= 1e3 {
                (fmt(v / 1e3, 0), "KB/s".into())
            } else {
                (fmt(v, 0), "B/s".into())
            }
        }
        SpeedUnit::Bits => {
            let b = v * 8.0;
            if b >= 1e6 {
                (fmt(b / 1e6, if b >= 1e8 { 0 } else { 1 }), "Mbps".into())
            } else if b >= 1e3 {
                (fmt(b / 1e3, 0), "Kbps".into())
            } else {
                (fmt(b, 0), "bps".into())
            }
        }
    }
}

pub fn speed(bytes_per_second: f64, unit: SpeedUnit) -> String {
    let (value, unit) = speed_parts(bytes_per_second, unit);
    format!("{value} {unit}")
}

pub fn size_parts(bytes: f64) -> (String, String) {
    let v = if bytes.is_finite() { bytes.max(0.0) } else { 0.0 };
    if v >= 1e9 {
        (fmt(v / 1e9, if v >= 1e10 { 1 } else { 2 }), "GB".into())
    } else if v >= 1e6 {
        (fmt(v / 1e6, if v >= 1e8 { 0 } else { 1 }), "MB".into())
    } else if v >= 1e3 {
        (fmt(v / 1e3, 0), "KB".into())
    } else {
        (fmt(v, 0), "B".into())
    }
}

pub fn size(bytes: f64) -> String {
    let (value, unit) = size_parts(bytes);
    format!("{value} {unit}")
}

fn fmt(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    // 避免出现 "-0"（输入已钳到 0，这里再兜底一次）。
    if text.starts_with('-') && text[1..].chars().all(|c| c == '0' || c == '.') {
        text[1..].to_string()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_speed_matches_macos_thresholds() {
        assert_eq!(speed_parts(0.0, SpeedUnit::Bytes), ("0".into(), "B/s".into()));
        assert_eq!(speed_parts(999.4, SpeedUnit::Bytes), ("999".into(), "B/s".into()));
        assert_eq!(speed_parts(1_500.0, SpeedUnit::Bytes), ("2".into(), "KB/s".into()));
        assert_eq!(speed_parts(1_250_000.0, SpeedUnit::Bytes), ("1.2".into(), "MB/s".into()));
        assert_eq!(speed_parts(12_500_000.0, SpeedUnit::Bytes), ("12".into(), "MB/s".into()));
        assert_eq!(speed(-5.0, SpeedUnit::Bytes), "0 B/s");
    }

    #[test]
    fn bits_speed() {
        assert_eq!(speed_parts(125_000.0, SpeedUnit::Bits), ("1.0".into(), "Mbps".into()));
        assert_eq!(speed_parts(1_250_000.0, SpeedUnit::Bits), ("10.0".into(), "Mbps".into()));
        assert_eq!(speed_parts(125.0, SpeedUnit::Bits), ("1".into(), "Kbps".into()));
        assert_eq!(speed_parts(10.0, SpeedUnit::Bits), ("80".into(), "bps".into()));
    }

    #[test]
    fn sizes() {
        assert_eq!(size(0.0), "0 B");
        assert_eq!(size(2_500.0), "2 KB");
        assert_eq!(size(1_250_000.0), "1.2 MB");
        assert_eq!(size(12_500_000.0), "12.5 MB");
        assert_eq!(size(1_250_000_000.0), "1.25 GB");
        assert_eq!(size(12_500_000_000.0), "12.5 GB");
    }

    #[test]
    fn non_finite_is_zero() {
        assert_eq!(speed_parts(f64::NAN, SpeedUnit::Bytes), ("0".into(), "B/s".into()));
        assert_eq!(size_parts(f64::INFINITY), ("0".into(), "B".into()));
    }
}
