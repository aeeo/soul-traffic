//! 本机命名管道客户端与服务端（Windows）。协议见 `protocol.rs`。

#![cfg(windows)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY,
    GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_MODE, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::IO::{CancelIoEx, CancelSynchronousIo, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientSessionId,
    GetNamedPipeServerProcessId, WaitNamedPipeW, NAMED_PIPE_MODE, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThreadId, OpenThread, ResetEvent, WaitForSingleObject, THREAD_TERMINATE,
};

use crate::protocol::{
    parse_request, parse_response, ErrorResponse, HelloResponse, Request, Response,
    SnapshotResponse, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, MAX_REQUESTS_PER_CONNECTION, PIPE_NAME,
};
use crate::win::{pipe_sddl, OwnedSecurityDescriptor};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn win32_code(err: &windows::core::Error) -> u32 {
    (err.code().0 as u32) & 0xFFFF
}

fn is_pending(err: &windows::core::Error) -> bool {
    win32_code(err) == 997
}

/// 等待重叠 I/O 完成；超时则取消，并等到内核确认 I/O 终止后才返回。
///
/// `overlapped`（以及调用方栈上的读/写缓冲区）只在本次调用期间有效，所以取消后必须
/// 用 `GetOverlappedResult(..., true)` 等完成，不能把仍被内核引用的 OVERLAPPED 留在栈上。
fn wait_for_io_or_cancel(
    handle: HANDLE,
    event: HANDLE,
    overlapped: &OVERLAPPED,
    wait_ms: u32,
) -> bool {
    let waited = unsafe { WaitForSingleObject(event, wait_ms) };
    if waited == WAIT_OBJECT_0 {
        return true;
    }
    unsafe {
        let _ = CancelIoEx(handle, Some(overlapped));
        let mut transferred = 0u32;
        let _ = GetOverlappedResult(handle, overlapped, &mut transferred, true);
    }
    false
}

// MARK: 客户端

pub struct PipeClient {
    handle: HANDLE,
    event: HANDLE,
    pipe_name: String,
}

impl PipeClient {
    pub fn connect_default(timeout: Duration) -> Result<Self, String> {
        Self::connect(PIPE_NAME, timeout)
    }

    pub fn connect(pipe_name: &str, timeout: Duration) -> Result<Self, String> {
        let wide_name = wide(pipe_name);
        let start = Instant::now();
        let deadline = start + timeout;
        let last_error: String = loop {
            let flags = FILE_FLAGS_AND_ATTRIBUTES(
                FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0,
            );
            let result = unsafe {
                CreateFileW(
                    PCWSTR(wide_name.as_ptr()),
                    (GENERIC_READ.0) | (GENERIC_WRITE.0),
                    FILE_SHARE_MODE(0),
                    None,
                    OPEN_EXISTING,
                    flags,
                    None,
                )
            };
            match result {
                Ok(handle) => {
                    let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
                        .map_err(|e| format!("无法创建管道事件：{e}"))?;
                    return Ok(PipeClient {
                        handle,
                        event,
                        pipe_name: pipe_name.to_string(),
                    });
                }
                Err(err) => {
                    let code = win32_code(&err);
                    if code == ERROR_ACCESS_DENIED.0 {
                        return Err(format!(
                            "管道访问被拒绝（当前用户不在服务的允许列表里，或服务 DACL 拒绝）"
                        ));
                    }
                    if code != ERROR_FILE_NOT_FOUND.0 && code != ERROR_PIPE_BUSY.0 {
                        return Err(format!("连接服务管道失败：{err}"));
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        break format!("{err}");
                    }
                    let remaining = deadline.saturating_duration_since(now).as_millis().min(u32::MAX as u128) as u32;
                    if code == ERROR_PIPE_BUSY.0 {
                        unsafe {
                            let _ = WaitNamedPipeW(PCWSTR(wide_name.as_ptr()), remaining);
                        }
                    } else {
                        thread::sleep(Duration::from_millis(25.min(remaining as u64).max(1)));
                    }
                }
            }
        };
        Err(format!("服务未运行或管道不可用：{last_error}"))
    }

    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    pub fn server_process_id(&self) -> Option<u32> {
        let mut pid = 0u32;
        unsafe {
            GetNamedPipeServerProcessId(self.handle, &mut pid).ok()?;
        }
        (pid != 0).then_some(pid)
    }

    /// 发送一个请求并读取一行响应。每次请求最多等 `timeout`。
    pub fn request(&mut self, request: &Request, timeout: Duration) -> Result<Response, String> {
        let line = request.encode();
        self.write_all(line.as_bytes(), timeout)?;
        let line = self.read_line(timeout)?;
        parse_response(&line).map_err(|e| e.to_string())
    }

    pub fn hello(&mut self, timeout: Duration) -> Result<HelloResponse, String> {
        match self.request(&Request::hello(), timeout)? {
            Response::Hello(hello) => {
                if hello.version != crate::version::PROTOCOL_VERSION {
                    return Err(format!("服务协议版本不支持：{}", hello.version));
                }
                if !hello.ok {
                    return Err("服务拒绝了 hello".into());
                }
                Ok(hello)
            }
            Response::Error(err) => Err(format!("服务错误：{}", err.message.unwrap_or(err.error))),
            Response::Snapshot(_) => Err("服务返回了意外的 snapshot 响应".into()),
        }
    }

    pub fn snapshot(&mut self, timeout: Duration) -> Result<SnapshotResponse, String> {
        match self.request(&Request::snapshot(), timeout)? {
            Response::Snapshot(snapshot) => {
                if snapshot.version != crate::version::PROTOCOL_VERSION {
                    return Err(format!("服务协议版本不支持：{}", snapshot.version));
                }
                if !snapshot.ok {
                    return Err("服务拒绝了 snapshot".into());
                }
                Ok(snapshot)
            }
            Response::Error(err) => Err(format!("服务错误：{}", err.message.unwrap_or(err.error))),
            Response::Hello(_) => Err("服务返回了意外的 hello 响应".into()),
        }
    }

    fn write_all(&mut self, mut data: &[u8], timeout: Duration) -> Result<(), String> {
        while !data.is_empty() {
            let chunk_len = data.len().min(64 * 1024);
            let (chunk, rest) = data.split_at(chunk_len);
            let mut overlapped = OVERLAPPED {
                hEvent: self.event,
                ..Default::default()
            };
            unsafe {
                let _ = ResetEvent(self.event);
                match WriteFile(self.handle, Some(chunk), None, Some(&mut overlapped)) {
                    Ok(()) => {}
                    Err(err) if is_pending(&err) => {
                        let wait_ms = timeout.as_millis().min(u32::MAX as u128) as u32;
                        if !wait_for_io_or_cancel(self.handle, self.event, &overlapped, wait_ms) {
                            return Err("写服务管道超时".into());
                        }
                    }
                    Err(err) => return Err(format!("写服务管道失败：{err}")),
                }
                let mut written = 0u32;
                GetOverlappedResult(self.handle, &overlapped, &mut written, false)
                    .map_err(|e| format!("写服务管道失败：{e}"))?;
                if written == 0 {
                    return Err("写服务管道失败：写入 0 字节".into());
                }
                data = rest;
            }
        }
        Ok(())
    }

    fn read_line(&mut self, timeout: Duration) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        let mut buffer: Vec<u8> = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("读取服务响应超时".into());
            }
            let mut chunk = [0u8; 4096];
            let mut overlapped = OVERLAPPED {
                hEvent: self.event,
                ..Default::default()
            };
            unsafe {
                let _ = ResetEvent(self.event);
                match ReadFile(self.handle, Some(&mut chunk), None, Some(&mut overlapped)) {
                    Ok(()) => {}
                    Err(err) if is_pending(&err) => {
                        let wait_ms = remaining.as_millis().min(u32::MAX as u128) as u32;
                        if !wait_for_io_or_cancel(self.handle, self.event, &overlapped, wait_ms) {
                            return Err("读取服务响应超时".into());
                        }
                    }
                    Err(err) => return Err(format!("读取服务响应失败：{err}")),
                }
                let mut read = 0u32;
                GetOverlappedResult(self.handle, &overlapped, &mut read, false)
                    .map_err(|e| format!("读取服务响应失败：{e}"))?;
                if read == 0 {
                    return Err("服务关闭了连接".into());
                }
                buffer.extend_from_slice(&chunk[..read as usize]);
            }
            if let Some(pos) = buffer.iter().position(|&b| b == b'\n') {
                let line = String::from_utf8_lossy(&buffer[..pos]).into_owned();
                return Ok(line);
            }
            if buffer.len() > MAX_RESPONSE_BYTES {
                return Err("服务响应过长".into());
            }
        }
    }
}

impl Drop for PipeClient {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
            let _ = CloseHandle(self.event);
        }
    }
}

// MARK: 服务端

pub trait SnapshotProvider: Send + Sync {
    fn hello(&self) -> HelloResponse;
    fn snapshot(&self, client_session: u32) -> SnapshotResponse;
}

const PIPE_INSTANCES: u32 = 4;

/// HANDLE 只是内核对象句柄，跨线程传引用本身是安全的（管道服务端就是这样设计的）。
struct SendHandle(HANDLE);
unsafe impl Send for SendHandle {}
impl SendHandle {
    fn get(&self) -> HANDLE {
        self.0
    }
}

pub struct PipeServer {
    stop: Arc<AtomicBool>,
    handles: Vec<HANDLE>,
    threads: Vec<JoinHandle<()>>,
    thread_ids: Arc<Mutex<Vec<u32>>>,
}

impl PipeServer {
    pub fn start(
        pipe_name: &str,
        allowed_users: &[String],
        provider: Arc<dyn SnapshotProvider>,
    ) -> Result<Self, String> {
        let sddl = pipe_sddl(allowed_users);
        let sd = OwnedSecurityDescriptor::from_sddl(&sddl)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.ptr.0,
            bInheritHandle: false.into(),
        };
        let wide_name = wide(pipe_name);
        let mut handles = Vec::new();
        for index in 0..PIPE_INSTANCES {
            let mut open_mode = PIPE_ACCESS_DUPLEX.0;
            if index == 0 {
                open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE.0;
            }
            let pipe_mode = NAMED_PIPE_MODE(
                PIPE_TYPE_BYTE.0
                    | PIPE_READMODE_BYTE.0
                    | PIPE_WAIT.0
                    | PIPE_REJECT_REMOTE_CLIENTS.0,
            );
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(wide_name.as_ptr()),
                    FILE_FLAGS_AND_ATTRIBUTES(open_mode),
                    pipe_mode,
                    PIPE_INSTANCES,
                    64 * 1024,
                    4096,
                    0,
                    Some(&sa),
                )
            };
            if handle.is_invalid() {
                let code = unsafe { GetLastError() };
                for h in &handles {
                    unsafe {
                        let _ = CloseHandle(*h);
                    }
                }
                return Err(format!(
                    "无法创建管道 {}（可能已有同名管道；Win32 {}）",
                    pipe_name, code.0
                ));
            }
            handles.push(handle);
        }
        drop(sd);

        let stop = Arc::new(AtomicBool::new(false));
        let thread_ids: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
        let mut threads = Vec::new();
        for handle in &handles {
            let h = SendHandle(*handle);
            let stop_flag = stop.clone();
            let provider = provider.clone();
            let name = pipe_name.to_string();
            let ids = thread_ids.clone();
            threads.push(thread::spawn(move || {
                ids.lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(unsafe { GetCurrentThreadId() });
                serve_pipe_instance(h.get(), &name, stop_flag, provider);
            }));
        }
        Ok(PipeServer {
            stop,
            handles,
            threads,
            thread_ids,
        })
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // 正在 ConnectNamedPipe / ReadFile 上阻塞的线程用 CancelSynchronousIo 唤醒。
        let ids = self
            .thread_ids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        for id in ids {
            unsafe {
                if let Ok(thread) = OpenThread(THREAD_TERMINATE, false, id) {
                    let _ = CancelSynchronousIo(thread);
                    let _ = CloseHandle(thread);
                }
            }
        }
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
        for handle in self.handles.drain(..) {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn serve_pipe_instance(
    handle: HANDLE,
    pipe_name: &str,
    stop: Arc<AtomicBool>,
    provider: Arc<dyn SnapshotProvider>,
) {
    while !stop.load(Ordering::SeqCst) {
        unsafe {
            match ConnectNamedPipe(handle, None) {
                Ok(()) => {}
                Err(_) => {
                    let code = GetLastError().0;
                    if code == 535 {
                        // ERROR_PIPE_CONNECTED：客户端已连上
                    } else {
                        if stop.load(Ordering::SeqCst) {
                            break;
                        }
                        // 可能是被 stop 打断，或实例出错；短暂退让后重试。
                        thread::sleep(Duration::from_millis(20));
                        continue;
                    }
                }
            }
        }
        let mut session = 0u32;
        let session_ok = unsafe { GetNamedPipeClientSessionId(handle, &mut session).is_ok() };
        if !session_ok || session == 0 {
            unsafe {
                let _ = DisconnectNamedPipe(handle);
            }
            continue;
        }
        serve_connection(handle, session, &stop, provider.as_ref());
        unsafe {
            let _ = DisconnectNamedPipe(handle);
        }
        let _ = pipe_name;
    }
}

fn serve_connection(
    handle: HANDLE,
    session: u32,
    stop: &Arc<AtomicBool>,
    provider: &dyn SnapshotProvider,
) {
    let mut pending: Vec<u8> = Vec::new();
    let mut requests = 0u32;
    let mut chunk = [0u8; 1024];
    'outer: while !stop.load(Ordering::SeqCst) {
        let mut read = 0u32;
        let result = unsafe { ReadFile(handle, Some(&mut chunk), Some(&mut read), None) };
        if result.is_err() || read == 0 {
            break 'outer;
        }
        pending.extend_from_slice(&chunk[..read as usize]);
        loop {
            let Some(pos) = pending.iter().position(|&b| b == b'\n') else {
                if pending.len() > MAX_REQUEST_BYTES {
                    send_error(handle, "bad-request", "请求过长");
                    break 'outer;
                }
                break;
            };
            let line_bytes: Vec<u8> = pending.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes[..line_bytes.len() - 1]).into_owned();
            requests += 1;
            let parsed = parse_request(&line);
            let keep_going = match parsed {
                Ok(request) => {
                    let response = match request {
                        Request::Hello { .. } => Response::Hello(provider.hello()),
                        Request::Snapshot { .. } => {
                            Response::Snapshot(provider.snapshot(session))
                        }
                    };
                    write_all(handle, response.encode().as_bytes()).is_ok()
                }
                Err(err) => {
                    use crate::protocol::ProtocolError;
                    let (code, message): (&'static str, String) = match err {
                        ProtocolError::TooLong => ("bad-request", "请求过长".into()),
                        ProtocolError::Malformed => ("bad-request", "请求格式不正确".into()),
                        ProtocolError::UnsupportedVersion => {
                            ("unsupported-version", "不支持的协议版本".into())
                        }
                        ProtocolError::UnknownOp => ("bad-request", "未知请求".into()),
                        ProtocolError::BadResponse(m) => ("bad-request", m),
                    };
                    send_error(handle, code, &message);
                    false
                }
            };
            if !keep_going || requests >= MAX_REQUESTS_PER_CONNECTION {
                break 'outer;
            }
        }
    }
}

fn send_error(handle: HANDLE, code: &str, message: &str) {
    let response = Response::Error(ErrorResponse::new(code, message));
    let _ = write_all(handle, response.encode().as_bytes());
}

fn write_all(handle: HANDLE, mut data: &[u8]) -> Result<(), String> {
    while !data.is_empty() {
        let len = data.len().min(64 * 1024);
        let mut written = 0u32;
        unsafe {
            WriteFile(handle, Some(&data[..len]), Some(&mut written), None)
                .map_err(|e| format!("写管道失败：{e}"))?;
        }
        if written == 0 {
            return Err("写管道失败：写入 0 字节".into());
        }
        data = &data[len..];
    }
    Ok(())
}

// 避免未使用导入警告：PWSTR/c_void 供未来消息与安全描述符扩展保留。
#[allow(dead_code)]
fn _keep_imports(_: PWSTR, _: *mut c_void) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::current_user_sid;
    use std::sync::atomic::AtomicU32;

    static PIPE_SEQ: AtomicU32 = AtomicU32::new(0);

    /// 收到请求后长时间不回应，用来构造客户端超时。
    struct SlowProvider {
        delay: Duration,
    }

    impl SnapshotProvider for SlowProvider {
        fn hello(&self) -> HelloResponse {
            thread::sleep(self.delay);
            HelloResponse {
                version: crate::version::PROTOCOL_VERSION,
                ok: true,
                service: "slow-test".into(),
                service_version: "0".into(),
                protocol: crate::version::PROTOCOL_VERSION,
                epoch: 0,
                etw_ok: false,
                events_lost: 0,
                unparsed: 0,
                unknown_pid: 0,
            }
        }

        fn snapshot(&self, _client_session: u32) -> SnapshotResponse {
            thread::sleep(self.delay);
            SnapshotResponse {
                version: crate::version::PROTOCOL_VERSION,
                ok: true,
                epoch: 0,
                sampled_at: 0,
                etw_ok: false,
                events_lost: 0,
                unparsed: 0,
                unknown_pid: 0,
                processes: Vec::new(),
            }
        }
    }

    fn start_slow_server() -> (String, PipeServer) {
        let sid = current_user_sid().expect("当前用户 SID");
        let name = format!(
            "\\\\.\\pipe\\SoulTraffic-test-{}-{}",
            std::process::id(),
            PIPE_SEQ.fetch_add(1, Ordering::SeqCst)
        );
        let server = PipeServer::start(
            &name,
            std::slice::from_ref(&sid),
            Arc::new(SlowProvider {
                delay: Duration::from_millis(1500),
            }),
        )
        .expect("创建测试管道服务");
        (name, server)
    }

    #[test]
    fn client_read_timeout_cancels_and_returns_promptly() {
        let (name, mut server) = start_slow_server();
        let mut client = PipeClient::connect(&name, Duration::from_secs(2)).expect("连接测试管道");
        let started = Instant::now();
        let err = client
            .hello(Duration::from_millis(80))
            .expect_err("服务端延迟时应超时");
        let elapsed = started.elapsed();
        assert!(err.contains("超时"), "错误应为读取超时：{err}");
        assert!(
            elapsed < Duration::from_millis(700),
            "取消后应立即等待内核完成并返回，实际等了 {elapsed:?}"
        );
        // 超时返回后立刻关闭句柄/丢弃客户端，验证 OVERLAPPED 与缓冲区已不再被内核引用。
        drop(client);
        server.stop();
    }

    #[test]
    fn client_write_timeout_cancels_and_returns_promptly() {
        let (name, mut server) = start_slow_server();
        // 先发一个合法请求让服务端进入慢速 hello；此时服务端不再读取。
        let mut client = PipeClient::connect(&name, Duration::from_secs(2)).expect("连接测试管道");
        client
            .write_all(b"{\"op\":\"hello\",\"version\":1}\n", Duration::from_millis(500))
            .expect("发送 hello 请求");
        // 服务端入站缓冲只有 4 KiB，32 KiB 写入会挂起直到超时。
        let big = vec![b'x'; 32 * 1024];
        let started = Instant::now();
        let err = client
            .write_all(&big, Duration::from_millis(80))
            .expect_err("服务端不读取时应写超时");
        let elapsed = started.elapsed();
        assert!(err.contains("写服务管道超时"), "错误应为写超时：{err}");
        assert!(
            elapsed < Duration::from_millis(700),
            "取消后应立即等待内核完成并返回，实际等了 {elapsed:?}"
        );
        drop(client);
        server.stop();
    }
}
