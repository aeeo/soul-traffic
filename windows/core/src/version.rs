//! 产品身份与版本。版本号在构建时从 `Sources/SoulTrafficCore/Version.swift` 读取。

pub const IDENTIFIER: &str = "soul-traffic";
pub const DISPLAY_NAME: &str = "灵魂流量";
pub const ENGLISH_NAME: &str = "Soul Traffic";
/// 与 macOS 的 `Version.swift` 保持一致，由 build.rs 注入。
pub const VERSION: &str = env!("SOUL_TRAFFIC_VERSION");
/// 机器可读报告（`--json`）的结构版本，字段只增不改。
pub const REPORT_VERSION: u32 = 1;
pub const PROTOCOL_VERSION: u32 = 1;
pub const PLATFORM: &str = "windows";
pub const LICENSE: &str = "AGPL-3.0-only";

/// 编译期校验 `reportVersion` 与代码一致；Version.swift 改了这个值必须同步改这里。
pub fn report_version_matches_build() -> bool {
    env!("SOUL_TRAFFIC_REPORT_VERSION").parse::<u32>().ok() == Some(REPORT_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_semver() {
        let parts: Vec<&str> = VERSION.split('.').collect();
        assert_eq!(parts.len(), 3, "版本号不是 x.y.z：{VERSION}");
        assert!(parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit())));
        assert_eq!(REPORT_VERSION, 1);
        assert!(report_version_matches_build());
    }
}
