//! Camera capture backends for OpenMicro.
//!
//! - [`fake::FakeBackend`]: synthetic frames for tests/UI development.
//! - Platform backends are added per OS behind the same [`om_core::CameraBackend`]
//!   interface (`macos`, `linux`, `windows`).

pub mod fake;

pub use fake::FakeBackend;
