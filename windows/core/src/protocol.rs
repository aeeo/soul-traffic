//! 服务与命令行/应用之间的本机命名管道协议：一行一个 JSON 对象，只读，仅支持 `hello` / `snapshot`。
//!
//! 请求：`{"op":"hello","version":1}` 或 `{"op":"snapshot","version":1}`，最大 512 字节。
//! 响应含 `version`、`epoch`、`sampledAt`、`etwOk`、`eventsLost`、`unparsed` 与 `processes`。
//! 字段只增不改。

use std::fmt;

use serde::{Deserialize, Serialize};

pub const PIPE_NAME: &str = r"\\.\pipe\SoulTraffic.Traffic";
pub const SERVICE_NAME: &str = "SoulTrafficService";
pub const SERVICE_DISPLAY_NAME: &str = "SoulTrafficService";
pub const PROGRAM_DIR_NAME: &str = "SoulTraffic";
pub const SERVICE_EXE_NAME: &str = "soul-traffic-service.exe";
pub const REGISTRY_KEY: &str = r"SOFTWARE\SoulTraffic";
pub const ALLOWED_USERS_VALUE: &str = "AllowedUserSids";
pub const ETW_SESSION_NAME: &str = "SoulTraffic-Traffic";
/// 固定 ETW 会话 GUID（自己选定，全项目统一）。
pub const ETW_SESSION_GUID: &str = "A3C7E5D1-2B4F-4A6E-9C8D-1F2E3A4B5C6D";
/// `Microsoft-Windows-Kernel-Network` provider。
pub const KERNEL_NETWORK_PROVIDER_GUID: &str = "7DD42A49-5329-4832-8DFD-43D979153A88";

pub const MAX_REQUEST_BYTES: usize = 512;
pub const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
/// 服务端单次连接最多处理的请求数，防御本地客户端滥用。
pub const MAX_REQUESTS_PER_CONNECTION: u32 = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum Request {
    Hello { version: u32 },
    Snapshot { version: u32 },
}

impl Request {
    pub fn version(&self) -> u32 {
        match self {
            Request::Hello { version } | Request::Snapshot { version } => *version,
        }
    }

    pub fn hello() -> Self {
        Request::Hello { version: crate::version::PROTOCOL_VERSION }
    }

    pub fn snapshot() -> Self {
        Request::Snapshot { version: crate::version::PROTOCOL_VERSION }
    }

    pub fn encode(&self) -> String {
        let mut text = serde_json::to_string(self).unwrap_or_else(|_| "{}".into());
        text.push('\n');
        text
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    TooLong,
    Malformed,
    UnsupportedVersion,
    UnknownOp,
    BadResponse(String),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtocolError::TooLong => write!(f, "请求过长"),
            ProtocolError::Malformed => write!(f, "请求格式不正确"),
            ProtocolError::UnsupportedVersion => write!(f, "不支持的协议版本"),
            ProtocolError::UnknownOp => write!(f, "未知请求"),
            ProtocolError::BadResponse(m) => write!(f, "响应无法解析：{m}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

/// 解析并校验一条请求（不含换行符）。失败时给出协议错误。
pub fn parse_request(line: &str) -> Result<Request, ProtocolError> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed.len() > MAX_REQUEST_BYTES {
        return Err(ProtocolError::TooLong);
    }
    if trimmed.trim().is_empty() {
        return Err(ProtocolError::Malformed);
    }
    let value: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|_| ProtocolError::Malformed)?;
    let obj = value.as_object().ok_or(ProtocolError::Malformed)?;
    let op = obj
        .get("op")
        .and_then(|v| v.as_str())
        .ok_or(ProtocolError::Malformed)?;
    if !matches!(op, "hello" | "snapshot") {
        return Err(ProtocolError::UnknownOp);
    }
    let request: Request =
        serde_json::from_value(value).map_err(|_| ProtocolError::Malformed)?;
    if request.version() != crate::version::PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion);
    }
    Ok(request)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotProcess {
    pub pid: u32,
    /// 进程创建时间（Unix 毫秒）。与 pid 一起构成进程身份。
    pub create_time: u64,
    pub name: String,
    pub path: String,
    pub session: u32,
    /// 收到的字节数（下载）。
    pub rx: u64,
    /// 发出的字节数（上传）。
    pub tx: u64,
    pub exited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloResponse {
    pub version: u32,
    pub ok: bool,
    pub service: String,
    pub service_version: String,
    pub protocol: u32,
    /// 服务本次启动的时刻（Unix 毫秒）。服务重启后 epoch 变化，调用方需要重建基线。
    pub epoch: u64,
    pub etw_ok: bool,
    pub events_lost: u64,
    pub unparsed: u64,
    pub unknown_pid: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotResponse {
    pub version: u32,
    pub ok: bool,
    pub epoch: u64,
    /// 这次快照的采样时刻（Unix 毫秒）。
    pub sampled_at: u64,
    pub etw_ok: bool,
    pub events_lost: u64,
    pub unparsed: u64,
    pub unknown_pid: u64,
    pub processes: Vec<SnapshotProcess>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorResponse {
    pub version: u32,
    pub ok: bool,
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl ErrorResponse {
    pub fn new(error: &str, message: &str) -> Self {
        ErrorResponse {
            version: crate::version::PROTOCOL_VERSION,
            ok: false,
            error: error.into(),
            message: (!message.is_empty()).then(|| message.into()),
        }
    }
}

/// UAC helper（`soul-traffic-service.exe install/uninstall/start`）写回非提权调用方的结果。
///
/// JSON 形状固定为 `{"ok": true|false, "message": "..."}`；调用方以它展示真实成功/失败文案，
/// 文件缺失或不可解析时退回 helper 退出码。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Response {
    Hello(HelloResponse),
    Snapshot(SnapshotResponse),
    Error(ErrorResponse),
}

impl Response {
    pub fn encode(&self) -> String {
        let mut text = match self {
            Response::Hello(v) => serde_json::to_string(v),
            Response::Snapshot(v) => serde_json::to_string(v),
            Response::Error(v) => serde_json::to_string(v),
        }
        .unwrap_or_else(|_| "{\"version\":1,\"ok\":false,\"error\":\"encode\"}".into());
        text.push('\n');
        text
    }
}

/// 解析一条响应（不含换行符）。
pub fn parse_response(line: &str) -> Result<Response, ProtocolError> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return Err(ProtocolError::BadResponse("空响应".into()));
    }
    let value: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|e| ProtocolError::BadResponse(e.to_string()))?;
    let obj = value
        .as_object()
        .ok_or_else(|| ProtocolError::BadResponse("不是 JSON 对象".into()))?;
    if obj.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        let error: ErrorResponse = serde_json::from_value(value)
            .map_err(|e| ProtocolError::BadResponse(e.to_string()))?;
        return Ok(Response::Error(error));
    }
    if obj.contains_key("processes") {
        let snapshot: SnapshotResponse = serde_json::from_value(value)
            .map_err(|e| ProtocolError::BadResponse(e.to_string()))?;
        return Ok(Response::Snapshot(snapshot));
    }
    if obj.contains_key("serviceVersion") {
        let hello: HelloResponse = serde_json::from_value(value)
            .map_err(|e| ProtocolError::BadResponse(e.to_string()))?;
        return Ok(Response::Hello(hello));
    }
    Err(ProtocolError::BadResponse("缺少可识别的字段".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_round_trip_and_validation() {
        let text = Request::hello().encode();
        assert!(text.ends_with('\n'));
        assert_eq!(parse_request(&text).unwrap(), Request::hello());
        assert_eq!(
            parse_request("{\"op\":\"snapshot\",\"version\":1}\n").unwrap(),
            Request::snapshot()
        );
        assert_eq!(
            parse_request("{\"op\":\"hello\",\"version\":2}\n").unwrap_err(),
            ProtocolError::UnsupportedVersion
        );
        assert_eq!(
            parse_request("{\"op\":\"delete\",\"version\":1}\n").unwrap_err(),
            ProtocolError::UnknownOp
        );
        assert_eq!(
            parse_request("{\"op\":\"hello\",\"version\":1,\"extra\":1}\n").unwrap_err(),
            ProtocolError::Malformed
        );
        assert_eq!(parse_request("not json").unwrap_err(), ProtocolError::Malformed);
        assert_eq!(parse_request("[]").unwrap_err(), ProtocolError::Malformed);
        let long = format!("{{\"op\":\"hello\",\"version\":1,\"pad\":\"{}\"}}", "x".repeat(600));
        assert_eq!(parse_request(&long).unwrap_err(), ProtocolError::TooLong);
    }

    #[test]
    fn response_round_trip() {
        let hello = Response::Hello(HelloResponse {
            version: 1,
            ok: true,
            service: SERVICE_NAME.into(),
            service_version: "0.1.0".into(),
            protocol: 1,
            epoch: 42,
            etw_ok: true,
            events_lost: 1,
            unparsed: 2,
            unknown_pid: 3,
        });
        assert_eq!(parse_response(&hello.encode()).unwrap(), hello);

        let snapshot = Response::Snapshot(SnapshotResponse {
            version: 1,
            ok: true,
            epoch: 42,
            sampled_at: 1000,
            etw_ok: true,
            events_lost: 0,
            unparsed: 0,
            unknown_pid: 0,
            processes: vec![SnapshotProcess {
                pid: 1234,
                create_time: 999,
                name: "curl".into(),
                path: r"C:\Tools\curl.exe".into(),
                session: 1,
                rx: 10,
                tx: 20,
                exited: false,
            }],
        });
        let encoded = snapshot.encode();
        assert!(encoded.contains("\"sampledAt\":1000"));
        assert!(encoded.contains("\"createTime\":999"));
        assert_eq!(parse_response(&encoded).unwrap(), snapshot);

        let error = Response::Error(ErrorResponse::new("bad-request", "test"));
        let parsed = parse_response(&error.encode()).unwrap();
        match parsed {
            Response::Error(e) => {
                assert_eq!(e.error, "bad-request");
                assert!(!e.ok);
            }
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn garbage_response_is_rejected() {
        assert!(parse_response("").is_err());
        assert!(parse_response("{").is_err());
        assert!(parse_response("{\"version\":1,\"ok\":true}").is_err());
    }

    #[test]
    fn helper_result_json_shape() {
        let result = HelperResult {
            ok: true,
            message: "已移除当前用户，仍有 2 个允许用户；服务已重启".into(),
        };
        let text = serde_json::to_string(&result).unwrap();
        assert!(text.starts_with("{\"ok\":true,\"message\":\""), "{text}");
        assert_eq!(serde_json::from_str::<HelperResult>(&text).unwrap(), result);
    }
}
