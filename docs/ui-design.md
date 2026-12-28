# UI/UX Design Brief — Modern OpenMicro

**Positioning:** a modern capture-and-measurement instrument for Windows, macOS and Linux.
Working title: **OpenMicro**.

Requirement: expose the same functions as the legacy vendor software (MII ImageView 2021,
VimicroCam, Draw) but with a modern, calmer, more productive UI. Optimised for electronics work:
PCB reverse engineering, inspection, and soldering/rework. Must include Electroscope-style marking
and calibrated measuring.

---

## 1. Design direction

Three candidate directions were considered:

- **A. "Graphite Bench"** — neutral charcoal surfaces, physical-instrument cues (thin tick marks,
  engraved labels, wide sliders with detented centre), one acid-lime accent for interactive state.
  Reads as a lab instrument, not a SaaS dashboard.
- **B. "Darkroom Loupe"** — chrome recedes to hairlines, nearly black canvas, cyan accent, maximum
  image area. Excellent for long viewing; weak at surfacing the breadth of controls.
- **C. "Lab Notebook"** — warm paper light theme, ink typography, serif display for reports.
  Best as the light variant, not the primary.

**Recommendation: "Darkroom Instrument"** = A's structure and accent, B's canvas-first restraint,
C's palette as the optional light theme.

- **Dark-first** (`#0E0F11` window, `#070809` canvas). Microscope imagery, fluorescence and
  low-light frames sit best against near-black; the UI never competes with the specimen. The canvas
  stays dark in the light theme too.
- **One accent: "aperture lime" `#C9F26B`** for selection, focus rings, active tabs, primary
  actions. Blue is not the brand accent; blue appears only where it carries meaning.
- **Overlay semantics are fixed and never reused for UI:** exposure/ROI amber, measurement cyan,
  white balance rose, focus/success green, error red. Overlays get a 1 px dark keyline so cyan
  strokes survive on a bright specimen.
- **No atmosphere for its own sake:** no glassmorphism, no gradient meshes, no background
  animation. The "wow" comes from the image filling a calm, precise frame. A subtle 2% film-grain
  or vignette on the canvas surround is the only texture.
- **Long-session comfort:** low-contrast panel separators, no pure white text on pure black for
  body copy (`#ECEEF0` on `#15171A`), dimmable canvas surround ("dim room" toggle), optional
  "Focus mode" that hides all chrome.

---

## 2. Information architecture & main window

### Zones

1. **Title/mode bar** — app name, workspace switch **Live | Analysis**, document tabs, **Quick
   actions (⌘K / Ctrl K)**, theme, settings.
2. **Instrument strip** (second row, always visible in Live) — the true toolbar: camera picker with
   live mode and fps, exposure Auto/Manual + value, focus step buttons, and the capture cluster
   (Freeze, Snap, Record). Keeps the eye on one line, like Electroscope's instrument bar.
3. **Left icon rail** (48 px) + **context panel** (300–320 px, collapsible): Capture, Library,
   History, Layers, Measurements.
4. **Canvas** with document tabs (Live tab pinned first; snaps and opened files as tabs with dirty
   dots).
5. **Right inspector** (320 px, collapsible): properties of whatever is selected — measurement
   object, layer, calibration, image info, or an active processing operator.
6. **Bottom dock** (240–280 px, resizable, collapsible): Measurements sheet, Layers, History,
   Processing queue, Histogram. Auto-opens when a result arrives.
7. **Status bar** (24 px): camera state, resolution/fps/format, calibration, zoom, disk space,
   background jobs.

```
┌────────────────────────────────────────────────────────────────────────────┐
│ ●●●  OpenMicro     Live │ Snap_0042 ● │ Snap_0039        [⌕ Quick actions ⌘K] ⚙│
├────────────────────────────────────────────────────────────────────────────┤
│ [◉ UVC Microscope ▾]  3840×2160 · 30 fps  │ Auto│Manual  Exp 12.4 ms  ▣ ROI │
│ Brightness ━━●━━  Contrast ━●━━━  Focus − + AF        [⏸ Freeze][◉ Snap][⏺ Rec]│
├──────┬──────────────────────────────────────────────────┬──────────────────┤
│ ▣ Cam│ [Live ●] [Snap_0042 ×] [Snap_0039 ×]         +   │ Inspector        │
│ ▤ Lib│ ┌──────────────────────────────────────────────┐ │ Line 3           │
│ ◷ Hist│ │                                              │ │ Length   42.7 µm │
│ ⬡ Lyr│ │             MICROSCOPE IMAGE                 │ │ Angle    31.4°   │
│ ∑ Meas│ │   overlays: scale bar · exposure ROI · label │ │ Style ────────   │
│      │ │                                              │ │ Layer  Measures  │
│      │ └──────────────────────────────────────────────┘ │ [Convert][Delete]│
│      │      ╭ [▭][╱][◯][A][⌗]   ╱  Fit  100%  ╱ ╮        │                  │
├──────┴──────────────────────────────────────────────────┴──────────────────┤
│ Measurements │ Layers │ History │ Processing │ Histogram            ⌃ hide │
│ #  Type    Value    Unit   Layer      Label                                 │
│ 1  Line    42.7     µm     Measures   nucleus diameter                     │
├────────────────────────────────────────────────────────────────────────────┤
│ ● Camera live · 3840×2160 @ 30 fps · MJPEG · 1.00 µm/px · 42% zoom · 128 GB │
└────────────────────────────────────────────────────────────────────────────┘
```

Analysis mode swaps the left panel to Library and the inspector to the active operator; the
instrument strip is replaced by a slim **Process** bar (operation picker and recent operations).

### Taming the 21 legacy camera groups

| Tier | Where | Contents |
|---|---|---|
| **Pinned** | Instrument strip | Camera list, live resolution, fps, exposure (auto/manual), focus, Freeze, Snap, Record |
| **Primary** | Capture panel, always open | Capture & Resolution (snap vs live res, snap format), Exposure (target + ROI), Focus, White balance, Image adjustments (brightness, contrast, saturation, sharpness, gamma), Reset group |
| **More image** | Capture panel, expanded on demand | Color/Gray, Flip, Rotate (0/90/180/270), Negative, Tone mapping (log/poly) |
| **Sensor & timing** | Collapsed "Sensor" section | Bit depth, frame rate limit, power line 50/60, sampling (bin/skip), ROI, digital binning, histogram |
| **Calibration & presets** | Collapsed "Calibration" + "Presets" | Dark field, flat field (capture/enable/import/export), black balance, gray calibration, parameter profiles |

**Capability model.** Every control declares its source: **Camera** (hardware), **Software**
(pipeline after the sensor), or **Unavailable**. On the connected UVC unit, brightness, contrast,
saturation, sharpness, gamma, power line and focus are Camera; white balance, gain, hue and (if
probing fails) exposure time are Software, sitting under a labelled *"Software adjustments —
applied after capture, not in the camera"* group with an `SW` chip. Unavailable controls are
**hidden by default**, surfaced as disabled entries when searched or when "Show unsupported
controls" is enabled in the panel's overflow menu, each with a one-line reason ("This camera does
not expose gain"). The exposure control is probed on connect and labels itself honestly:
"Exposure (camera)" or "Exposure (software)".

```
┌──────────────┬───────────────────────────────┬─────────────────────────────┐
│ Library      │ [EDF_01 ×] [Stack_12 ×]       │ Process · EDF               │
│ ▾ 2026-12-28 │ ┌───────────────────────────┐ │ Inputs    12 frames ▾       │
│  ▸ ▢ ▢ ▢     │ │                           │ │ Method    Depth map ▾       │
│  ▸ ▢ ▢       │ │   merged preview (live)   │ │ Contrast  [━━━●━━]          │
│ ▾ 2026-12-20 │ │   parameters preview here │ │ ☑ Align frames ☑ Denoise    │
│              │ └───────────────────────────┘ │                             │
│  Select 3 →  │                               │ [Preview] [Cancel] [Apply]  │
│  Stitch, EDF,│                               │ Progress ▓▓▓▓▓▓▓░░░ 68%     │
│  HDR, Color  │                               │                             │
└──────────────┴───────────────────────────────┴─────────────────────────────┘
```

---

## 3. Panel-by-panel spec

### Capture panel
- **Camera**: device cards (name, bus, capability summary); click to go live; rescan.
- **Capture card**: Snap (F8), Continuous snap, Time-lapse (interval, count, end time), Record
  (F9) with format H.264/H.265 MP4, bitrate, fps; Broadcast lives under "More".
- **Resolution**: Live mode dropdown with available modes and their fps; Snap resolution (same or
  still); Snap format RGB24 / RGB48 / RAW shown only as supported.
- **Exposure**: Auto | Manual segmented control; target slider; exposure-time slider with numeric
  entry; ROI toggle that draws the amber exposure rectangle on the canvas (dragging it re-targets
  auto exposure); gain under Software if absent in hardware. Power-line 50/60 sits beside exposure
  because it affects banding.
- **Focus**: − / + relative steps with a fine/coarse toggle, Auto Focus (one-shot), and a live
  sharpness meter (16-bar) that peaks when in focus — the single most useful modern affordance for
  a manual microscope.
- **Image adjustments**: rows of label + slider + value; double-click resets; `SW` chips where
  applicable.
- **Calibration wizards**: Dark field (prompt "cover the light", capture N frames, Enable,
  Export/Import), Flat field (remove sample, capture N, Enable, Export/Import `.ffc`, warn on
  change of exposure/optics), Black balance, Gray calibration. Wizards are inline in the panel
  with a step checklist, not modal chains.
- **Presets**: profile dropdown (Factory, user profiles), Save / Load / Overwrite / Manage; option
  "Apply this profile when this camera connects".

### Canvas & overlays
Pinch zoom, two-finger pan, Fit (F), 100% (1), zoom percentage control, mini-map when zoomed
beyond 200%, pixelated rendering beyond 800% (so users see real pixels). Scale bar and rulers
respect calibration. ROI, exposure target and WB sampling rectangles are first-class overlays with
drag handles and numeric entry. Grids (auto/manual/presets), watermark and video overlay/marker
(from Setup) appear under an **Overlay** popover. Contextual overlay toolbar floats bottom-centre
only while an overlay tool is active.

### Measurements
Tools: Select, Point, Line, Multipoint line, 3-point line, Horizontal/Vertical (modifier-drag),
Parallel, Two parallels, Vertical (3/4 points), Rectangle, Ellipse, Circle (centre+radius,
2-point, 3-point), Annulus, Two circles, Arc, Angle (3/4 points), Polygon, Curve, Text, Arrow,
Scale bar; Z-order controls. Dock table columns: #, Type, Value(s), Unit, Layer, Label;
sort/filter; selecting a row highlights and centres the object; inspector edits geometry, style,
coordinates and calculation; delete/convert. Calibration controls: stage-micrometer line
calibration, magnification presets, length and angle units. Export CSV (with append/reset), Excel,
HTML, print/PDF sheet.

### Layers
Background layer (image, locked) plus overlay layers; eye toggle, thumbnail, lock, rename, reorder,
current-layer indicator; context actions New, Remove, Show/Hide, Rename, Export to Image (flatten,
F2), Export to Excel (F3/F4), Export all. History (legacy Undo/Redo sidebar) becomes a separate
**History** panel with true undo/redo and the ability to copy any past state to a new document.

### Library (Browse)
Folder tree, session-grouped thumbnail grid, sort by name/type/size/width/height, large/small
icons, refresh, properties, rename/delete via OS, drag-drop import, multi-select → Stitch, EDF,
HDR, Color Composite, or Batch. Double-click opens a tab; drag to canvas opens.

### Histogram
Compact sparkline in the Capture panel; full view in dock or inspector: RGB/luma/R/G/B channels,
log/linear, draggable black/white points with numeric fields, Auto, Defaults, clipping indicators.

### Processing
A **Process** button opens a searchable operation list (Adjust, Filters, Denoise, Sharpen, Tone,
Morphology, Segmentation & Count, Stacking, Stitch, HDR, EDF, Deinterlace, Color Composite, Line
Profile, Surface Plot, Pseudo Color, Range, Binary). Choosing one turns the **right inspector into
an operator panel**: Inputs → Parameters → live Preview on canvas → Apply/Cancel. Stack/EDF/HDR/
Stitch bind naturally to multi-file selections with a frame list. Segmentation (Manual, Watershed,
OTSU dark/bright, RGB/HSV histogram, Color Cubic) previews the mask overlay and sends the Count
Result to the Measurements dock. Long jobs appear in the Processing queue with cancel and optional
completion notification. Never a modal dialog per operation; never lose the ability to pan/zoom
the preview.

### Preferences
Tabs: General/Appearance, Capture & Quick Save, Recording, Files & naming, Measurement (units,
sheet, object defaults), Grids, Metadata, Camera defaults, Shortcuts, Advanced/Diagnostics.
Options that historically required restart are applied live where possible and marked clearly
otherwise.

### Capture & recording UX
Snap adds a tab and a thumbnail that slides into a strip at the canvas corner (Open / Reveal),
with an optional 60 ms shutter pulse and sound, both disableable. Recording shows a persistent REC
pill in the instrument strip *and* a canvas corner timer with Stop; Escape never stops a recording
silently. Time-lapse shows "frame 41 of 120" and next-frame countdown.

### Notifications
Toasts bottom-right above the status bar, 5 s, with actions. Disconnect: canvas dims, keeps the
last frame, and shows an inline card "Camera disconnected — reconnecting (attempt 2)… [Retry]
[Choose camera]"; live controls disable, open images stay editable, recording is finalized safely.
Reconnect: toast "Camera reconnected — settings restored", controls re-probe, live tab resumes
automatically. No modal interruption for hot-plug events.

---

## 4. Modernised interactions

- **Dual auto/manual** as a segmented `Auto | Manual` control beside each relevant value. In Auto
  the slider is read-only but tracks the live hardware value; switching to Manual seeds from the
  current value so the image never jumps.
- **Slider + numeric entry**: value is always editable (click, type, Enter); arrow keys step,
  Shift ×10, Home/End to limits; scroll wheel over a focused row nudges. Units are shown in the
  field.
- **Per-control reset** via double-click on the label/slider and a small reset icon that appears
  only when modified; a modified dot marks non-default values; group "Reset all" is explicit.
- **Profiles** instead of a Factory/User dropdown bolted to one group: named presets with camera
  binding, import/export JSON, "1:1 compare" toggle against factory defaults.
- **Keyboard**: F8 Snap, F9 Record, F6 Live tab, Space-hold pan (not freeze), F fit, 1 100%, +/−
  zoom, P pan, M measure tool cycle, V select, R rectangle, Del delete, ⌘/Ctrl Z/Y undo/redo,
  ⌘/Ctrl K quick actions, ⌘/Ctrl , preferences, Tab hide chrome. Full shortcut sheet in
  Preferences.
- **Quick actions palette** (optional but recommended): search commands *and* settings ("flat
  field", "white balance", "EDF"); disabled results show the capability reason.
- **Contextual overlay toolbar** and **right-click on canvas**: Copy, Crop to selection, Measure
  here, Add to sheet, Convert to image layer, Export selection, Zoom to selection.
- **Tabs**: Live pinned first, snaps and files after; dirty dot; middle-click/⌘W closes; drag to
  reorder; optional tear-off is out of scope for v1.
- **Drag-drop** files onto canvas/Library to open; drag a measurement row onto Library to export.

---

## 5. Design tokens

| Token | Dark (default) | Light |
|---|---|---|
| Window base | `#0E0F11` | `#F3F1EC` |
| Panel | `#15171A` | `#FBFAF7` |
| Raised | `#1C1F23` | `#FFFFFF` |
| Hover / selected | `#24282D` / `#2C3138` | `#EFECE5` / `#E6E2D8` |
| Canvas | `#070809` | `#141517` |
| Line / soft | `#2A2E34` / `#1F2227` | `#DAD6CC` / `#E8E4DA` |
| Text 1/2/3 | `#ECEEF0` / `#A3A9B0` / `#70777F` | `#1A1B1D` / `#565B62` / `#7C8289` |
| Accent / ink | `#C9F26B` / `#10150A` | `#44751A` / `#FFFFFF` |
| Exposure overlay | `#FFB454` | `#B45F06` |
| Measurement overlay | `#5AD1E6` | `#0A6F82` |
| White balance overlay | `#F58BD0` | `#A8357F` |
| Success / warning / danger | `#6FDD9A` / `#FFC857` / `#FF6B6B` | `#1E7A4C` / `#8A5A00` / `#C0392B` |

**Typography** — UI: **Instrument Sans** (variable, 400–700). Display/editorial (welcome, empty
states, report covers): **Instrument Serif** italic. Numerals, calibration, shortcuts, status:
**JetBrains Mono**, tabular. CJK falls back to PingFang SC / Noto Sans CJK / Yu Gothic. Scale
11 / 12 / 13 / 15 / 18 / 24 / 34 / 44 px; body 13/1.45, headings 1.2; numeric readouts tabular.

**Space & shape** — 4 px base: 2, 4, 8, 12, 16, 20, 24, 32, 40, 48. Control height 28 compact /
32 default; slider track 4 px, thumb 12 px with 24 px hit area; panel padding 16. Radii: 4
inputs/buttons, 8 cards/popovers, 12 modals; pill only for Auto/Manual and REC.

**Elevation** — Dark: 0 flat, 1 = lighter surface + 1 px top highlight, 2 = popover
`0 8px 24px rgba(0,0,0,.5)` + border. Light: `0 1px 2px rgba(26,27,29,.06)`, popover
`0 12px 32px rgba(26,27,29,.12)`. Shadows never on canvas overlays; those use the dark keyline.

**Motion** — durations 90 ms (hover/press), 140 ms (toggles, tabs), 200 ms (panel/dock slide,
toast in), 280 ms (dialogs). Easing `cubic-bezier(.2,.7,.2,1)`, no bounce, no spring. Video,
histogram, focus meter and slider values update without animation. Under
`prefers-reduced-motion` (and an in-app switch) durations become 0 and slides become fades; the
REC dot uses a slow opacity pulse only.

**Icons** — 1.5 px stroke, 20 px grid (16 px in dense rows, 24 px on the rail), Lucide as the base
set, with custom glyphs for measurement tools (annulus, 3-point circle, two parallels, arc) drawn
in the same weight. Colour only for state dots and overlay tools.

---

## 6. Accessibility & platform notes

- **Keyboard**: every control reachable and operable; logical tab order (instrument strip → panel
  → canvas → inspector → dock); visible 2 px accent focus ring with 1 px dark offset; arrow-key
  nudging on canvas (1 px, Shift 10 px); Escape cancels the active overlay/wizard; focus is
  restored when panels close. Canvas tools announce their state ("Rectangle drawn, 3 objects on
  layer Measurements").
- **Contrast**: body text ≥ 4.5:1, large text ≥ 3:1, focus/selection ≥ 3:1; tertiary text never
  carries essential information below 12 px; overlay colours are never the only differentiator
  (different line patterns/icons per overlay type).
- **DPI**: everything in logical pixels × per-monitor scale; vector icons and font rasterisation;
  images rendered with GPU sampling and a crisp "actual pixels" path at 1:1; tested at 1280×800,
  1440×900, 1920×1080 @ 200%, 3840×2160 @ 150%. Minimum window 1024×640; below 1280 px side
  panels become overlay drawers; below 1100 px the dock collapses to tabs only.
- **Platform**: macOS — traffic lights inset in the title bar, native menu bar, ⌘ modifiers,
  native sheets for Open/Save/Export, pinch and two-finger pan. Windows/Linux — native title bar,
  in-window command bar carries menu-like groups, Ctrl modifiers, Alt access keys in menus,
  native file dialogs; Linux must not rely on a portal being present. Hover-only affordances are
  always duplicated in the context menu and inspector. Wheel zooms the canvas only with a modifier
  held (pan otherwise), with a preference to swap. Touchscreens get 44 px targets when detected;
  the UI is otherwise pointer/trackpad first.

---

## 7. What not to copy from the legacy UI

1. The **21-group accordion sidebar** as the primary interface — endless scrolling, no hierarchy,
   camera, capture, histogram and parameter files all the same weight.
2. **Tiny 11 px bitmap icons, bevels, gradients, group boxes and modal dialogs for every numeric
   entry** (Exposure Time, ROI, and similar). Numeric editing belongs inline.
3. **Hidden tool modes**: an ROI, white-balance region or exposure rectangle silently active on
   the canvas with no visible state or exit. Every overlay mode must be visible, cancellable, and
   reversible.
4. **Undo/Redo as a sidebar list of operations** instead of a real undo stack plus a History panel.
5. **Menu-only discoverability.** If a command exists only under Process → Segmentation & Count,
   most users will never find it; every command must also be in the palette and in visible UI.
6. **Opaque acronyms** — EDF, HDR, LCC, AMSR, HMS, BM3D, USM, OTSU, ROI — used as button labels
   without plain-language subtitles or a one-line explanation in the operator panel.
7. **Destructive actions without confirmation or recovery** (overwrite parameter file, re-capture
   flat field, discard stack), and **"restart required"** for settings that could apply live.
8. **Separate top-level windows** for video, image, Browse and measurement sheet, each with its
   own toolbar. Replace with tabs, panels and one dock.
9. **Fixed-pixel layout and non-DPI-aware rendering**; fonts and hit areas that do not scale.
10. **Word/Excel as the only serious output path.** CSV, PNG/TIFF, PDF report and clipboard must be
    first-class; Office export is a convenience, not the pipeline.
11. **A wordmark/visual identity built from default system styling.** The app should feel like an
    instrument with a point of view, not a re-skinned file dialog.

---

## 8. Electronics workbench: PCB reverse-engineering, inspection, rework

Task presets are **starting configurations, not modes**: any control can still be changed, the
preset chip then reads e.g. *Solder · modified* with a one-click reset, and no capability is ever
removed. Annotations and measurements are vector objects on layers, always editable and never
baked into pixels unless exported.

### 8.1 Task presets

The preset chip sits in the title/mode bar beside Live | Analysis (`Solder ▾`), remembered per
user; "Save current as preset…" is in its menu. The Solder preset forces the Live workspace.

| Preset | Live mode / capture | Image defaults | Layout & dock emphasis | HUD / tools |
|---|---|---|---|---|
| **Solder** | Lowest-latency mode ≥1080p (720p60 if offered; 1080p30 on this UVC unit). Snap from buffer or camera at live res. | Exposure and WB **locked**; sharpness high, gamma neutral, contrast moderate. | Panels collapsed to the icon rail, no dock, no tabs unless snapped. Only Freeze, Zoom, Snap, Record remain. | Lock chip, focus meter, replay scrubber, zoom preset. Marking and caliper toolbars hidden until armed. |
| **Inspect PCB** | 3840×2160 @ 30 fps live; 4K snap. | Auto exposure with ROI, WB locked after one-click gray; neutral colour; histogram available. | Dock open on Measurements; left panel on Layers; right inspector on the selected caliper. | Pinned calipers, tolerance chips, Board-map toggle. Quick Caliper defaults to **Width**. |
| **Read IC marking** | 1080p30 live for framing; Snap at 4K so the package fills the frame. | Contrast and sharpness raised, gamma lifted slightly; optional grayscale and "marking contrast" boost. | Dock open on Markings; palette pinned; inspector is the text field. | `N` armed by default: click IC, type "STM32F103C8T6", Enter, next IC. Badge numbering restarts per package. |
| **Photograph board** | 4K30 live; 4K snap, quick choice of TIFF / PNG / JPEG. | WB auto then locked; flat-field correction offered; HDR optional; focus peaking on. | Dock open on Histogram; adjustments panel open. | Overlays off by default; optional burned-in scale bar and a light annotation set. No calipers unless invoked. |
| **Reverse-engineer** | 4K30 live; 4K snaps. | WB locked, exposure manual after framing; neutral colour. | Layers + Measurements dock; palette pinned; each net gets its own layer. | Board-map view, freehand trace, quick caliper (Distance), pin legend. |

### 8.2 Marking tool palette

One compact floating palette, bottom-centre; pinned above the dock in Inspect/Reverse-engineer,
hidden in Solder until a marking key is pressed.

- **Tools**: Callout `N` (numbered badge, leader arrow, text label), Text `A`, Highlight box `B`
  (rectangle/ellipse, 12% fill), Trace `G` (freehand or click-polyline to follow a track or pin
  row, simplified on commit), Pointer arrow, Pin dot.
- **Style popover** (remembered per tool and per layer): six inks — silkscreen white `#F4F1EA`
  (default), marker yellow `#FFD447`, coral `#FF7A59`, sky `#6CB6FF`, magenta `#F58BD0`, mint
  `#7BE0C0`; width Thin 1.5 / Regular 2.5 / Bold 4 px **at any zoom** (screen-constant); text
  12/14/18. Every stroke keeps the 1 px dark keyline so it reads on solder mask, bare metal and
  white silkscreen. Lime stays reserved for UI state.
- **Badges**: 18 px filled circle in the ink colour with a dark digit; auto-increment is scoped to
  the layer, resettable or renumbered from the layer menu. Hold Alt while placing to omit the
  number.
- **Layers per net or note**: palette and Layers dock share the active-layer selector — "Net:
  3V3", "Net: GND", "Note: cold joint", "Pins U3". A layer can define a default ink, so everything
  on "Net: 3V3" is yellow without touching the popover. If no layer is chosen, a "Markings 1"
  layer is created automatically.
- **Fast model**: `N` → click target → inline field opens at the label (no dialog) → type → **Enter
  commits and immediately re-arms the next callout with the next number** → `Esc` ends the chain.
  Double-click edits text; the inspector edits badge number, label and style. The label sits
  16 px up-right of the target, connected by a leader you can drag independently.
- **Live and snapshot parity**: same keys and palette in both. Markings drawn on live are anchored
  to sensor pixels; a snapshot copies all visible layers into the new document as editable
  objects. Toggle a layer as "sticky" to carry it into every subsequent snap.

### 8.3 Quick Caliper

`M` arms the preset's caliper type — **Distance, Width/Spacing, or Diameter** (chosen from a small
segmented control on the caliper chip, remembered per preset). Click the first edge, click the
second edge: the measurement commits instantly, with a midpoint chip showing value, unit, verdict
and pin icon.

- **Units**: stored internally in µm; displayed as mm, µm or mil via the chip's unit dropdown.
  Per-document default unit; switching only changes display.
- **Calibration indicator**: always-visible chip in the status bar and compactly in the Solder HUD
  — `● Calibrated · 1.00 µm/px · 40×` (green dot) or `● Uncalibrated · px` (amber). Clicking opens
  calibration, which offers a stage micrometer **or a known pin pitch** (2.54 / 1.27 / 0.5 mm:
  click two pin centres). Changing zoom, objective or magnification flags "Recheck calibration".
- **Tolerance and verdict**: a layer can carry a tolerance rule (e.g. "Width on Net: 3V3 =
  12.40 mm ±0.15"), which every caliper on that layer inherits and evaluates automatically;
  individual limits are editable on the chip. The verdict chip uses icon plus text — `✓ PASS`
  green, `✕ FAIL` red, nothing when no tolerance is set — never colour alone.
- **Pinned calipers**: `K`, the chip's pin icon, or right-click → Pin caliper. Pinned lines persist
  per camera across frames, are listed under "Pinned" in the Layers dock, and can be pinned/
  unpinned in bulk. Because they are anchored to pixels, they draw **dashed while live and solid
  while frozen**, and snapping copies them into the snapshot. Pin only candidates for "always-on":
  widths, clearances, pin pitches.

### 8.4 Solder preset HUD

Solder optimises for latency and calm: 1080p30 (or 720p60 where available), the lowest-latency
capture path, no animation on the canvas, and no dock or side panels. Exposure and WB show a
single `🔒 Locked` chip; unlocking asks once and marks the preset modified. The focus meter is a
20-segment bar with a held peak, fed by a per-frame sharpness value. `Space` becomes **Freeze /
Replay** in this preset (panning stays on trackpad, middle mouse or `H` drag); freezing reveals a
5 s scrub bar with frame stepping so the moment before or after reflow can be inspected, and
"Keep frame" saves it. `Z` cycles zoom presets (Fit → 100 → 200 → 400 → 800%), anchored under the
pointer.

```
┌────────────────────────────────────────────────────────────────────────┐
│ ●●● OpenMicro   Solder ▾   UVC Microscope · 1080p30      🔒 Locked  [⌕] │
│ [⏸ Freeze Space] [Zoom 200% Z] [◉ Snap F8] [⏺ Rec F9]                   │
├────────────────────────────────────────────────────────────────────────┤
│  ┌──────────────────────────────────────────────────────────────────┐  │
│  │                 LIVE IMAGE — no dock, no side panels             │  │
│  │                        ╭ ③ "C14" ─────┐                          │  │
│  │                        │              ▼                          │  │
│  │                        └──────────► [joint]                      │  │
│  └──────────────────────────────────────────────────────────────────┘  │
│   ● Calibrated · 1.00 µm/px          focus ▁▂▄▆█▇▅▃▂▁▂▃▅▆▇█ peak      │
├────────────────────────────────────────────────────────────────────────┤
│ ● live · 1080p30 · 28 ms · exp locked 8.2 ms · WB locked 5200K         │
└────────────────────────────────────────────────────────────────────────┘
```

```
┌────────────────────────────────────────────────────────────────────────┐
│ ●●● OpenMicro   Reverse-engineer ▾   UVC · 4K30   Auto│Manual   [⌕]     │
├──────┬───────────────────────────────────────────────┬─────────────────┤
│ ▣ Cam│ [Live ●] [Board_01 ●] [Macro_U3 ×]            │ Caliper · Width │
│ ⬡ Lyr│ ┌───────────────────────────────────────────┐ │ 0.20 mm  ✕ FAIL │
│ ∑ Meas│ │  ② U3    ┌──────┐   12.40 mm ✓           │ │ min 0.25 mm     │
│ ⌗ Net│ │  ───────►│ QFN  │◄──────────── (pinned)    │ │ mm ▾  [📌][±]   │
│      │ │          └──────┘  0.20 mm ✕ (≥0.25)     │ │                 │
│      │ └───────────────────────────────────────────┘ │                 │
│      │  ╭ [➤ N][A][▭][✎]  ╱ ●●●● ╱ 2.5 px ╮  [Image│Board│Compare]     │
├──────┴───────────────────────────────────────────────┴─────────────────┤
│ Measurements │ Markings │ Layers │ History │ Processing                 │
│ #  Type    Value  Unit  Tolerance  Verdict  Layer                       │
│ 1  Width   12.40  mm    ±0.15      ✓ PASS   Net: 3V3                   │
│ 2  Space    0.20  mm    ≥0.25      ✕ FAIL   Net: 3V3                   │
└────────────────────────────────────────────────────────────────────────┘
```

### 8.5 Where markings, calipers, compare and board view live

- **Dock**: tabs become Measurements, Markings, Layers, History, Processing, Histogram.
  Measurements lists only calipers and geometry, with Tolerance and Verdict columns. Markings is
  the callout log (badge, text, layer) exportable as CSV for a pin legend or BOM note. Layers shows
  each layer's count of marks and measures, eye/lock, default ink and pinned items.
- **Tabs**: every snap and opened image carries its own layers, so markings on `Board_01` never
  leak into `Board_02`.
- **Clean toggle** `\`: hides every overlay, marking and caliper on live view or a snapshot; press
  again to restore.
- **Compare**: the canvas view chip switches Image / Board / Compare, mirrored in right-click and
  Quick Actions. Compare is a draggable wipe between the current view and a reference — a chosen
  snapshot ("Set as reference") for live rework, or the original for a processed image. In the
  live case the reference is scaled to the live preview; a mismatch warning appears if the live
  resolution changed.
- **Board map**: dims the image to ~30% and draws only net traces, callouts, pinned calipers and
  verdict chips on the dark canvas. Export as PNG (SVG optional) for a "board overlay" sheet; the
  same view is the natural home for "Print pin legend".
