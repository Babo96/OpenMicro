//! `om-record` — pure-Rust recording and replay primitives (no UI, no OS APIs).
//!
//! * [`ReplayBuffer`] — bounded in-memory ring buffer of recent [`Frame`]s for
//!   instant replay, freeze and "save the last N seconds" clip export. Push is
//!   cheap: frame payloads are shared via `bytes::Bytes`, never copied.
//! * [`MjpegAviWriter`] — stream-copies Motion-JPEG [`Frame`]s into a valid
//!   AVI 1.0 file (no decode, no re-encode) with an `idx1` index, as described
//!   in `docs/implementation-plan.md` §7.
//! * [`RecordError`] — error type shared by the recording primitives.
//!
//! [`Frame`]: om_core::Frame

mod avi;
mod error;
mod replay;

pub use avi::MjpegAviWriter;
pub use error::RecordError;
pub use replay::ReplayBuffer;
