use std::env;
use std::fs;
use std::path::PathBuf;

fn extract(source: &str, name: &str) -> Option<String> {
    let needle = format!("static let {name} = \"");
    let start = source.find(&needle)? + needle.len();
    let rest = &source[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn extract_number(source: &str, name: &str) -> Option<String> {
    let needle = format!("static let {name} = ");
    let start = source.find(&needle)? + needle.len();
    let rest = &source[start..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    (!digits.is_empty()).then_some(digits)
}

fn main() {
    // 版本唯一事实源是 macOS 的 Sources/SoulTrafficCore/Version.swift。
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let version_file = manifest.join("../../Sources/SoulTrafficCore/Version.swift");
    println!("cargo:rerun-if-changed={}", version_file.display());
    let source = fs::read_to_string(&version_file)
        .unwrap_or_else(|err| panic!("无法读取 {}：{err}", version_file.display()));
    let version = extract(&source, "version").expect("Version.swift 缺少 static let version");
    let report = extract_number(&source, "reportVersion").expect("Version.swift 缺少 reportVersion");
    println!("cargo:rustc-env=SOUL_TRAFFIC_VERSION={version}");
    println!("cargo:rustc-env=SOUL_TRAFFIC_REPORT_VERSION={report}");
}
