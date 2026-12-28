//! Live focus / sharpness helper (Electroscope-style focus meter).
//!
//! Samples the Tenengrad sharpness score from the displayed frame at a modest
//! rate, smooths it, keeps a peak-hold value and a short history for the bar
//! meter shown in the Capture panel and the Solder/focus HUD.

use std::collections::VecDeque;

use eframe::egui::{pos2, Color32, CornerRadius, Painter, Rect};
use om_core::frame::{Frame, PixelFormat};

/// Number of bars in the focus history meter.
pub const HISTORY_LEN: usize = 20;
/// Minimum time between two score samples (seconds).
pub const SAMPLE_INTERVAL_S: f64 = 0.20;
/// New-sample weight for the exponential smoothing of the displayed score.
const SMOOTH_ALPHA: f32 = 0.55;
/// Relative difference threshold for the trend indicator.
const TREND_THRESHOLD: f32 = 0.025;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusTrend {
    Rising,
    Falling,
    Steady,
}

#[derive(Clone, Debug, Default)]
pub struct FocusHelper {
    /// Last raw (unsmoothed) score.
    pub raw: f32,
    /// Smoothed score currently displayed.
    pub smoothed: f32,
    /// Peak-hold of the smoothed score (until reset).
    pub peak: f32,
    history: VecDeque<f32>,
    last_sample_at: Option<f64>,
    last_frame_key: Option<(u64, u64)>,
}

impl FocusHelper {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_data(&self) -> bool {
        !self.history.is_empty()
    }

    pub fn history(&self) -> &VecDeque<f32> {
        &self.history
    }

    /// Clear score, peak and history (call on camera/format change).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Reset the peak-hold to the current score (bars re-scale around the new peak).
    pub fn reset_peak(&mut self) {
        self.peak = self.smoothed;
    }

    /// Feed the currently displayed RGBA8 frame. Returns `true` when a new
    /// sample was computed. Frames already sampled or received sooner than
    /// [`SAMPLE_INTERVAL_S`] are ignored.
    pub fn maybe_sample(&mut self, now_s: f64, frame: &Frame) -> bool {
        if frame.format != PixelFormat::Rgba8 {
            return false;
        }
        let key = (frame.seq, frame.timestamp_ns);
        if self.last_frame_key == Some(key) {
            return false;
        }
        if let Some(t) = self.last_sample_at {
            if now_s - t < SAMPLE_INTERVAL_S {
                return false;
            }
        }
        let score = om_image::focus_score_rgba(frame.width, frame.height, &frame.data);
        if !score.is_finite() {
            return false;
        }
        self.last_frame_key = Some(key);
        self.last_sample_at = Some(now_s);
        self.raw = score;
        let first = self.history.is_empty();
        self.smoothed = if first {
            score
        } else {
            SMOOTH_ALPHA * score + (1.0 - SMOOTH_ALPHA) * self.smoothed
        };
        // Peak-hold tracks the smoothed value so a single noisy frame does not
        // pin the meter at the top forever.
        if self.smoothed > self.peak {
            self.peak = self.smoothed;
        }
        if self.history.len() >= HISTORY_LEN {
            self.history.pop_front();
        }
        self.history.push_back(self.smoothed);
        true
    }

    /// Height fraction (0..=1) of history bar `i` (0 = oldest) relative to peak.
    pub fn bar_fraction(&self, i: usize) -> f32 {
        let Some(&v) = self.history.get(i) else {
            return 0.0;
        };
        if self.peak <= 1e-9 {
            return 0.0;
        }
        (v / self.peak).clamp(0.0, 1.0)
    }

    /// Fraction of the current (latest) sample relative to peak.
    #[cfg(test)]
    pub fn current_fraction(&self) -> f32 {
        if self.history.is_empty() {
            0.0
        } else {
            self.bar_fraction(self.history.len() - 1)
        }
    }

    /// Direction of the last two samples (for a small trend hint).
    pub fn trend(&self) -> FocusTrend {
        let n = self.history.len();
        if n < 2 {
            return FocusTrend::Steady;
        }
        let prev = self.history[n - 2];
        let last = self.history[n - 1];
        let scale = self.peak.max(1e-6);
        let delta = (last - prev) / scale;
        if delta > TREND_THRESHOLD {
            FocusTrend::Rising
        } else if delta < -TREND_THRESHOLD {
            FocusTrend::Falling
        } else {
            FocusTrend::Steady
        }
    }

    pub fn trend_label(&self) -> &'static str {
        match self.trend() {
            FocusTrend::Rising => "rising",
            FocusTrend::Falling => "falling",
            FocusTrend::Steady => "steady",
        }
    }
}

/// Painted focus history bars, oldest on the left, newest on the right, scaled
/// relative to the peak-hold value. Shared by the Capture panel and the canvas
/// HUD. `lit` is the bar colour, `idle` the empty/placeholder colour.
pub fn paint_focus_bars(
    painter: &Painter,
    rect: Rect,
    helper: &FocusHelper,
    lit: Color32,
    idle: Color32,
) {
    let n = HISTORY_LEN;
    let gap = 2.0f32;
    let avail = rect.width() - gap * (n.saturating_sub(1)) as f32;
    let bar_w = (avail / n as f32).max(1.5);
    let mid_y = rect.bottom();
    let len = helper.history().len();
    let hist_start = n.saturating_sub(len);
    for i in 0..n {
        let x0 = rect.left() + i as f32 * (bar_w + gap);
        let x1 = x0 + bar_w;
        // history is right-aligned: the newest sample is the last bar.
        let frac = if helper.has_data() && i >= hist_start {
            helper.bar_fraction(i - hist_start)
        } else {
            0.0
        };
        let h = if helper.has_data() && frac > 0.0 {
            (frac * rect.height()).max(2.5)
        } else {
            2.5
        };
        let age = (n - 1 - i) as f32 / (n - 1).max(1) as f32; // 0 = newest
        let color = if !helper.has_data() || frac <= 0.0 {
            idle
        } else {
            // older bars slightly dimmer, newest bar full accent
            let a = 0.45 + 0.55 * (1.0 - age * 0.6);
            Color32::from_rgba_unmultiplied(
                lit.r(),
                lit.g(),
                lit.b(),
                (lit.a() as f32 * a) as u8,
            )
        };
        let bar_rect = Rect::from_min_max(pos2(x0, mid_y - h), pos2(x1, mid_y));
        painter.rect_filled(bar_rect, CornerRadius::same(1), color);
        // faint full-height track
        painter.rect_stroke(
            Rect::from_min_max(pos2(x0, rect.top()), pos2(x1, mid_y)),
            CornerRadius::same(1),
            eframe::egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 10)),
            eframe::egui::StrokeKind::Inside,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    fn checker_frame(seq: u64, w: u32, h: u32, cell: u32) -> Frame {
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let on = ((x / cell) + (y / cell)) % 2 == 0;
                let v = if on { 235 } else { 20 };
                let i = ((y * w + x) * 4) as usize;
                rgba[i] = v;
                rgba[i + 1] = v;
                rgba[i + 2] = v;
                rgba[i + 3] = 255;
            }
        }
        Frame::new("test", seq, seq * 1_000_000, w, h, PixelFormat::Rgba8, Bytes::from(rgba))
    }

    fn flat_frame(seq: u64, w: u32, h: u32, v: u8) -> Frame {
        let rgba = vec![v; (w * h * 4) as usize];
        Frame::new("test", seq, seq * 1_000_000, w, h, PixelFormat::Rgba8, Bytes::from(rgba))
    }

    #[test]
    fn sample_gate_interval_and_duplicate_frames() {
        let mut fh = FocusHelper::new();
        let f1 = checker_frame(1, 64, 48, 4);
        assert!(fh.maybe_sample(0.0, &f1));
        assert!(!fh.maybe_sample(0.05, &f1), "duplicate frame ignored");
        let f2 = checker_frame(2, 64, 48, 4);
        assert!(!fh.maybe_sample(0.10, &f2), "rate limited");
        assert!(fh.maybe_sample(0.25, &f2));
        assert_eq!(fh.history().len(), 2);
    }

    #[test]
    fn sharp_scores_higher_and_peak_holds() {
        let mut fh = FocusHelper::new();
        let sharp = checker_frame(1, 64, 48, 4);
        let blur = flat_frame(2, 64, 48, 128);
        assert!(fh.maybe_sample(0.0, &sharp));
        let sharp_score = fh.smoothed;
        assert!(sharp_score > 0.01, "sharp score too small: {sharp_score}");
        assert_eq!(fh.peak, sharp_score);
        assert!(fh.maybe_sample(0.25, &blur));
        assert!(fh.raw < 0.001, "flat frame should score ~0, got {}", fh.raw);
        assert!(fh.smoothed < sharp_score);
        assert!(fh.peak >= sharp_score, "peak must hold");
        assert_eq!(fh.trend(), FocusTrend::Falling);
        fh.reset_peak();
        assert_eq!(fh.peak, fh.smoothed);
        fh.reset();
        assert!(!fh.has_data());
        assert_eq!(fh.peak, 0.0);
    }

    #[test]
    fn bars_scale_relative_to_peak() {
        let mut fh = FocusHelper::new();
        let sharp = checker_frame(1, 64, 48, 4);
        assert!(fh.maybe_sample(0.0, &sharp));
        assert!((fh.bar_fraction(0) - 1.0).abs() < 1e-4);
        assert_eq!(fh.bar_fraction(5), 0.0);
        assert!((fh.current_fraction() - 1.0).abs() < 1e-4);
    }
}
