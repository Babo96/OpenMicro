//! Vector annotation data model.
//!
//! All coordinates are in image pixel space (`f32`, origin top-left, y down),
//! independent of the current view zoom/pan. Rendering and hit-testing apply
//! the display transform, so annotations stay anchored to sensor/image pixels.

use serde::{Deserialize, Serialize};

/// Default stroke width for new annotations (the "Regular" 2.5 px ink from the
/// marking tool palette; strokes are rendered screen-constant in the UI).
pub const DEFAULT_STROKE_WIDTH: f32 = 2.5;

/// The six marking inks from the design brief.
pub mod palette {
    /// Silkscreen white `#F4F1EA` (default ink).
    pub const SILKSCREEN: [u8; 3] = [0xF4, 0xF1, 0xEA];
    /// Marker yellow `#FFD447`.
    pub const MARKER_YELLOW: [u8; 3] = [0xFF, 0xD4, 0x47];
    /// Coral `#FF7A59`.
    pub const CORAL: [u8; 3] = [0xFF, 0x7A, 0x59];
    /// Sky `#6CB6FF`.
    pub const SKY: [u8; 3] = [0x6C, 0xB6, 0xFF];
    /// Magenta `#F58BD0`.
    pub const MAGENTA: [u8; 3] = [0xF5, 0x8B, 0xD0];
    /// Mint `#7BE0C0`.
    pub const MINT: [u8; 3] = [0x7B, 0xE0, 0xC0];
}

/// Default ink used for auto-created layers and annotations.
pub const DEFAULT_INK: [u8; 3] = palette::SILKSCREEN;

/// Geometry of an annotation, tagged by `"type"` in JSON (`snake_case`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AnnotationKind {
    /// Numbered/unnumbered badge at `anchor`; the text label is drawn at
    /// `anchor + label_offset` and connected to the anchor by a leader line.
    Callout {
        anchor: [f32; 2],
        label_offset: [f32; 2],
    },
    /// Standalone text label anchored at its top-left / insertion point.
    Text { pos: [f32; 2] },
    /// Highlight rectangle `[x, y, w, h]` in pixels (12% fill).
    HighlightRect { rect: [f32; 4] },
    /// Highlight ellipse by centre and radii.
    HighlightEllipse {
        center: [f32; 2],
        radii: [f32; 2],
    },
    /// Pointer arrow from tail to head.
    Arrow { from: [f32; 2], to: [f32; 2] },
    /// Pin dot marking a point.
    Pin { pos: [f32; 2] },
    /// Freehand or click-polyline trace.
    Trace { points: Vec<[f32; 2]> },
}

impl AnnotationKind {
    /// Stable `snake_case` type name, also used in CSV exports.
    pub fn type_name(&self) -> &'static str {
        match self {
            AnnotationKind::Callout { .. } => "callout",
            AnnotationKind::Text { .. } => "text",
            AnnotationKind::HighlightRect { .. } => "highlight_rect",
            AnnotationKind::HighlightEllipse { .. } => "highlight_ellipse",
            AnnotationKind::Arrow { .. } => "arrow",
            AnnotationKind::Pin { .. } => "pin",
            AnnotationKind::Trace { .. } => "trace",
        }
    }

    /// Representative point for hit-testing, CSV logs and "centre on object":
    /// the callout anchor, text position, pin position, rectangle centre,
    /// ellipse centre, arrow midpoint, or the centroid of a trace. `None` for
    /// an empty trace.
    pub fn centroid(&self) -> Option<[f32; 2]> {
        match self {
            AnnotationKind::Callout { anchor, .. } => Some(*anchor),
            AnnotationKind::Text { pos } => Some(*pos),
            AnnotationKind::HighlightRect { rect } => {
                Some([rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5])
            }
            AnnotationKind::HighlightEllipse { center, .. } => Some(*center),
            AnnotationKind::Arrow { from, to } => Some([(from[0] + to[0]) * 0.5, (from[1] + to[1]) * 0.5]),
            AnnotationKind::Pin { pos } => Some(*pos),
            AnnotationKind::Trace { points } => {
                if points.is_empty() {
                    None
                } else {
                    let n = points.len() as f32;
                    let sx: f32 = points.iter().map(|p| p[0]).sum();
                    let sy: f32 = points.iter().map(|p| p[1]).sum();
                    Some([sx / n, sy / n])
                }
            }
        }
    }

    /// True for the kinds that carry a meaningful text label.
    pub fn supports_text(&self) -> bool {
        matches!(self, AnnotationKind::Callout { .. } | AnnotationKind::Text { .. })
    }
}

/// One vector annotation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: u64,
    pub kind: AnnotationKind,
    /// Label text (callouts and text objects) or note attached to any object.
    #[serde(default)]
    pub text: Option<String>,
    /// Numeric callout badge; `None` for unnumbered callouts (Alt-placement)
    /// and for non-callout annotations.
    #[serde(default)]
    pub badge: Option<u32>,
    /// Ink colour RGB.
    pub color: [u8; 3],
    /// Stroke width in image pixels (rendered screen-constant in the UI).
    pub stroke_width: f32,
    /// Owning layer id.
    pub layer_id: u64,
}

impl Annotation {
    /// Stable `snake_case` type name of the underlying geometry.
    pub fn type_name(&self) -> &'static str {
        self.kind.type_name()
    }

    /// Representative point (see [`AnnotationKind::centroid`]).
    pub fn centroid(&self) -> Option<[f32; 2]> {
        self.kind.centroid()
    }

    /// True when this annotation displays a numeric badge.
    pub fn has_badge(&self) -> bool {
        self.badge.is_some()
    }
}

/// A named layer of annotations with visibility, lock and default ink.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnnotationLayer {
    pub id: u64,
    pub name: String,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub locked: bool,
    #[serde(default = "default_color")]
    pub color: [u8; 3],
    #[serde(default)]
    pub annotations: Vec<Annotation>,
}

fn default_true() -> bool {
    true
}

fn default_color() -> [u8; 3] {
    DEFAULT_INK
}

impl AnnotationLayer {
    pub fn new(id: u64, name: impl Into<String>, color: [u8; 3]) -> Self {
        Self {
            id,
            name: name.into(),
            visible: true,
            locked: false,
            color,
            annotations: Vec::new(),
        }
    }
}
