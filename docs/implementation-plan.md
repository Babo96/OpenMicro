# Implementation Plan — OpenMicro (cross-platform USB microscope app)

**Status:** plan (pre-implementation). Companion docs: `docs/software-evaluation.md`
(vendor feature inventory + live camera findings), `docs/ui-design.md` (modern UI/UX brief),
`docs/feature-proposals-electronics.md` (electronics-focused feature proposals), and
`docs/device-findings.md` (raw device evidence).

---

## 1. Goal and scope

Build a native, cross-platform (macOS / Linux / Windows) desktop application that:

1. **Controls and streams any UVC USB microscope camera** — live view, camera/resolution/fps
   selection, capability-probed hardware controls, software fallback image pipeline, snapshot and
   recording.
2. **Reaches functional parity with the vendor software** (MII ImageView/ToupView + VS-V Draw +
   VimicroCam — see evaluation) for camera control, capture, measurement, annotation, image
   processing and workflow — with a modern, calmer UI and an electronics-first toolkit (PCB
   reverse engineering, inspection, soldering/rework) including Electroscope-style marking,
   calibrated measuring, task presets, pin templates, net tracing, EDF/HDR/stitch, compare views,
   project workspace and reports.
3. **Is honest about hardware capability**: the connected microscope (`0ac8:3420`, UVC 1.0,
   MJPEG-only, 7 modes up to 4K@30) exposes only brightness, contrast, saturation, sharpness,
   gamma, power-line frequency, a focus control and a stub exposure control. Missing controls
   (gain, WB, hue, exposure, backlight) are provided as *software* adjustments, clearly labelled;
   unsupported hardware features are hidden.

**Non-goals for v1:** ToupTek proprietary SDK features (RAW/bit-depth/ROI/trigger/cooling/ST4/IO),
Windows-only DirectShow graph editing, ODBC database, TWAIN, Word/Excel COM reports. A ToupTek
native backend can be added later via optional DLL binding; the architecture keeps a backend
slot for it.

**Guiding principles**

- Ship a usable core early (M1), then deepen in layers.
- Capability model everywhere: every control/capability says whether it is hardware, software, or
  unavailable — no fake buttons, no silent failures.
- One domain model, many surfaces: the same measurement/annotation objects feed the live canvas,
  snapshots, exports, reports and MCP/API.
- Prefer pure-Rust cross-platform implementations; isolate OS APIs behind narrow traits.
- Performance targets: 1080p30 live with <50 ms added latency; 4K30 playback when the machine can
  sustain decode; non-blocking UI; camera reconnect without restart.

---

## 2. Language and technology decision

### 2.1 Rust vs Go — recommendation: **Rust**

| Criterion | Rust | Go |
|---|---|---|
| Live 4K MJPEG decode + GPU display | Excellent: zero-cost abstractions, rayon/SIMD JPEG decoders (zune-jpeg, turbojpeg), wgpu native GPU | Workable but needs cgo for native capture/GPU/JPEG-turbo; pure-Go JPEG is slow at 4K30; Gio/Fyne frame display less proven |
| Native OS camera APIs | Mature: objc2-av-foundation (macOS), v4l2 (Linux), windows/Media Foundation (Windows), rusb (UVC controls) | Needs cgo per OS (AVFoundation/COM/V4L2); cross-compilation breaks with cgo |
| Image processing / analysis | Rich crates: image, imageproc, ndarray, rayon, kalman/geometry, zune-jpeg, opencv optional; easy parallelism | Weaker; most CV needs cgo OpenCV |
| Desktop GUI | egui/eframe (wgpu), iced, Slint, Tauri 2; fast custom canvas/overlays | Fyne, Gio, Wails; video/canvas performance and data tables weaker |
| Cross-platform packaging | cargo-dist/cargo-bundle/cargo-wix/Tauri bundler; notarization concerns same | Easy static binaries until cgo involved |
| Ecosystem for desktop/instrument apps | Growing; e.g., nokhwa, rusb, egui; active 2026 | Simpler language, faster onboarding, but GUI/native gaps |

Rust is the better fit for a 4K-capable instrument app with real-time image processing and a
custom canvas. Go would trade GPU/camera maturity for build simplicity; not worth it here.

### 2.2 Desktop UI stack — recommendation: **Rust + egui/eframe (wgpu)** for v1

| Option | Pros | Cons | Verdict |
|---|---|---|---|
| **egui/eframe (wgpu)** | Single language; trivial GPU texture display at 4K; immediate-mode canvas/overlay drawing is productive; egui_dock/egui_extras/egui_plot cover docks/tables/plots; AccessKit; native single binary; no webview dependency on Linux | Default look needs a custom theme to reach "Darkroom Instrument"; complex text editing/forms more manual; animations limited | **Primary choice** — lowest risk for live 4K camera + overlays; design tokens map to egui style, panels/widgets |
| Tauri 2 + Svelte/TS + WebGL | Best UI polish/accessibility/productivity for dense web-like screens; designer tokens map to CSS | 4K30 frame delivery via WebSocket + WebView JPEG decode is a performance risk (WKWebView/WebKitGTK/WebView2 differences); extra language; Linux needs WebKitGTK; IPC complexity | Alternative if UI polish dominates; keep UI layer swappable |
| iced / Slint | Native-ish modern look; GPU shaders; retained UI | Smaller canvas/table ecosystem; more boilerplate for rapid iteration | Not now |
| Electron | Reuse Electroscope patterns | Heavy, and Chromium gives no UVC controls on macOS (Electroscope's limitation) | Reject |

**Architecture rule:** core logic lives in Rust library crates with no UI dependency; the desktop
app is a thin egui shell. This leaves a future Tauri/web frontend or a CLI/MCP UI possible.

### 2.3 Key crates (indicative)

- **UI:** `eframe`/`egui`, `egui_dock` (docks/tabs), `egui_extras` (tables/images),
  `egui_plot` (histogram/line profile), `rfd` (native file dialogs), `muda`/`tray-icon` optional
  (native menus), `include_dir`/`rust-embed` (icons), `notify`.
- **Camera / OS:** `objc2`, `objc2-foundation`, `objc2-av-foundation`, `objc2-core-media`,
  `objc2-core-video`, `block2`, `dispatch` (macOS); raw IOKit USB FFI for `ControlRequest`
  (primary macOS control path; `io-kit-sys` or hand-written bindings), `rusb`/libusb as proven
  fallback; `v4l2`/`linuxvideo` or direct `nix` ioctls (Linux); `windows` (Media Foundation,
  DirectShow COM, IKsControl) (Windows); `pollster`.
- **Imaging:** `zune-jpeg` (pure Rust SIMD, default) and/or `turbojpeg` (libjpeg-turbo FFI, for
  4K throughput), `image` (PNG/JPEG/TIFF/etc.), `imageproc`, `fast_image_resize`, `rayon`,
  `palette`/`colorgrad`, `tiff`/`png`/`jpeg-encoder` for export, `imgref`, `wide` (SIMD).
  Optional `opencv` crate (only behind a feature flag) for calibration/homography/stitching/HDR
  where pure-Rust crates are not yet mature; `calib-targets` (pure Rust) for target/calibration.
- **GPU:** `wgpu` (via eframe). Custom shader pipeline for NV12/MJPEG scaling and adjustment
  filters.
- **Geometry/measurement:** `nalgebra`/`glam`, `kurbo` (vector shapes) or custom; `geo` optional.
- **Recording (hardware-first, see §5.2/§5.5):** platform hardware encoders preferred —
  macOS VideoToolbox/AVAssetWriter (H.264/HEVC), Windows Media Foundation Sink Writer with
  hardware transforms, Linux VA-API/V4L2-M2M via optional ffmpeg/GStreamer sidecar — with
  `openh264` (BSD-2; Cisco binary patent coverage) + `mp4` muxer as the always-available software
  fallback. MJPEG stream-copy (passthrough) to AVI/MOV where capture delivers MJPEG, as the
  zero-encode option. Record clean frames + overlay metadata separately where possible and burn
  overlays at export.
- **Persistence:** `serde`/`serde_json`, `toml` (settings), `directories` (config dirs),
  `rusqlite` optional (library index).
- **Networking/automation:** `axum`/`tokio` or `tiny_http` + `serde_json` (localhost MCP/HTTP),
  `uuid`, `sha2`.
- **Scripting (later):** `rhai` or `mlua` (Lua 5.4/LuaJIT) for MII-style Lua measure scripts.
- **Logging/diagnostics:** `tracing`, `tracing-subscriber`, `color-eyre`, crash report bundle.

---

## 3. System architecture

```
┌─────────────────────────────────────────────────────────────────────────────┐
│ apps/desktop  (egui/eframe + wgpu)                                          │
│  Workspace (Live / Analysis) · Panels · Canvas view (GPU frame+overlays)    │
│  Command palette · Dialogs/Inspectors · Shortcuts · Toasts · i18n           │
└───────────────▲───────────────────────────────┬─────────────────────────────┘
                │ state/events (channels)       │ commands
┌───────────────┴───────────────────────────────▼─────────────────────────────┐
│ om-app / om-session  (application service layer, no UI)                     │
│  CameraSession state machine · hotplug/reconnect · frame broadcast          │
│  ControlService (hardware+software merging) · Capture/RecordService         │
│  DocumentService (tabs, projects, undo/redo) · Automation (MCP/CLI later)   │
└───┬───────────────┬──────────────────┬──────────────────┬───────────────────┘
    │               │                  │                  │
┌───▼─────────┐ ┌───▼──────────┐  ┌────▼─────────┐  ┌─────▼──────────┐
│ om-camera   │ │ om-uvc/ctrl  │  │ om-image     │  │ om-annotate /  │
│ capture     │ │ control      │  │ pipeline     │  │ om-measure     │
│ backend     │ │ transport    │  │ LUTs/shader  │  │ objects, calib │
│ trait +     │ │ (libusb/V4L2/│  │ dark/flat,   │  │ caliper, tol,  │
│ OS impls    │ │ DirectShow/  │  │ filters,     │  │ templates, undo│
│             │ │ KsProperty)  │  │ histogram,   │  │                │
│             │ │ capability   │  │ focus,       │  │                │
│             │ │ probe        │  │ EDF/HDR/...  │  │                │
└─────────────┘ └──────────────┘  └──────────────┘  └────────────────┘
        │                    ┌──────────────┐  ┌──────────────┐
        └───────────────────►│ om-record    │  │ om-core      │
                             │ replay ring, │  │ types, config│
                             │ encoders/mux │  │ errors, events│
                             └──────────────┘  └──────────────┘
```

### 3.1 Crate/workspace layout

```
openmicro/
  Cargo.toml                # workspace
  crates/
    om-core/                # shared types: Frame, PixelFormat, CameraInfo, Capability, ControlId,
                            #   Calibration, Measurement, Annotation, Layer, Project, Settings
    om-uvc/                 # pure UVC protocol: descriptor parser, control selectors, request
                            #   encoding/decoding, XU helpers (unit-tested with uvc_config.bin)
    om-camera/              # CameraBackend trait + enumerate/open/stream/format logic
      src/macos.rs          #   AVFoundation capture (objc2)
      src/linux.rs          #   V4L2 mmap streaming (MJPEG passthrough + controls)
      src/windows.rs        #   Media Foundation SourceReader + DirectShow/KsProperty controls
      src/fake.rs           #   synthetic/test-pattern camera for tests/demo
    om-ctrl/                # ControlTransport implementations + capability probe + software
                            #   control fallback + auto-exposure loop
    om-image/               # decode, color conversion, adjustments (LUT + wgsl), histogram,
                            #   focus metric, calibration corrections, filters, later EDF/HDR/stitch
    om-annotate/            # annotation model/layers/undo/export, coordinate transforms, rendering
    om-measure/             # measurement objects, calibration, geometry, tolerance, sheet
    om-record/              # ring buffer/replay, MJPEG passthrough writer, H.264/HEVC encoders
    om-session/             # CameraSession + DocumentService; wires everything; testable headless
    om-automation/          # (later) MCP server + local API + CLI
  apps/
    desktop/                # egui/eframe app: UI shell, theme, canvas widget, panels, shortcuts
    cli/                    # (later) openmicro-cli: probe, snap, record, script
  docs/
  assets/                   # icons, fonts (Instrument Sans / Mono under OFL), test images
  analysis/                 # vendor analysis artifacts (not shipped)
```

---

## 4. Camera layer design

### 4.1 `CameraBackend` trait

```rust
trait CameraBackend {
    fn enumerate() -> Result<Vec<CameraInfo>>;           // id, name, vid/pid, formats, backend
    fn open(id: &CameraId) -> Result<Box<dyn CameraDevice>>;
}
trait CameraDevice {
    fn formats(&self) -> Result<Vec<VideoFormat>>;       // w, h, pixel_format, fps ranges
    fn configure(&mut self, fmt: &VideoFormat, fps: u32) -> Result<()>;
    fn start(&mut self, sink: FrameSink) -> Result<()>;  // raw frames: MJPEG or NV12/RGB
    fn stop(&mut self) -> Result<()>;
    fn control_transport(&self) -> Option<&dyn ControlTransport>;
    fn events(&mut self) -> Receiver<DeviceEvent>;       // disconnect, error, format-changed
}
```

Raw frame envelope: `Frame { seq, timestamp, width, height, format: Mjpeg | Nv12 | Rgba8 | Yuy2, data: Bytes, camera_id, calibration_rev }`.
The pipeline prefers **MJPEG passthrough** where the OS gives it; otherwise the OS decoder
output (NV12) is used. Only the latest frame is queued for live view (drop-stale policy).

### 4.2 Platform backends

| Platform | Capture | Hardware controls |
|---|---|---|
| **macOS** | AVFoundation: `AVCaptureDevice.DiscoverySession` → list devices/formats; `AVCaptureSession` + `AVCaptureVideoDataOutput` (NV12 `420v`, `alwaysDiscardsLateVideoFrames`), activeFormat + min/max frame duration; CVPixelBuffer → wgpu (NV12 shader) or vImage conversion. Hotplug via AVFoundation notifications. | **Primary: IOKit user-space USB `ControlRequest` directly to the VideoControl interface** (Chromium `uvc_control_mac.mm`, CameraController `UVCControl.swift`, CamDial reference this; no interface seize/open required on modern macOS). **Fallback (proven on this Mac): libusb class requests on endpoint 0 without claiming interfaces** — unprivileged and concurrent with AVFoundation streaming (same approach as `uvc-avf`). Parse descriptors; probe `GET_INFO`/ranges/`GET_CUR`; `SET_CUR` with read-back (this firmware returns timeout on writes but applies them). AVFoundation's own exposure/focus mode API is used opportunistically. |
| **Linux** | V4L2: enumerate `/dev/video*`; `VIDIOC_ENUM_FMT/FRAMESIZES/FRAMEINTERVALS`, `S_FMT` (MJPEG), mmap streaming, `poll`/`select`; decode MJPEG via zune/turbojpeg on worker threads; hotplug via udev netlink or inotify on `/dev`. Drop privileges not needed (video group). | V4L2 controls on the device fd: `VIDIOC_QUERY_EXT_CTRL`/`QUERYCTRL`/`G_CTRL`/`S_CTRL` (UVC PU/CT mapped to V4L2 CIDs). Vendor XU if kernel exposes; optional libusb raw path for experiments. Capability probe from `V4L2_CTRL_FLAG_READ_ONLY`/inactive and actual read-back. |
| **Windows** | Media Foundation: `MFEnumDeviceSources` (KSCATEGORY_VIDEO_CAMERA) → `IMFActivate`; `MFCreateDeviceSource` → `IMFSourceReader` (or `MFCreateSourceReaderFromMediaSource`), choose native MJPEG type (`MFVideoFormat_MJPG`) and read samples; fallback NV12/RGB32; set frame rate & size. Hotplug: `IMMNotificationClient`. | `IKsControl` on the MF media source / `IBaseFilter` to send `KSPROPERTY_VIDEOPROCAMP`, `KSPROPERTY_CAMERACONTROL`, `KSPROPERTY_EXTENSION_UNIT` requests (enumerate supported properties and ranges). DirectShow `IAMVideoProcAmp`/`IAMCameraControl` via `ICreateDevEnum` is the fallback/reference; validate concurrency with MF capture in M0 spike. |
| **Any/fallback** | `om-camera::fake` synthetic test pattern (generated moving + focus-blur pattern) for tests, CI and UI demos. | Virtual control set to exercise capability model. |

### 4.3 Capability probe and control model

- `Capability { id: ControlId, source: Hardware | Software | Unavailable, kind: Int | Bool | Menu | Button, min, max, step, default, current, flags: {get, set, auto_mode}, reason }`.
- Canonical control IDs: `brightness`, `contrast`, `saturation`, `hue`, `sharpness`, `gamma`,
  `white_balance_temperature`, `white_balance_component`, `backlight_compensation`, `gain`,
  `exposure_time`, `exposure_auto`, `power_line_frequency`, `focus`, `focus_auto`, `zoom`,
  plus raw XU controls (`xu:{unit}:{selector}:{name}`).
- Startup probe sequence: read descriptors/advertised controls → for each candidate issue
  `GET_INFO`/`GET_MIN/MAX/RES/DEF/CUR` with short timeouts → drop controls that stall or
  timeout → verify a test write+read-back lazily when user first changes a control (flag
  non-responsive like Electroscope). Cache results per camera/firmware in settings.
- **Software fallback layer (`om-ctrl`):** for missing controls, expose `Software` variants in the
  same canonical IDs with sensible ranges: brightness/contrast/saturation/hue/gamma/sharpness
  (reusing the image pipeline LUT/matrix), white balance temp/tint (gray-world or click-pick),
  exposure compensation (EV/factor), gain. Clearly flagged `SW`; UI groups them separately.
- **Auto-exposure loop (software):** sample mean/percentile luma in ROI on downscaled frame at
  ~10 Hz; PI controller adjusts software exposure factor (and hardware brightness only if no other
  option and user opts in); lock/ROI target; anti-flicker can use hardware power-line when
  available.
- **Persistence:** per-camera profile (device key: vid/pid/serial/name + resolution) stores
  controls, presets, calibration, orientation, annotation sticks.

### 4.4 Session lifecycle

- Connect → probe camera + controls → apply last profile (or default) → open stream at chosen
  format → start frame pump.
- Hotplug/disconnect: debounce, keep last frame, show inline reconnect card; retry with backoff;
  re-apply settings and re-probe on reconnect; finalize any recording safely.
- Stall detection: if no frame for N seconds, restart stream (up to K attempts) like Electroscope.

---

## 5. Imaging pipeline

### 5.1 Live path (GPU-first)

1. Capture backend produces raw frame (MJPEG bytes or NV12).
2. **Decode / colour conversion — off the CPU wherever the OS can do it**:
   - macOS: AVFoundation already hands us decoded NV12 (`420v`) from the UVC MJPEG stream — no
     CPU JPEG decode. Upload Y and UV planes as wgpu textures and convert/scale in the fragment
     shader (no CPU RGBA frame on the live path).
   - Linux: V4L2 delivers MJPEG; decode with `turbojpeg` on a worker pool (fast SIMD) for live
     view; where a V4L2 M2M / VA-API JPEG decoder exists, prefer it. Upload RGBA/NV12 to GPU.
   - Windows: Media Foundation SourceReader decodes MJPEG→NV12 in the OS pipeline and delivers
     NV12; GPU shader converts/uploads. Fallback: request raw MJPEG and decode with turbojpeg.
   - CPU fallback (`om-image::decode_frame`) remains for snapshot/export, tests, and machines
     where the GPU/OS path is unavailable.
3. **Adjustment stage** (wgsl shader for preview, deterministic CPU/math equivalent for
   snapshot/export): brightness, contrast, saturation, hue, gamma, white balance gains/temp-tint,
   invert/negative, tone mapping, optional sharpen (unsharp mask as separable shader pass) and
   dark/flat correction (per-pixel multiply/subtract texture or buffer).
4. **Display**: egui `TextureId`/custom wgpu render callback draws the frame with zoom/pan/rotation
   and pixel-exact 1:1 mode. Overlays (annotations, measurements, ROI rectangles, grid, scale bar,
   crosshair, reticle) are painted above in the egui layer using the same view transform.
5. **Meters**: histogram (RGB+luma, 256 bins, log/linear) and focus score (Tenengrad/Laplacian
   variance) computed on a downscaled copy (e.g. 1/4) at ≤15–20 Hz on a background thread.
6. **Backpressure/latency**: latest-frame ring of 1; camera buffer depth minimal; measure
   capture→display latency (timestamp through stages) in diagnostics.

### 5.2 Hardware acceleration (decode / encode) — design

**Requirement:** use OS-native hardware acceleration where available, *especially for recording*,
to keep CPU/OS load low; fall back to software transparently.

**Decode**
- *Live:* OS decode + GPU colour conversion as in §5.1; software adjustments become a wgsl shader
  stage (brightness, contrast, saturation, hue, gamma, WB gains, invert, tone map, optional
  sharpen pass) so the CPU only handles camera hand-off and small control transfers. Overlays
  stay vector in the egui layer.
- *Video playback (later):* OS hardware decode — macOS VideoToolbox/AVPlayer; Windows Media
  Foundation SourceReader with DXVA (`MF_SOURCE_READER_D3D_MANAGER` + D3D11 device manager);
  Linux VA-API/GStreamer. CPU fallback only if native decode fails.

**Encode (recording)** — `VideoEncoder` abstraction in `om-record`:

```text
EncoderConfig { codec: H264 | Hevc, width, height, fps, bitrate_bps,
                keyframe_interval, quality, accel: Auto | HardwareOnly | SoftwareOnly }
EncoderBackend {
  macOS   : VideoToolbox VTCompressionSession / AVAssetWriter (NV12 CVPixelBuffer input, H.264 + HEVC, HW on Apple silicon)
  Windows : Media Foundation Sink Writer (MFCreateSinkWriterFromURL + MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS;
            vendor HW MFTs NVENC/QSV/AMF when present; Media Foundation SW H.264 MFT fallback)
  Linux   : VA-API (h264_vaapi / hevc_vaapi via ffmpeg sidecar or GStreamer vaapi*enc; V4L2 M2M h264_v4l2m2m on SoCs)
  Fallback: openh264 + mp4 muxer (always available, guaranteed correctness)
  Zero-encode: MJPEG passthrough AVI/MOV writer (lossless original bitstream, ~0% CPU; macOS needs an encoder or MJPEG passthrough from capture)
}
```

- **Selection policy:** `accel = Auto` (default) probes the hardware encoder when recording
  starts; if creation or the first keyframe fails, fall back to software for that session, show
  one toast, and surface the active backend in status/diagnostics — e.g.
  `Rec: HEVC · VideoToolbox HW` or `Rec: H.264 · openh264 SW`. User setting: Auto / Prefer
  hardware / Software only.
- **Encoder input:** prefer NV12 zero-copy (macOS CVPixelBuffer → VTCompressionSession; Windows
  MF NV12; Linux VA-API surfaces). GPU shader adjustments can be applied before encoding; the
  default records the processed image as shown (option to record clean + sidecar recipe later).
- **Bitrate presets:** high quality (e.g. 20–30 Mbps @1080p, 60–100 Mbps @4K), balanced, small;
  keyframe interval 1–4 s; HEVC where available.
- **Replay ring buffer memory:** never keep raw NV12/RGBA for 30 s (5+ GB at 1080p). Store
  compressed frames: MJPEG passthrough when available; otherwise a short-GOP hardware-encoder
  ring or low-rate turbojpeg snapshots (~5 ms/frame at 1080p) inside the ring.
- **Linux specifics:** hardware encode/decode availability depends on VA-API drivers or V4L2
  M2M devices; detect at runtime (`/dev/dri/renderD*`, `v4l2-ctl --list-devices`) and use FFmpeg
  sidecar/GStreamer when present; otherwise openh264 software fallback.
- **Performance targets:** 1080p30 recording via hardware encoder < ~10 % CPU on Apple silicon /
  modern x86; 4K30 where the hardware supports it; MJPEG passthrough ~0 %.
- **Verification:** per-platform tests encode a 2 s synthetic clip, validate with ffprobe, and
  report which backend (HW/SW) was selected; benchmark CPU load; force-software and simulated
  hardware-failure fallback tests; status-bar/Diagnostics shows the active paths.

### 5.3 Snapshot, export, project model

- Snap: freeze current raw frame (or request still at chosen snap resolution) → apply full-res
  pipeline → render annotations if "include overlays" → encode PNG (default), JPEG (quality),
  TIFF (8/16-bit; optional) → save with configurable naming (timestamp, counter, project folder)
  and attach sidecar metadata (camera, format, calibration, adjustments, annotations,
  measurements).
- Native document model (`ImageDoc`): base image (or live camera reference), calibration,
  orientation, layers/objects; persisted as `.omproj` JSON (bundled folder or single archive);
  optional embedded metadata in PNG text chunks/TIFF tags for portability. Non-destructive:
  adjustments live in the doc.
- Undo/redo: command stack over document mutations (annotations, measurements, layer ops,
  processing apply as new doc; also state snapshots for image ops).

### 5.4 Calibration corrections

- Dark-frame: average of N dark captures (no illumination); subtract (with black clamp) before
  adjustments.
- Flat-field: average of N uniform background captures; divide by normalized field; store as
  `.ffc`-like file (our JSON/TIFF float or 8-bit); warning when exposure/gain/optics changed.
- Dark/flat apply in shader (texture) and CPU export path; toggle enable.

### 5.5 Advanced processing (later phases)

Pure-Rust first: convolution/morphology, filters, color quantization, CLAHE, histogram
equalization, curve, pseudo color, line profile, surface plot, binary/range, watershed/OTSU/
colour-cube segmentation & count, decolor, detail enhance, deinterlace, smoothing, sharpen/denoise,
HDR/exposure fusion, EDF focus stacking (align + focus measure + blend), image stacking, live
stitch / board panorama stitch (feature match + RANSAC homography + blend), image registration.
If OpenCV is used anywhere, keep it behind an optional feature and never required for core
functionality. `imagepro.dll` export list is the reference feature checklist.

---

## 6. Measurement and annotation engine

- **Coordinate system:** all geometry stored in image pixel coordinates (f64), with calibration
  `{µm_per_px_x, µm_per_px_y, rotation, source}` (uniform scale typical; allow per-axis). Display
  transforms (fit/zoom/pan/rotation/flip) applied at render only. Unit conversion helper
  (internal µm; display mm/µm/mil/inch; angle deg/rad).
- **Annotation objects:** callout badge (number, text, anchor, leader offset, ink, layer),
  text, highlight rect/ellipse, arrow, pin, freehand polyline/polygon trace, image stamp, blur/
  redaction region. Per-object style + layer; z-order; undo/redo; hit-testing/handles; inline
  editing; sticky layers; JSON serialization; flatten renderer (2D vector → RGBA overlay) for
  export/report.
- **Measurement objects:** point, line, multipoint path, parallel width (two parallels), vertical
  distance (3/4 points), rectangle, ellipse, circle (centre+radius, 2-pt, 3-pt), annulus, two
  circles, arc, angle (3/4-pt), polygon area, curve, plus derived extras (roundness/hollowness,
  flatness ratio, eccentricity, profile degree). Each has evaluated metrics, unit-aware display,
  tolerance rule (nominal/min/max/±), pass/fail state, notes.
- **Calibration wizard:** click two points on a known length (ruler/stage micrometer, pin pitch
  presets 2.54/1.27/0.635/0.5 mm); optional multi-line calibration; per-camera/resolution/zoom
  profiles; "uncalibrated" state shows px only; recalibration prompt when resolution/zoom changes.
- **Quick Caliper:** two-click distance/width/diameter on live or image; pins per camera;
  midpoint chip with value/unit/verdict; settle/drag handles; edge-snap (search gradient maximum
  along normal within a few px).
- **Pin/footprint templates:** generator for DIP/SOIC/QFP/QFN/BGA/headers: rows/cols, pitch,
  package size, pin-1 corner; renders pin numbers and optionally pin-1 marker; editable/scaled
  on canvas; stored as template objects in a layer; exports pin legend CSV.
- **Net tracing:** freehand/polyline trace layer with colour per net, net name label, via counter
  (marker tool), net list panel.
- **Measurement sheet:** table of measurements + verdicts; columns #/type/value/unit/tolerance/
  verdict/layer/label; inline edit; copy; CSV/JSON (and HTML/Excel-compatible) export; report
  attachments.
- **Lua scripting (later parity):** embedded Lua exposing the MII-like `main(tt, gg)` contract
  (measurement array + `unitratio`, `unitabbr`, `resolution`) for custom computed values/checks.

---

## 7. Recording, replay and media

- **Replay ring buffer (P2):** keep last N seconds of compressed frames in memory (configurable,
  ~5–30 s) with timestamps; freeze/replay scrubber; save clip or frame from buffer.
- **Recording formats (hardware-first — see §5.2):**
  - **Hardware H.264 / HEVC MP4** as the default where available: macOS VideoToolbox /
    AVAssetWriter, Windows Media Foundation Sink Writer with `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS`,
    Linux VA-API / V4L2-M2M (ffmpeg sidecar or GStreamer). Auto-fallback to software with a
    visible backend indicator (e.g. `Rec: HEVC · VideoToolbox HW`).
  - **Software fallback:** `openh264` + `mp4` muxer (H.264; video-only, AAC optional later).
  - **MJPEG passthrough** to AVI (and MOV) where capture gives MJPEG (Linux V4L2 / Windows MF
    MJPEG; also a zero-encode option on cameras that deliver MJPEG) — no re-encode, ~0 % CPU,
    full sensor quality.
  - **Audio:** none by default (microscope use); optional microphone for spoken notes (later).
- **Time-lapse / auto capture:** interval, count/end-time, optional marker frames; batch record;
  pause/resume; safe finalize on crash.
- **Video playback (later):** open recorded files (MP4/MKV/AVI/MOV) via ffmpeg or native, frame
  stepping, same annotation/measurement tools.
- **Broadcast (P3):** optional local RTSP/HTTP MJPEG server; receive broadcast; low priority.
- **Watermark/overlay (P2):** text/image overlay stored per profile, move/rotate; burned into
  recording/snaps if enabled.

---

## 8. File formats and exports

- **Images open/save:** PNG, JPEG, TIFF (8/16-bit), BMP, WebP; later JPEG 2000, GIF, FITS (import/
  export), DICOM read-only optional, RAW/DNG from supported cameras (N/A on this UVC unit).
  Measurement/annotation data stored in project/sidecar JSON; optional embedded PNG text/TIFF
  tags. (Vendor "TFT/EXML/DYE" proprietary files are not supported; document that.)
- **Video:** MP4 (H.264, later HEVC), AVI (MJPEG passthrough), MKV (later).
- **Exports:** CSV/JSON measurement sheets and marking logs; flattened PNG/JPEG/TIFF; HTML/
  Markdown report; PDF via print-to-PDF or `genpdf`/`printpdf`; Excel-compatible CSV/XLSX later.
- **Project:** `.omproj` folder or zip: images/, annotations.json, measurements.json, project.json,
  calibration/, previews. Autosave + crash recovery.

---

## 9. Automation, AI and integrations (later)

- **MCP server + local API:** localhost, token-auth, tools mirroring Electroscope (`get_status`,
  `list_cameras`, `select_camera`, `set_camera_controls`, `capture_snapshot` with region/crop,
  `capture_sequence`, `save_photo`, annotations, view) plus measurements/calibration and
  electronics helpers (`read_ic_marking` crop/enhance). Useful for AI agents to inspect PCB,
  read part numbers, and propose annotations.
- **CLI:** `openmicro-cli probe|snap|record|set-control|measure` for scripts/CI.
- **AI assist (optional, opt-in):** OCR of markings/silkscreen (e.g., `ocrs`/`tesseract`
  bindings, or send crop to user-configured provider), component recognition, solder-joint
  hints, pinout lookup. Core app stays offline-capable; no hidden network calls.
- **Scripting:** Lua 5.1-compatible measurement scripts (MII parity) or Rhai; recordable macros
  for capture→process→export flows.

---

## 10. UI implementation notes (from `docs/ui-design.md`)

- Implement the "Darkroom Instrument" theme as egui `Style`/custom widgets: dark-first palette,
  lime accent, overlay semantic colours, Instrument Sans/Mono fonts (bundled OFL), 4 px spacing
  scale, radii, subtle shadows; light theme variant.
- Layout: custom top bar (title/mode bar + instrument strip), left icon rail + context panel,
  central canvas with tab strip, right inspector, bottom dock (tabbed), status bar. Support
  collapsible panels, responsive breakpoints (1024×640 min), HiDPI scaling, per-monitor scale.
- Canvas widget: custom wgpu callback renders video texture; egui painter draws overlays, handles
  tools, hover, selection, editing; zoom/pan/rotate; rulers; 1:1 pixel-exact mode; minimap.
- Controls: reusable rows (label, slider, numeric edit, Auto/Manual segmented, SW/HW badge,
  reset, modified dot); capability-driven visibility; tooltip reasons; keyboard bindings;
  command palette (fuzzy search of all commands/settings with disabled reasons).
- Presets: Solder / Inspect PCB / Read IC marking / Photograph board / Reverse-engineer as
  configuration records (not locked modes); user-defined presets saved/exported.
- Feedback: toasts, progress/queue for long ops, inline reconnect card, safe-state messaging;
  motion 90/140/200/280 ms, reduced-motion setting.
- Accessibility: keyboard reachability, focus rings, AccessKit labels, contrast checks,
  non-colour-only verdicts.

---

## 11. Delivery phases, milestones and estimates

Estimates assume one experienced developer with AI agents, working in parallel where possible;
treat as relative sizing (M0–M2 are the critical path).

### M0 — Spikes (3–5 days) — "prove the risky parts"

- Workspace + CI (macOS/Linux/Windows build matrix).
- macOS spike: AVFoundation capture (1080p/4K) + wgpu display in egui; libusb control probe
  (`om-uvc`) setting brightness while streaming; confirm 30 fps at 1080p and 4K performance
  budget.
- Windows/Linux capture spikes (SourceReader MJPEG; V4L2 MJPEG) + control read/write, or
  document blockers early.
- Synthetic camera + test frame fixtures.
- Exit: live 1080p30 >25 fps in egui with working hardware brightness/contrast, plus credible
  Linux/Windows prototypes.

### M1 — Core viewer (2–3 weeks) — "usable camera app"

- Camera enumerate/pick/hotplug/reconnect; format/fps/res selection; capability probe; hardware
  controls with Auto/Manual, numeric entry, reset; software adjustments pipeline (brightness,
  contrast, saturation, hue, sharper, gamma, WB, exposure compensation, invert, grayscale, tone);
  presets; histogram; focus meter; freeze; zoom/pan/fit/1:1; orientation flip/rotate; snap
  (PNG/JPEG/TIFF) with naming & sidecar; record with hardware H.264/HEVC MP4 where available
  (VideoToolbox / Media Foundation HW / VA-API; openh264 fallback; MJPEG passthrough); replay ring
  buffer (if time) or defer; settings persistence; diagnostics/log export; Darkroom Instrument
  theme; shortcuts; toasts/reconnect UI.
- Exit criteria: daily-driver live view on all 3 OSes with our camera and a standard webcam;
  1080p30 smooth; 4K preview acceptable; brightness/contrast/etc. work; snaps/records saved
  reliably.

### M2 — Electronics marking & measurement (2–3 weeks) — "PCB bench ready"

- Annotation tools + layers + undo/redo + live/snapshot parity + inline callout chain (N) +
  marking log/export.
- Quick Caliper (distance/width/diameter) + caliper chip + pinned calipers + units + tolerance/
  verdict; calibration wizard (known-length/pin pitch) + calibration chip/profiles.
- Measurement tool core set (point, line/multipoint, parallel, angle, circle/ellipse, rectangle,
  polygon, arc, scale bar); measurement sheet; edge-snap; CSV/JSON export; flattened export.
- Task presets (Solder, Inspect PCB, Read IC marking, Photograph board, Reverse-engineer) with
  HUD changes; focus peaking; software auto-exposure (ROI target + lock); anti-flicker hardware
  control; zoom presets; replay/freeze for solder.
- Compare view (wipe/onion) for live vs snapshot/reference.
- Exit criteria: measure a 2.54 mm header and a 0.5 mm-pitch QFP accurately after calibration;
  annotate and export a snapshot; solder mode usable hands-free with locked exposure; all
  features work on live + snaps; project save/load.

### M3 — PCB reverse-engineering toolkit (3–4 weeks)

- Pin/footprint templates (DIP/SOIC/QFP/QFN/BGA/header) + pin legend export.
- Net tracing mode/layers/net list; via counter.
- Board scan/stitching (multi-shot panorama + live mini-map/guide), EDF focus stacking, HDR/
  exposure fusion, dark-frame/flat-field correction, glare/sharpen presets.
- Reference overlay registration (4-corner/fiducial), board compare; **two-sided board scan**
  (front/back registration by board shape, by via/hole matching, or manual point pairs; overlay/
  X-ray views; overlay export); project workspace/report (Markdown/HTML first, PDF via print);
  quick-capture-to-report; library/browse basic gallery.
- IC marking crop/enhance mode; optionally local OCR.
- Exit criteria: capture a full board as a stitched/EDF image, overlay reference photo with
  alignment, produce a report with measurements + annotated images from a project folder.

### M4 — MII/ToupView analysis parity (6–10 weeks, iterative)

- Full image/process operation list from the evaluation doc: all adjustments/filters, curve,
  auto levels/contrast, CLAHE, decolor, color toning, pseudo color, binary/range, segmentation &
  count (manual, watershed, OTSU dark/bright, RGB/HSV histograms, colour cube, split objects,
  count result), morphology, kernel convolution, denoise suite, sharpen suite, HDR, EDF variants,
  deinterlace, color composite, image stacking, line profile, surface plot, mosaic/stitch,
  resize/rotate/crop, color quantize, gradient, decolor etc.
- Layers full parity (new/remove/rename/show/merge/export), measurement extras (hollowness,
  flatness ratio, eccentricity, etc.), Lua-style scripting runner, batch save/batch record,
  grids/watermark/overlay, browse/thumbnail/library sorting/import, TWAIN (optional), reports
  (Word/Excel via docx/xlsx crates, HTML/CSV), video open/playback (ffmpeg optional).
- Exit: feature checklist from `software-evaluation.md` §2–3 marked done or explicitly excluded.

### M5 — Polish, distribution & ecosystem (ongoing)

- Hardened Windows/Linux camera backends, edge cases, performance optimization (SIMD, zero-copy,
  GPU shaders), localization (i18n framework + languages from vendor list), accessibility audit.
- Installers/signing/notarization (macOS DMG/notarized, Windows MSI/exe signed, Linux AppImage/
  deb/rpm), auto-update (optional), crash reporting (opt-in).
- MCP server/CLI, optional AI features, scripting/macros, network camera/broadcast, ToupTek native
  backend (future), plugin API if needed.

**Relative effort summary:** M0–M2 ≈ 5–7 weeks to a strong electronics bench MVP; M3 ≈ +3–4
weeks; M4 is the long tail (2–3 months) for full MII analysis parity; M5 continuous.

### 11.1 Vendor feature → plan mapping (traceability)

| Vendor feature (source) | Plan phase | Implementation notes |
|---|---|---|
| Live preview, camera list, resolution/fps, color/gray, flip/rotate | M1 | All backends; capability-driven; 7 modes on this camera |
| Hardware controls: brightness, contrast, saturation, sharpness, gamma, power line, focus | M1 | macOS libusb ep0 UVC requests; Linux V4L2; Windows KsProperty; probe + read-back |
| Exposure/gain/white balance/temperature/tint, auto exposure policy | M1 | Hardware where supported; **software fallback + SW-AE loop** on this unit |
| Snap / Quick save / Save As formats; RGB24/48/RAW, bit depth | M1 (8-bit PNG/JPEG/TIFF); M4 (extra formats) | RAW/>8-bit/DNG only when a backend supplies it (not this UVC unit) |
| Record MP4 H.264/H.265, bitrate/quality/keyframe/time-limit; batch record | M1 (hardware H.264/HEVC where available + openh264 fallback + MJPEG passthrough); M4 (full options/H.265 everywhere) | `VideoEncoder` abstraction with VideoToolbox / Media Foundation / VA-API backends; AVI MJPEG writer; auto-fallback + UI indicator |
| Time-lapse / auto capture | M1–M2 | Interval 1–3600 s, count, naming |
| Broadcast send/receive; Open Video; network cameras | M5 (optional) | Not core; `toupnam` equivalents later |
| Dark field / flat field correction; black balance; gray calibration | M3 | CPU/GPU correction + wizard; `.ffc`-style export |
| Histogram (live + image), linear/log, bounds, Auto/Defaults | M1 | GPU/CPU sampled; dock panel |
| Digital binning (additive/average 1–4), software ROI crop | M2–M3 | Software implementation |
| Sampling/bin/skip, hardware ROI, trigger, cooling, conversion gain, IO, live stack, autofocus (Touptek) | Out of scope | Hardware-dependent; hidden by capability model; ToupTek backend later |
| Image adjust: brightness/contrast/hue/sat/gamma/color/curves/auto-level/contrast/CLAHE/LCC/AMSR/HMS/decolor | M1 (basic) → M4 (full) | LUT/shader pipeline; CPU full-res |
| Filters: convolution/kernel, morphology, edge, median/rank, etc. | M4 | Pure Rust imageproc/custom |
| Denoise suite (Wiener, bilateral, NLM, BM3D), sharpen (USM, Laplacian), detail enhance, edge-preserving smooth | M4 | Pure Rust; CPU first, optional GPU |
| Segmentation & Count (manual, watershed, OTSU dark/bright, RGB/HSV histogram, Color Cube, split objects, results) | M4 | 24-bit RGB; results into measurements/layers |
| EDF focus stacking (still/video), HDR, image stacking, live/image stitch, color composite, deinterlace | M3 (EDF, HDR, stitch for electronics) → M4 (full variants) | Feature-match/RANSAC homography, focus measures, exposure fusion; pure Rust |
| Pseudo color, binary, range, line profile, surface plot, mosaic | M4 | Analysis tools |
| Measurement tools (MII full set incl. circle-with-hole, parallels 3/4/8 pts, vertical, annulus, curve, etc.) | M2 (core set) → M4 (long tail) | Unified geometry model; quick caliper subset in P1 |
| Calibration (stage micrometer, magnifications, units, decimals, label styles) | M2 | `.omproj` calibration profiles; units mm/µm/mil/inch etc. |
| Measurement sheet/export (HTML/XLSX/CSV, calculations, statistics) | M2 (CSV/JSON + on-screen) → M4 (all) | Tabular model shared with CSV export |
| Layers (new/remove/current/show-hide/rename/merge/export F2–F4) | M2 | Non-destructive object layers; flatten/export |
| Annotation/drawing (Draw.exe: rect, line, arc, circles, polygon, multiline, parallel line, distance, cross, grid, text, area, angle, radius) + Electroscope marks | M2 | Superset in `om-annotate`; callouts/badges/traces |
| Browse/thumbnail/library, sorting, batch save, batch record | M3 (project folder/gallery) → M4 (full) | Simple gallery first |
| Watermark/overlay/markers/grids | M3–M4 | Per-profile; burn-in on request |
| Reports: Word/Excel templates/HTML/CSV/clipboard/print | M3 (Markdown/HTML/PDF via print) → M4 (docx/xlsx) | `docx-rs`/`rust_xlsxwriter` optional |
| Lua custom measurement scripting | M4 | Lua 5.1-compatible `main(tt, gg)` contract if feasible |
| Database (ODBC), TWAIN, ST4, Dyeing, magnification `.magn` | Not in v1 (optional later) | Document as excluded; dye list minimal later |
| Preferences/options (grids, reports, file, capture, metadata, misc, shortcuts) | M1 (core settings) → M4 (full pages) | Modern settings UI per design |
| Diagnostics/logging | M1 | Important for support; export diagnostics bundle |

### 11.2 Parity acceptance checklist (per phase)

- **M1:** "I can open the app, see my camera at 1080p30, change brightness/contrast/sharpness/gamma,
  lock auto-exposure, take a PNG snap into a chosen folder, record a clip, and it reconnects when I
  replug the cable."
- **M2:** "I can calibrate µm/px from a pin header, draw callouts on the live image, measure a
  pad/trace/gap with Quick Caliper, get a PASS/FAIL chip, save the project, and export a
  CSV + flattened annotated image."
- **M3:** "I can capture a board panorama, focus-stack a tilted board, overlay a reference photo
  with alignment, and export a rework report with measurements."
- **M4:** Each row of the manual feature checklist (evaluation Appendix A + §2) marked implemented
  or explicitly deferred.

---

## 12. Verification and testing strategy

- **Unit tests:** UVC descriptor parser against captured descriptor (`uvc_config.bin`), control
  request encoding (golden bytes), capability probe logic with fake transports, measurement
  geometry/unit conversions/calibration math, tolerance evaluation, annotation transforms and
  serialization, image adjustment golden images (per-operation tolerance), histogram/focus score
  determinism.
- **Integration tests (headless):** synthetic camera fixture → pipeline → snapshot/record files;
  session state machine (connect/disconnect/reconnect/format change); project save/load round
  trip; CSV/report export snapshots.
- **Platform smoke tests (manual/CI optional hardware):** enumerate/open/stream at each mode;
  hardware control read/write/read-back (with camera-specific capability expectations); 30fps
  frame timing; hotplug; permission prompts; app packaging tests on clean VMs.
- **Performance harness:** log capture→decode→render latency, decode fps per resolution/mode,
  dropped frame count; targets: 1080p30 dropped <1%, end-to-end <50 ms; 4K30 best-effort.
- **Mac-specific probe tests:** link the proven libusb control transfer method (no interface
  claim) and verify concurrent AVFoundation streaming (already demonstrated in analysis).
- **Regression fixtures:** keep the vendor probe results (`tools/camera-probes/`) as reference for
  this camera's quirks (e.g., SET_CUR timeout status, stub controls).
- **Static quality:** `cargo clippy -D warnings`, `cargo fmt`, `cargo deny`/`cargo audit`,
  unsafe-code policy (isolate OS FFI in backend crates).

---

## 13. Risks and mitigations

| Risk | Impact | Likelihood | Mitigation |
|---|---|---|---|
| macOS UVC control path differs across camera firmware (timeouts, stalls, write quirks) | Hardware controls fail on macOS | Medium | IOKit `ControlRequest` primary (Chromium/CameraController/CamDial approach) with proven libusb-ep0 fallback; capability probe + read-back verification + per-camera cache; SET timeout-as-applied heuristic validated by read-back; fallback to software controls; keep AVFoundation exposure/focus-mode API as secondary |
| 4K30 MJPEG decode CPU cost too high | 4K live stutters | Medium | Use zune-jpeg/turbojpeg multi-thread SIMD, drop-stale frames, default 1080p30; offer "4K inspect" mode where kept frames decode on demand; GPU YUV path where NV12 |
| Windows Media Foundation MJPEG/control concurrency quirks | Capture or controls fail on some cameras | Medium | M0 spike; fallback to DirectShow capture/controls; per-camera quirks layer; IKsControl/KSPROPERTY reference from vendor behavior |
| Linux V4L2 device/controls differences (pipewire, Flatpak) | Camera not accessible | Low–Med | Document udev/video-group setup; native binary/AppImage; support V4L2 only; no portal dependency in v1 |
| Scope explosion (full MII suite) | Never ships | High | Phase gates; MVP = M1+M2; M4 estimated and optional; mark exclusions explicitly |
| UVC XU vendor controls unknown | Missing vendor features | Low for this camera | Not required; leave extensibility; document; no claims |
| Measurement accuracy / user trust | Wrong engineering decisions | Medium–High | Calibration chip always visible, explicit uncalibrated state, edge-snap preview, test with known references (pin headers/caliper), tolerance math unit tests |
| Recording encoder licensing/packaging | Legal/distribution friction | Low–Med | Prefer OS-native hardware encoders (VideoToolbox, Media Foundation, VA-API) — no bundled codec libs; openh264 (BSD) + mp4 software fallback; MJPEG passthrough; no GPL libx264 |
| UI complexity in egui | Feels unpolished | Medium | Custom theme/widgets up front; component gallery/tests; designer tokens; optional future Tauri frontend kept possible via core separation |
| Project persistence/crash loss | Data loss | Low–Med | Autosave, atomic writes, recover journal, sidecar copies |
| Regressions across 3 platforms | Broken releases | Medium | CI build matrix + synthetic camera tests; hardware smoke checklist per release; feature flags |

---

## 14. Open decisions (need user confirmation)

1. **UI stack:** proceed with Rust + egui/eframe (recommended and backed by research §16)? The
   alternative is Tauri 2 + web frontend (nicer CSS styling, native menus, but 4K frame-delivery
   performance and Linux WebKitGTK risk). The plan assumes egui + `muda`/`rfd`.
2. **App name/branding:** working title "OpenMicro" is used in docs; confirm or rename.
3. **Recording default:** MJPEG stream-copy (zero CPU, large files) vs H.264 MP4 via openh264
   (smaller, CPU cost). Plan: implement both; decide default after M1 benchmarks.
4. **Exact parity boundary for M4:** confirm that MII's database/ODBC, TWAIN, Word/Excel COM,
   broadcast, ST4, cooling and ToupTek-native backends are out of v1 scope.
5. **Any specific additional camera models** (ToupTek?) to support natively beyond generic UVC.
   If yes: official cross-platform ToupTek SDK exists (proprietary, free download; confirm
   redistribution rights) plus a Rust binding — can be added as an optional backend later.
6. **AI/MCP:** offline-only or allow optional online providers; default plan: offline core +
   optional user-configured provider.

---

## 15. Immediate next steps

1. Confirm UI stack decision (egui vs Tauri) and scope boundary.
2. Run M0 spike: Rust workspace, macOS AVFoundation capture + libusb controls + egui/wgpu
   display on the connected `0ac8:3420` unit; measure 1080p/4K fps; validate Windows/Linux
   capture/control approach on VMs/native hardware.
3. Build design-system + shell skeleton (theme, panels, canvas, component gallery) from
   `docs/ui-design.md`.
4. Implement M1 (camera viewer + controls + snap/record) with synthetic camera tests, then M2.

---

## 16. Ecosystem research notes (December 2026)

### 16.1 macOS UVC control — correction to the prototype approach

- **Primary recommendation: IOKit user-space `ControlRequest` on endpoint 0 to the VideoControl
  interface** — no interface seize or kernel-driver detach needed; used by Chromium
  (`media/capture/video/mac/uvc_control_mac.mm`), CameraController's `UVCControl.swift`
  (`USBInterfaceOpenSeize` on older macOS, direct `ControlRequest` on macOS 12+), CamDial (MIT,
  2026) and tapsterbot/uvcctl (Go). This is the most robust unprivileged route while
  AVFoundation streams.
- **Fallback proven in our own probes:** `libusb_open` + `libusb_control_transfer` on endpoint 0
  without claiming interfaces works unprivileged while AVFoundation streams (verified on this
  Mac with Brightness read/write and visible frame change; same approach as `uvc-avf`, 2026).
  General reports say plain libusb/libuvc opening often fails for UVC devices because libusb
  seizes the device / kernel driver detach needs root or `com.apple.vm.device-access` (libusb
  issues #972, #1014, #1150); libusb's `LIBUSB_ERROR_ACCESS` is common. Treat libusb as a
  secondary path and keep the IOKit implementation as the production path.
- **AVFoundation / CoreMediaIO** do not expose raw UVC controls; Apple's camera-extension route
  (overriding the default UVC extension) takes over streaming entirely (the app becomes the
  camera driver) — not needed on macOS for our app.
- **libuvc** (v0.0.10, Dec 2026, BSD-3, active) supports typed CT/PU controls + generic
  `uvc_get_ctrl`/`uvc_set_ctrl` incl. XU, but on macOS it uses libusb and hits the exclusion
  problem. Not a good fit for macOS; V4L2 is better on Linux and Windows has native options.
- Test matrix: macOS 12–26; validate `ControlRequest` + AVFoundation concurrency on 26 (this
  Mac) and fall back to libusb ep0 if `ControlRequest` returns errors.

### 16.2 Device identity (external reports)

- `0ac8:3420` is Vimicro/Z-Star "Venus USB 2.0 Camera"; Linux has a bandwidth quirk for it. A
  Linux Mint thread reports the same IDs/strings and V4L2 product **"Webcam gadget: H1612
  Camera"** — H1612 being an Oseecam/Koppace 4K 8.3MP HDMI/Type-C measurement camera (explains
  the 4K MJPEG modes). The firmware presents as a Linux USB gadget with Vimicro IDs.
- The extension-unit GUID is the **SunplusIT UVC XU GUID** (`82066163-7050-ab49-b8cc-b3855e8d221d`;
  Windows form `63610682-5070-49ab-b8cc-b3855e8d221d`), also seen on SunplusIT webcams. Selector
  semantics are undocumented and two XUs sharing the GUID is nonstandard — treat as vendor hooks,
  probe defensively, expect no standard controls (all XU selectors stalled on this unit).
  Open question: whether the real vendor control channel is RNDIS or a different interface.

### 16.3 Capture/control libraries evaluated

| Project | Platforms | UVC controls | Verdict |
|---|---|---|---|
| libuvc (BSD-3, active) | Win/Linux/macOS | Full CT/PU + generic XU | Not on macOS (libusb exclusion); Linux/Windows workable but V4L2/native preferable |
| libuvc-rs/uvc (MIT) | same | only CT auto-exposure/exposure/focus, no PU/XU | stale — skip |
| nokhwa (MIT/Apache) | Win/Linux/macOS | Linux V4L2 + Windows DirectShow; macOS only AVFoundation subset; no XU | not enough control coverage; manual backends chosen |
| v4l / rscam / escapi | single-OS | V4L2 / none | stale / limited |
| gocv / pion/mediadevices | cross | no UVC controls | no |
| go-webcam (Linux) / tapsterbot/uvcctl (Go, cross) | Linux / Win-Linux-macOS | V4L2 / standard controls only (no XU, no streaming) | uvcctl best Go option; not enough |
| cameras / camera-rs (Rust) | cross | no mature control layer | not used |

- **ToupTek SDK:** official cross-platform SDK exists (Windows, Linux x64/x86/ARM/musl, macOS
  x64+arm64 macOS 11+, Android; current header 62.33261.20261122) — **proprietary/closed source**,
  free download, redistribution terms not published (confirm in writing before bundling).
  Rust binding: `ssmichael1/toupcam`; no mature Go binding. Only ToupTek/OEM cameras — **not**
  generic UVC; optional future backend.

### 16.4 GUI stacks (research summary)

| Stack | Frame/overlay fit | Native menus | Packaging | Verdict |
|---|---|---|---|---|
| **egui/eframe** | GPU textures + immediate vector painter; best overlay workflow | No; add `muda` | Manual/cargo-bundle | **Chosen** for camera + measurement |
| iced | wgpu image/shader widgets; more code | In-window | Manual | viable alternative |
| Slint | declarative Skia; no simple public YUV surface | in-window | good | license/royalty considerations |
| Tauri 2 | WebView canvas/WebGL; needs frame bridge (events bad; WebSocket/HTTP + createImageBitmap/WebGL) | **Yes** | Best | choose if web UI/native menus dominate; 4K30 risk open |
| Dioxus | webview + `dioxus-cameras` WebGL2 | less mature | good | smaller ecosystem |
| Fyne / Gio / Wails v3 / Cogent Core (Go) | Wails v3 best Go compromise (web UI) | Wails yes | strong | Go stack only if cgo avoided; not chosen |

### 16.5 Crates / algorithms for electronics features (addendum)

- **MJPEG decode:** `zune-jpeg` 0.5 (pure Rust, SIMD, near libjpeg-turbo, scaled IDCT;
  MIT/Apache/Zlib) as default; `turbojpeg` 1.6 (libjpeg-turbo FFI) for 4K throughput. Bounded
  worker pool, buffer reuse, drop-oldest. (Go stdlib JPEG is too slow at 4K.)
- **Overlay shapes:** `egui::Painter`, `tiny-skia`, `lyon`, `kurbo` — keep vector/UI layer,
  rasterize for export.
- **Homography/registration/stitching:** OpenCV (`calib3d`, Stitcher) via `opencv` crate feature
  if needed; pure-Rust options (`imageproc::Projection`, `homography`, `image-registration`) are
  young. For PCB tiles, custom feature→RANSAC→homography→feather blend is better than generic
  panorama Stitcher. Validate Rust binding coverage in M3 spike.
- **HDR / EDF:** OpenCV `AlignMTB`/`MergeMertens` for HDR; no mature pure-Rust EDF crate — use
  MIT `focus-stack` algorithm/sidecar or implement focus-measure + blend; ArUco/calibration via
  OpenCV or pure-Rust `calib-targets` 0.18.
- **OCR:** `tesseract`/`leptess` (cgo) or pure-Rust `ocrs` 0.14 (early, Latin only); crop +
  upscale + deskew + threshold; IC markings remain error-prone — keep OCR optional.
- **MP4 recording:** `video-rs` 0.13 / `ffmpeg-next` 9.1 (FFmpeg licensing: LGPL/GPL; libx264
  makes it GPL) or self-contained `openh264` 0.9.10 (BSD-2; Cisco patent coverage tied to Cisco
  binaries) + `mp4` muxer (stale but workable). Lowest CPU: stream-copy MJPEG to MOV/AVI.
- **Reference apps:** Electroscope (MIT), CollimationCircles (LGPL-3.0, overlays + UVC controls),
  Webcamoid/guvcview (UVC control panels), Micro-Manager (measurement/device control), OBS/Cheese
  (capture only).
