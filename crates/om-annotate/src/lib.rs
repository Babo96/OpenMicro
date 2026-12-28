//! `om-annotate` — vector annotation model with layers, badges and snapshot undo/redo.
//!
//! Pure data model (no UI or OS calls):
//! * [`AnnotationKind`] / [`Annotation`] — callouts, text, highlight rects and
//!   ellipses, arrows, pins and traces in image-pixel coordinates.
//! * [`AnnotationLayer`] — named layers with visibility, lock and ink.
//! * [`AnnotationDocument`] — layer/annotation mutations, auto-incrementing
//!   badges, bounded undo/redo, JSON round-trip and CSV marking log export.

pub mod document;
pub mod model;

pub use document::{AnnotationDocument, MAX_UNDO};
pub use model::{
    palette, Annotation, AnnotationKind, AnnotationLayer, DEFAULT_INK, DEFAULT_STROKE_WIDTH,
};
