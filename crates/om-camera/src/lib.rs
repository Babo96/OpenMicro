//! Camera capture backends for OpenMicro.
//!
//! - [`fake::FakeBackend`]: synthetic frames for tests/UI development.
//! - Platform backends are added per OS behind the same [`om_core::CameraBackend`]
//!   interface (`macos`, `linux`, `windows`).

pub mod fake;

pub use fake::FakeBackend;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(target_os = "macos")]
pub use macos::{MacOsBackend, MacOsDevice};

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(target_os = "linux")]
pub use linux::{LinuxBackend, LinuxDevice};

#[cfg(target_os = "windows")]
pub mod windows;

#[cfg(target_os = "windows")]
pub use windows::{WindowsBackend, WindowsDevice};

/// Platform-independent helpers for the Windows backend, also exercised by host
/// unit tests.
#[cfg(any(target_os = "windows", test))]
mod msmf_helpers;
