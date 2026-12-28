# Feature proposals — electronics-focused USB microscope app

These are enhancements beyond the vendor software inventory, driven by the user's goals:
PCB reverse engineering, inspection, and soldering/rework. Priority tags: **P1** = first usable
release, **P2** = next, **P3** = later.

## 1. Marking / annotation (Electroscope-style, extended) — P1

| Feature | Notes |
|---|---|
| Overlay tools | Arrow, line, rectangle, ellipse, freehand/polyline, text label, highlight box, blur/redact, check/cross, numbered auto-increment badges (Enter = next marker). |
| Pixel-anchored overlays | Zoom/pan with the image; survive orientation changes; separate from pixels; optionally baked into snapshots/exports. |
| Annotation layers | `Rework`, `Suspect`, `Power`, `Net-A`, `Notes`… with own colour, eye/lock/reorder/rename; sticky layers carry into every snapshot. |
| Designator tags | Attach `U12`, `C17`, `R4` etc. to a marker; searchable markers list; click centres canvas on object. |
| Callout chain workflow | `N` → click → inline label → Enter commits and re-arms next numbered callout; Esc ends chain. |
| Markings log | Dock tab listing badge, text, layer; CSV export for pin legend/BOM notes. |
| Before/after compare | Split wipe and onion-skin between current view/snapshot and a reference or original. |

## 2. Measuring (calibrated, live and on snapshots) — P1

| Feature | Notes |
|---|---|
| Two-point calibration | Against a known reference (ruler, calipers, 2.54 mm header, stage micrometer); saved per camera/resolution/zoom; always-visible `µm/px` calibration chip; optional lens distortion / perspective calibration. |
| Measurement tools | Point, line, multi-point path, parallel width, centre-to-centre, perpendicular distance, angle (3/4-point), circle diameter (2/3-point, centre+radius), ellipse, annulus, polygon area, arc; edge snapping. |
| Units | mm, µm, mil, inch; degrees/radians; per-document default; internal storage in µm. |
| Quick Caliper | `M` → two clicks on live feed → HUD chip (Distance / Width / Diameter) with value, unit, verdict, pin toggle (`K` to pin; pinned calipers persist per camera). |
| Tolerance / verdict | Layer or per-measurement rule e.g. `0.15 mm ±0.02`, `≥0.25 mm`; ✓ PASS / ✕ FAIL chip (icon + text, not colour-only). |
| Live caliper behaviour | Pinned calipers draw dashed while live, solid while frozen; snapping copies them into the snapshot. |
| Line profile | Intensity cross-section across a trace for edge-to-edge width, hole diameter, annular ring. |
| Measurement sheet | Table with #, type, value, unit, layer, note, verdict; sorting/filtering; CSV / JSON / Excel / HTML export; clipboard copy. |
| Tolerance presets | Common PCB rules: 2.54 / 1.27 / 0.5 mm pitches, 0.15 mm trace/space, 0.3 mm drill, 0402/0603/0805 footprints. |

## 3. PCB reverse-engineering features

| Feature | Priority | Notes |
|---|---|---|
| Pin/footprint overlay templates | P2 | Scalable pin-numbering templates for DIP, SOIC, QFP/QFN, SOT, headers, BGA; overlay on live image; pin legend export. |
| Net tracing mode | P2 | Colour-coded freehand/polyline strokes per net, via counter, net-name labels, per-net layers, hide/show, net list. |
| Board scan / stitching | P2 | Pan across a board and stitch snapshots into a high-res panorama; live mini-map to show current position on board. |
| Focus stacking (EDF) | P2 | Multiple frames at different focus distances → sharp composite; needed for tilted boards. |
| HDR / exposure fusion | P2 | Multiple exposures → clean detail on shiny solder and dark IC packages; optional glare-suppression preset. |
| Reference overlay / board registration | P3 | Import photo / schematic crop / boardview screenshot; align by 4 corners or fiducial (ArUco); blend semi-transparently or difference view for revision comparison. |
| IC marking mode | P1 | One click crops and auto-enhances (contrast, sharpen, upscale) the part marking for reading; optional OCR/AI datasheet lookup. |
| Project workspace per board | P2 | One folder per board: snapshots, annotations, measurements, notes, rework history; JSON sidecar; Markdown/PDF rework report export. |
| Silkscreen/board photo mode | P2 | Document-scan style colour/exposure preset for whole-board photography. |
| Pin-1 / orientation markers | P2 | Reusable pin-1, orientation arrow, and "do not populate" markers/templates. |
| Trace-cut / jumper plan layer | P3 | Planning overlay with cut marks and bodge-wire paths, printable as overlay sheet. |

## 4. Soldering / rework aids

| Feature | Priority | Notes |
|---|---|---|
| Solder preset | P1 | 1080p30 (or 720p60 when offered), lowest-latency path, locked WB/exposure so the iron does not darken the frame, mild sharpen/contrast, focus peaking + focus meter. |
| Freeze + instant replay | P2 | Freeze frame (Space), step frames; ring buffer of last 10–30 s for scrubbing back; save clip/frame from replay. |
| Focus meter & peaking | P1 | Live per-frame sharpness score / 20-segment bar with held peak (like Electroscope's focus score); optional edge peaking overlay. |
| Zoom presets | P1 | Fit → 100% → 200% → 400% → 800% anchored under pointer (`Z` cycles); cursor-centred zoom; 1:1 pixel view. |
| One-key actions / macro pad | P2 | Snap, freeze, next marker, quick caliper, zoom preset, replay save; map hardware foot pedal / macro pad (USB HID) as shortcuts. |
| Anti-flicker | P1 | Power-line frequency 50/60 Hz hardware control (supported on this camera) with software fallback. |
| Snapshot feedback | P1 | Optional shutter pulse + sound; thumbnails strip; quick "Keep frame" from freeze; auto-save naming scheme. |
| Rework timer | P3 | On-canvas dwell timer / stopwatch for controlled heating; timestamped milestones in rework log. |
| Disconnect resilience | P1 | Inline notice, retain last frame, auto-reconnect; finalize recording safely. |

## 5. Image quality pipeline (software, because this camera lacks hardware gain/WB/exposure)

| Feature | Priority | Notes |
|---|---|---|
| Capability-driven camera controls | P1 | Probe each UVC control (`GET_INFO` + ranges) and show only what works; unsupported ones hidden/disabled with reason. |
| Software adjustments | P1 | Brightness, contrast, saturation, gamma, sharpness, shadow/highlight recovery, negative/invert, grayscale, tone mapping; cached look-up tables for 4K30 performance. |
| Software white balance | P1 | Auto (gray-world) or click/ROI neutral picker (white silkscreen/solder mask), temperature/tint sliders, per-preset saving. |
| Dark-frame & flat-field correction | P2 | Remove fixed pattern noise, dust, vignetting; capture wizard, enable toggles, `.ffc` import/export. |
| Focus peaking / edge overlay | P2 | Highlight in-focus edges for manual focus. |
| Exposure lock & ROI auto-exposure | P1 | Software auto-exposure loop when hardware lacks it: user ROI target → adjust software gain; lock toggle. |
| De-noise / sharpen | P2 | Edge-preserving denoise, unsharp mask; optional GPU shaders. |
| Colour management | P3 | sRGB/Display P3 handling, neutral grey surround, optional warm dim-room reduce glare. |

## 6. Automation / integration

| Feature | Priority | Notes |
|---|---|---|
| MCP server + CLI/HTTP API | P2 | Electroscope-like: list cameras, get/set supported controls, snapshot (with region crop, full resolution), sequence capture, annotations, measurements; useful for AI-assisted part ID and pinout lookup. |
| Command palette (`⌘K`) | P1 | Every function and setting, including disabled reasons and capability hints. |
| Scripting / macros | P3 | Automation for capture → process → export; e.g. Lua-style measurement scripts or Rhai/JS. |
| AI assist (optional, offline-friendly) | P3 | OCR of IC markings/silkscreen, component recognition, solder-joint inspection hints, datasheet/pinout lookup; user-provided key or on-device model; never required for core app. |
| Batch processing | P3 | Batch save, batch record, apply operations to multiple captures. |
| Reports | P3 | Markdown/HTML/PDF report with annotated images, measurement tables, rework notes; Word/Excel compatibility as needed. |

## 7. Hardware reality check (for the connected camera)

- Video: MJPEG-only over USB, 7 modes (320×240, 424×240, 640×480, 1280×720, 1920×1080,
  2560×1440, 3840×2160) at 30/15/10 fps; measured ~28–37 fps via macOS AVFoundation at all sizes.
  No 60 fps mode on this unit.
- Hardware controls that actually respond: brightness, contrast, saturation, sharpness, gamma,
  power-line frequency (50/60 Hz), focus (relative value) and focus-auto; an exposure control
  responds but its semantics need confirmation. No hardware gain, hue, white-balance temperature,
  backlight, ROI, bit depth, trigger.
- Extension units exist in the descriptor but stall on all standard requests — treat as
  unavailable unless firmware-specific research succeeds.
- Therefore: most "exposure/gain/WB" UX on this camera will be **software**; features must be
  capability-gated and tested on other UVC cameras where possible (the app targets any UVC camera;
  Touptek SDK backend can be added as optional for Touptek devices).

## 8. Two-sided board scan (front/back registration) — P2

Workflow: scan the front side with Board Scan (tiled stitching) → flip the PCB → scan the back
side → register back to front in a "Two-sided" view → overlay/toggle/compare or export aligned
images. Measurements and markings can then be shared in one board coordinate frame.

| Feature | Notes |
|---|---|
| Side tabs in Board Scan | Independent StitchSession per side (Front / Back); switch freely, re-scan or undo tiles per side |
| Auto align — by board shape | Segment board silhouette from background (border colour model + largest component), fit mirrored similarity (flip + rotation + translation ± small scale) from contour moments/PCA, refine with ICP on contour points, score by mask IoU |
| Auto align — by holes/vias | Detect circular through-holes/vias/annular rings on both composites (multi-scale blob + circle fitting, radius filter), then RANSAC over point pairs under mirrored similarity; refine with least-squares/ICP on inliers; radius-consistency and non-collinearity checks; report inliers + RMS residual |
| Auto (combined) | Shape for coarse pose → holes for precise refinement; if neither reliable, prompt for manual |
| Manual align | User clicks 2–3 corresponding features (e.g. mounting holes/vias) on front and back; mirrored similarity fitted by least squares; residual shown; undo/reset point pairs |
| Manual adjustment | Rotation nudge (±0.1°/1°), flip H/V, translate drag, scale lock/unlink; opacity slider for overlay preview |
| Result views | Front / Back / Overlay (onion-skin slider) / X-ray tint (back tinted cyan); overlay export (aligned back in front frame, transparent elsewhere), both composites saved |
| Measurement integration | Registered transform maps points between sides; through-hole checks (front vs back pad mismatch), alignment report |
| Persistence | Both side composites + registration transform stored in the project / sidecars; re-openable later |

Engine API (`om-align`): `MirrorTransform` (mirrored similarity 3×3, point mapping, invert/compose,
image warp), `detect_holes(image, cfg) -> Vec<DetectedFeature>`, `detect_board_mask(image)`,
`align_sides(front, back, cfg) -> AlignmentResult { transform, method, confidence, inliers,
matched_pairs, residual_rms_px }`, `apply_manual_pairs(front_pts, back_pts, mirror) -> AlignmentResult`.
Synthetic tests use a generated board with holes/vias and mirrored/rotated/exposure-shifted back.
