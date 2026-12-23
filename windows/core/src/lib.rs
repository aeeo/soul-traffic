//! soul-traffic Windows 核心库：历史存储、整机/应用级采集、ETW 解析、服务协议与安装辅助。
//!
//! macOS 实现仍为 Swift（`Sources/`），本 crate 只服务 Windows。

pub mod config;
pub mod delta;
pub mod format;
pub mod nic;
pub mod process;
pub mod protocol;
pub mod service_state;
pub mod store;
pub mod timeutil;
pub mod usage;
pub mod version;
pub mod winproc;

#[cfg(windows)]
pub mod collector;
#[cfg(windows)]
pub mod etw;
#[cfg(windows)]
pub mod live;
#[cfg(windows)]
pub mod pipe;
#[cfg(windows)]
pub mod service_ops;
#[cfg(windows)]
pub mod status;
#[cfg(windows)]
pub mod win;

pub use crate::version::VERSION;
