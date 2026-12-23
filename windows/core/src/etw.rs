//! Windows ETW 实时会话：`Microsoft-Windows-Kernel-Network` 的进程收发字节事件。
//!
//! 事件布局用 TDH 按属性名读取 `PID` / `size` / `daddr` / `saddr`；字段缺失、长度不符或
//! 事件版本不是 0 都计入未解析，不猜偏移。地址只用于判断回环，不保存、不输出。
//!
//! 参考 MIT 许可的 zoefix/agent-speed Windows 服务规格（固定会话 GUID、LocalService、
//! 事件 ID 过滤、回环判定）；实现为 Rust 重写，未复制其代码。

#![cfg(windows)]

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_WMI_INSTANCE_NOT_FOUND, WIN32_ERROR,
};
use windows::Win32::System::Diagnostics::Etw::{
    CloseTrace, ControlTraceW, EnableTraceEx2, OpenTraceW, ProcessTrace, StartTraceW,
    EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_FILTER_DESCRIPTOR, EVENT_FILTER_TYPE_EVENT_ID,
    EVENT_RECORD, EVENT_TRACE_CONTROL_QUERY, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW,
    EVENT_TRACE_PROPERTIES, ENABLE_TRACE_PARAMETERS, PROCESSTRACE_HANDLE,
    PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, TdhGetProperty,
    TdhGetPropertySize, WNODE_FLAG_TRACED_GUID,
};
use windows::Win32::System::Diagnostics::Etw::{
    EVENT_TRACE_REAL_TIME_MODE, EVENT_TRACE_CONTROL_STOP as _STOP_ALIAS,
};
use windows::Win32::System::Threading::GetCurrentProcessId;

use crate::process::{classify_network_event, EtwEvent, EventKind, EventOutcome, NetworkRecord};
use crate::protocol::{ETW_SESSION_GUID, KERNEL_NETWORK_PROVIDER_GUID};
use crate::timeutil::{filetime_to_unix_ms, now_ms};

pub const KERNEL_NETWORK_GUID_U128: u128 = 0x7DD42A49_5329_4832_8DFD_43D979153A88;
pub const SESSION_GUID_U128: u128 = 0xA3C7E5D1_2B4F_4A6E_9C8D_1F2E3A4B5C6D;

pub const ETW_SESSION_NAME: &str = crate::protocol::ETW_SESSION_NAME;

/// Kernel-Network 的 8 个计数事件：TCP v4/v6 与 UDP v4/v6 的 send/recv。
const NETWORK_EVENT_IDS: [u16; 8] = [10, 11, 26, 27, 42, 43, 58, 59];

pub trait EtwSink: Send + Sync {
    fn on_event(&self, event: EtwEvent);
}

struct SinkBox {
    sink: Arc<dyn EtwSink>,
}

fn kernel_provider() -> GUID {
    GUID::from_u128(KERNEL_NETWORK_GUID_U128)
}

fn session_guid() -> GUID {
    GUID::from_u128(SESSION_GUID_U128)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 拥有 EVENT_TRACE_PROPERTIES + 会话名缓冲区，按 8 字节对齐。
struct SessionProps {
    buf: Vec<u64>,
}

impl SessionProps {
    fn new(name: &str, guid: GUID, client_context: u32) -> Self {
        let name_units = name.encode_utf16().count() + 1;
        let base = size_of::<EVENT_TRACE_PROPERTIES>();
        let total = (base + name_units * 2 + 7) & !7;
        let mut buf = vec![0u64; total / 8];
        let name_wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
            (*p).Wnode.BufferSize = total as u32;
            (*p).Wnode.Guid = guid;
            (*p).Wnode.ClientContext = client_context;
            (*p).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
            (*p).BufferSize = 64;
            (*p).MinimumBuffers = 4;
            (*p).MaximumBuffers = 32;
            (*p).FlushTimer = 1;
            (*p).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
            (*p).LoggerNameOffset = base as u32;
            (*p).LogFileNameOffset = 0;
            let dest = (buf.as_mut_ptr() as *mut u8).add(base) as *mut u16;
            std::ptr::copy_nonoverlapping(name_wide.as_ptr(), dest, name_wide.len());
        }
        SessionProps { buf }
    }

    fn as_mut_ptr(&mut self) -> *mut EVENT_TRACE_PROPERTIES {
        self.buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES
    }
}

fn query_session_props(name: &str) -> SessionProps {
    SessionProps::new(name, GUID::from_u128(0), 2)
}

/// 停止指定名字的 ETW 会话（清理残留或卸载时用）。返回 Win32 错误码；会话不存在不算失败。
pub fn stop_session_by_name(name: &str) -> Result<(), u32> {
    let mut props = query_session_props(name);
    let wide_name = wide(name);
    unsafe {
        let rc = ControlTraceW(
            windows::Win32::System::Diagnostics::Etw::CONTROLTRACE_HANDLE { Value: 0 },
            PCWSTR(wide_name.as_ptr()),
            props.as_mut_ptr(),
            EVENT_TRACE_CONTROL_STOP,
        );
        if rc.0 == 0 || rc.0 == ERROR_WMI_INSTANCE_NOT_FOUND.0 {
            Ok(())
        } else {
            Err(rc.0)
        }
    }
}

/// 会话是否存在（查询属性成功即认为存在）。
pub fn session_exists(name: &str) -> bool {
    let mut props = query_session_props(name);
    let wide_name = wide(name);
    unsafe {
        let rc = ControlTraceW(
            windows::Win32::System::Diagnostics::Etw::CONTROLTRACE_HANDLE { Value: 0 },
            PCWSTR(wide_name.as_ptr()),
            props.as_mut_ptr(),
            EVENT_TRACE_CONTROL_QUERY,
        );
        rc.0 == 0
    }
}

fn tdh_property(record: *const EVENT_RECORD, name: &str) -> Option<Vec<u8>> {
    let wide_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let descriptor = windows::Win32::System::Diagnostics::Etw::PROPERTY_DATA_DESCRIPTOR {
        PropertyName: wide_name.as_ptr() as u64,
        ArrayIndex: 0,
        Reserved: 0,
    };
    unsafe {
        let mut size = 0u32;
        let rc = TdhGetPropertySize(record, None, std::slice::from_ref(&descriptor), &mut size);
        if rc != 0 || size == 0 || size > 64 {
            return None;
        }
        let mut buffer = vec![0u8; size as usize];
        let rc = TdhGetProperty(record, None, std::slice::from_ref(&descriptor), &mut buffer);
        if rc != 0 {
            return None;
        }
        Some(buffer)
    }
}

fn u32_le(bytes: &[u8]) -> Option<u32> {
    (bytes.len() == 4).then(|| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// 从一条 ETW 记录提取网络事件。非 Kernel-Network 事件返回 None（忽略）。
pub fn extract_network_event(record: &EVENT_RECORD) -> Option<EtwEvent> {
    let header = &record.EventHeader;
    if header.ProviderId != kernel_provider() {
        return None;
    }
    let event_id = header.EventDescriptor.Id;
    let Some(kind) = EventKind::from_event_id(event_id) else {
        return None;
    };
    let version = header.EventDescriptor.Version;
    if version != 0 {
        return Some(EtwEvent::Unparsed("event version"));
    }
    let ptr: *const EVENT_RECORD = record;
    let Some(pid_bytes) = tdh_property(ptr, "PID") else {
        return Some(EtwEvent::Unparsed("missing PID"));
    };
    let Some(size_bytes) = tdh_property(ptr, "size") else {
        return Some(EtwEvent::Unparsed("missing size"));
    };
    let Some(daddr) = tdh_property(ptr, "daddr") else {
        return Some(EtwEvent::Unparsed("missing daddr"));
    };
    let Some(saddr) = tdh_property(ptr, "saddr") else {
        return Some(EtwEvent::Unparsed("missing saddr"));
    };
    let (Some(pid), Some(size)) = (u32_le(&pid_bytes), u32_le(&size_bytes)) else {
        return Some(EtwEvent::Unparsed("PID/size length"));
    };
    let expected = kind.address_len();
    if daddr.len() != expected || saddr.len() != expected {
        return Some(EtwEvent::Unparsed("address length"));
    }
    let time_ms = filetime_to_unix_ms(header.TimeStamp);
    if time_ms == 0 {
        return Some(EtwEvent::Unparsed("event time"));
    }
    Some(EtwEvent::Network(NetworkRecord {
        event_id,
        version,
        pid,
        size,
        daddr,
        saddr,
        time_ms,
    }))
}

unsafe extern "system" fn event_record_callback(record: *mut EVENT_RECORD) {
    if record.is_null() {
        return;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let record_ref = &*record;
        let context = record_ref.UserContext;
        if context.is_null() {
            return;
        }
        let sink_box = &*(context as *const SinkBox);
        if let Some(event) = extract_network_event(record_ref) {
            sink_box.sink.on_event(event);
        }
    }));
    let _ = result;
}

/// 已启动的 ETW 实时会话 + 消费者线程。
pub struct EtwConsumer {
    session_name: String,
    session_handle: windows::Win32::System::Diagnostics::Etw::CONTROLTRACE_HANDLE,
    trace_handle: PROCESSTRACE_HANDLE,
    thread: Option<JoinHandle<()>>,
    sink_ctx: *mut SinkBox,
    logger_name: Vec<u16>,
    alive: Arc<AtomicBool>,
}

impl EtwConsumer {
    pub fn start(sink: Arc<dyn EtwSink>) -> Result<Self, String> {
        Self::start_named(ETW_SESSION_NAME, session_guid(), sink)
    }

    pub fn start_named(name: &str, guid: GUID, sink: Arc<dyn EtwSink>) -> Result<Self, String> {
        // 残留会话（上次崩溃）先清理，再启动。
        let _ = stop_session_by_name(name);

        let mut props = SessionProps::new(name, guid, 2);
        let wide_name = wide(name);
        let mut session_handle = windows::Win32::System::Diagnostics::Etw::CONTROLTRACE_HANDLE { Value: 0 };
        unsafe {
            let rc = StartTraceW(&mut session_handle, PCWSTR(wide_name.as_ptr()), props.as_mut_ptr());
            if rc == ERROR_ALREADY_EXISTS {
                let _ = stop_session_by_name(name);
                let mut retry = SessionProps::new(name, guid, 2);
                let rc2 = StartTraceW(&mut session_handle, PCWSTR(wide_name.as_ptr()), retry.as_mut_ptr());
                if rc2.0 != 0 {
                    return Err(format!("StartTraceW 失败（Win32 {}）", rc2.0));
                }
            } else if rc.0 != 0 {
                return Err(format!("StartTraceW 失败（Win32 {}）", rc.0));
            }
        }

        if let Err(message) = enable_provider(session_handle) {
            unsafe {
                let _ = ControlTraceW(
                    session_handle,
                    PCWSTR::null(),
                    props.as_mut_ptr(),
                    EVENT_TRACE_CONTROL_STOP,
                );
            }
            return Err(message);
        }

        let sink_ctx = Box::into_raw(Box::new(SinkBox { sink }));
        let mut logger_name = wide(name);
        let mut logfile = EVENT_TRACE_LOGFILEW::default();
        logfile.LoggerName = PWSTR(logger_name.as_mut_ptr());
        logfile.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        logfile.Anonymous2.EventRecordCallback = Some(event_record_callback);
        logfile.Context = sink_ctx as *mut c_void;

        let trace_handle = unsafe { OpenTraceW(&mut logfile) };
        if trace_handle.Value == 0 || trace_handle.Value == u64::MAX {
            let code = unsafe { windows::Win32::Foundation::GetLastError() };
            unsafe {
                let _ = ControlTraceW(
                    session_handle,
                    PCWSTR::null(),
                    props.as_mut_ptr(),
                    EVENT_TRACE_CONTROL_STOP,
                );
                drop(Box::from_raw(sink_ctx));
            }
            return Err(format!("OpenTraceW 失败（Win32 {}）", code.0));
        }

        let trace_for_thread = trace_handle;
        let alive = Arc::new(AtomicBool::new(true));
        let alive_for_thread = alive.clone();
        let handle_for_thread = thread::Builder::new()
            .name("soul-traffic-etw".into())
            .spawn(move || unsafe {
                let _ = ProcessTrace(&[trace_for_thread], None, None);
                alive_for_thread.store(false, Ordering::SeqCst);
            })
            .map_err(|e| format!("无法启动 ETW 消费线程：{e}"))?;

        Ok(EtwConsumer {
            session_name: name.to_string(),
            session_handle,
            trace_handle,
            thread: Some(handle_for_thread),
            sink_ctx,
            logger_name,
            alive,
        })
    }

    /// 消费者线程是否仍在跑（会话被外部停止或异常时变 false）。
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// 查询事件丢失数（EventsLost + RealTimeBuffersLost）。
    pub fn events_lost(&self) -> Option<u64> {
        let mut props = query_session_props(&self.session_name);
        unsafe {
            let rc = ControlTraceW(
                self.session_handle,
                PCWSTR::null(),
                props.as_mut_ptr(),
                EVENT_TRACE_CONTROL_QUERY,
            );
            if rc.0 != 0 {
                return None;
            }
            let p = &*(props.as_mut_ptr() as *const EVENT_TRACE_PROPERTIES);
            Some(p.EventsLost as u64 + p.RealTimeBuffersLost as u64)
        }
    }

    pub fn stop(&mut self) {
        if self.session_handle.Value != 0 {
            let mut props = query_session_props(&self.session_name);
            unsafe {
                let _ = ControlTraceW(
                    self.session_handle,
                    PCWSTR::null(),
                    props.as_mut_ptr(),
                    _STOP_ALIAS,
                );
            }
            self.session_handle.Value = 0;
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if self.trace_handle.Value != 0 {
            unsafe {
                let _ = CloseTrace(self.trace_handle);
            }
            self.trace_handle.Value = 0;
        }
        if !self.sink_ctx.is_null() {
            unsafe {
                drop(Box::from_raw(self.sink_ctx));
            }
            self.sink_ctx = std::ptr::null_mut();
        }
        self.logger_name.clear();
    }
}

impl Drop for EtwConsumer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn enable_provider(
    session_handle: windows::Win32::System::Diagnostics::Etw::CONTROLTRACE_HANDLE,
) -> Result<(), String> {
    let provider = kernel_provider();
    // EVENT_FILTER_EVENT_ID: BOOLEAN FilterIn, UCHAR Reserved, USHORT Count, USHORT Events[]
    let mut filter: Vec<u8> = Vec::with_capacity(4 + NETWORK_EVENT_IDS.len() * 2);
    filter.push(1);
    filter.push(0);
    filter.extend_from_slice(&(NETWORK_EVENT_IDS.len() as u16).to_le_bytes());
    for id in NETWORK_EVENT_IDS {
        filter.extend_from_slice(&id.to_le_bytes());
    }
    let mut descriptor = EVENT_FILTER_DESCRIPTOR {
        Ptr: filter.as_ptr() as u64,
        Size: filter.len() as u32,
        Type: EVENT_FILTER_TYPE_EVENT_ID,
    };
    let parameters = ENABLE_TRACE_PARAMETERS {
        Version: 2,
        EnableProperty: 0,
        ControlFlags: 0,
        SourceId: GUID::from_u128(0),
        EnableFilterDesc: &mut descriptor,
        FilterDescCount: 1,
    };
    unsafe {
        let rc = EnableTraceEx2(
            session_handle,
            &provider,
            EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
            4,
            0x30,
            0,
            0,
            Some(&parameters),
        );
        if rc.0 == 0 {
            return Ok(());
        }
        // 提供程序拒绝事件 ID 过滤时退回不带过滤；回调里仍会丢弃其它 ID。
        let rc = EnableTraceEx2(
            session_handle,
            &provider,
            EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
            4,
            0x30,
            0,
            0,
            None,
        );
        if rc.0 == 0 {
            Ok(())
        } else {
            Err(format!("EnableTraceEx2 失败（Win32 {}）", rc.0))
        }
    }
}

/// 服务状态里的诊断：把内核网络事件转换率测试用的纯函数导出。
pub fn classify_record(record: &NetworkRecord) -> EventOutcome {
    classify_network_event(
        record.event_id,
        record.version,
        record.pid,
        record.size,
        &record.daddr,
        &record.saddr,
    )
}

/// 当前进程/时间信息仅用于调试输出（不参与计数）。
pub fn debug_pid() -> u32 {
    unsafe { GetCurrentProcessId() }
}

pub fn now_ms_for_service() -> u64 {
    now_ms()
}

/// 供测试/文档引用：固定 GUID 字符串。
pub fn fixed_guids() -> (&'static str, &'static str) {
    (ETW_SESSION_GUID, KERNEL_NETWORK_PROVIDER_GUID)
}

// 抑制未使用导入：CloseHandle 在部分构建配置下用于未来句柄清理。
#[allow(dead_code)]
fn _unused_handle(h: windows::Win32::Foundation::HANDLE) {
    unsafe {
        let _ = CloseHandle(h);
    }
    let _: WIN32_ERROR = WIN32_ERROR(0);
}
