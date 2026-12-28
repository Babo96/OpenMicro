# Evaluation of the Yizhuan / vendor software package

**Date:** 2026-12-28
**Sources:** `~/Downloads/New Camera Driver software.rar` ("New Camera Driver software", Google Drive
download), the live connected microscope (`0ac8:3420`), and the open-source Electroscope app
(MIT) as a reference point.
**Working artifacts:** `/Users/babo/Git/openmicro/analysis/` (extracted installers, decompiled
strings, exports, probe programs and raw probe results). Vendor binaries are not part of our
project and should not be redistributed.

---

## 1. What was delivered

The RAR contains three Windows programs and one driver package, all 32/64-bit PE binaries:

| File | What it actually is | Stack | Role |
|---|---|---|---|
| `MIIImageViewSetup2021.exe` (NSIS) | **MII ImageView 2021** — an OEM/rebranded **ToupView** from ToupTek Photonics (`About ToupView`, `touptek.com`, DLL version `*.19661.20211006`). 60 files, 169 MB installed. | MFC/C++/DirectShow, OpenCV 4.5.3 + OpenCL, Lua 5.1, FFmpeg (demux/encode parts) | Full microscope camera capture + image analysis suite |
| `VSsetup.exe` (Inno Setup) → `Draw.exe` | **VS-V / drawcli** camera + drawing/measurement program (2019). `para.ini` stores camera/annotation/calibration state. | Qt 5 Widgets, OpenCV 2.4.10, embedded DirectShow `videoInput` layer, VMProtect SDK shipped (not imported), dongle-check strings | Camera preview/capture/record + calibrated drawing/measurement |
| `VimicroCam20080819.exe` | **VimicroCam 3.1.0.4** — Microsoft DirectShow **AmCap** sample branded by Vimicro (2008), PDB path `VM321_Sticap`. | Win32 + DirectShow COM; no VFW, no proprietary Vimicro DLLs | Minimal preview / AVI capture / still capture |
| `toupcam.inf` + `toupcam.sys` / `.cat` (x86/x64) | Driver for **native ToupTek USB cameras**: 997 hardware IDs, 995 × `VID_0547` (ToupTek) + 2 × `VID_232F`; service `TOUPCAM` | Windows kernel driver | Only for ToupTek-native cameras — **not our camera** |

Installers are Windows-only. The package includes no SDK headers, import libraries, API docs,
macOS or Linux builds.

### 1.1 How the three programs relate to each other and to the camera

- **MII ImageView** is the real product: a broad image acquisition and analysis application. It
  chooses a backend at runtime (`loadlibrary` of `toupcam.dll` for native ToupTek USB cameras,
  `toupnam.dll` for ToupTek network/IP cameras and video files, and `dscap.dll` →
  `uvcsam.dll`/DirectShow for generic UVC/DirectShow cameras).
- **VS-V Draw** and **VimicroCam** are simple generic DirectShow/UVC clients bundled for
  cameras that use the Windows UVC driver (as the connected microscope does).
- **The connected microscope is a generic UVC 1.0 device** (`0ac8:3420`, MJPEG only, up to
  3840×2160). Therefore the applicable capture path in the vendor bundle is DirectShow/UVC, not
  ToupTek's proprietary SDK. Most of MII ImageView's ToupTek-specific features (sensor RAW,
  10/12/14-bit modes, hardware ROI/trigger, native USB control set, dark/flat field on camera,
  etc.) do not apply to this unit.

### 1.2 Live device facts (summary — full evidence in `docs/device-findings.md`)

- USB VID:PID `0ac8:3420`, strings "Linux Foundation / Webcam gadget" = default **Linux USB
  gadget UVC** firmware with a Vimicro vendor ID. UVC 1.0, IAD composite device, high-speed.
  Externally reported as Vimicro/Z-Star "Venus USB 2.0 Camera" and as V4L2 "Webcam gadget: H1612
  Camera" (Oseecam/Koppace 4K 8.3MP measurement camera); the XU GUID is the SunplusIT UVC XU GUID
  with unknown selector semantics.
- **MJPEG-only** format, 7 frame sizes: 320×240, 424×240, 640×480, 1280×720, 1920×1080,
  2560×1440, 3840×2160, intervals 30/15/10 fps. 15 alternate settings with isochronous IN.
- AVFoundation sees 7 NV12 formats at 30/15/10 fps; measured ~28–37 fps at every size including
  4K at ~28 fps. No H.264, no YUY2/RAW.
- Advertised UVC units: Camera Terminal 1 (bmControls = 0), Processing Unit 3 (bmControls
  0xFFFF), two Extension Units with GUID `{63610682-5070-49ab-b8cc-b3855e8d221d}` (6 and "0"
  controls). Actual control probe:
  - **Working**: Brightness 0–100 (def 50), Contrast 0–100 (50), Saturation 0–100 (50),
    Sharpness 0–128 (50), Gamma 0–100 (56), Power-line frequency 0–2 (def 1 = 50 Hz / 2 = 60 Hz),
    White-balance component stub (returns 1), Camera Terminal "Focus (relative)" 1000–34835
    (def 13000, res 1000), Focus Auto (0/1), "Exposure time (relative)" stub (def 8). Writes
    return a libusb timeout status but are applied — verified by read-back and by visible frame
    brightness change (YAVG 102 → 157 for brightness 20 → 80).
  - **Stall/unsupported**: gain, hue, backlight compensation, white-balance temperature, auto
    white balance, auto hue, digital multiplier, all other camera-terminal controls (exposure
    absolute, zoom, pan/tilt, roll, iris, ROI), and **every** extension-unit selector.
- macOS AVFoundation exposes no brightness/contrast/exposure-time/WB/gain controls for this
  camera (only exposure mode locked/continuousAuto and focus locked/continuousAuto). The
  working path on macOS is UVC class requests via **libusb on endpoint 0 without claiming the
  interface**, which works unprivileged and concurrently with AVFoundation streaming (proven
  on this machine). This mirrors the 2026 open-source `uvc-avf` project.
- Practical consequence: hardware parity on this camera is limited to 7–9 controls. Image
  quality features that users will expect for electronics work (white balance, software
  exposure/gain, shadow/highlight, noise/sharpen) must be implemented in the **software
  pipeline**.

---

## 2. MII ImageView 2021 (OEM ToupView) — feature inventory

### 2.1 Architecture and workspace

- **Document model:** multiple windows/tabs — live Video window, image windows (with a/b/c/d
  style window states), Browse/Thumbnail window, Measurement Sheet, database views.
- **Menus:** File, Edit, View, Process, Options, Window, Help, Setup, Capture, Image, Layer,
  Measurements, Browse, Database, plus Recent Files, Sidebar, Sort, Icons, Grids, Move/Rotate
  Watermark, Mode, Adjust, Rotate. ~286 menu strings, 804 UI strings, 137 dialogs in `en.xml`.
- **Sidebars:** Camera, Folders, Undo/Redo, Layer, Measurement, Histogram; collapsible; right-
  click context menus; auto-hide.
- **Status bar / rulers:** horizontal + vertical rulers, live frame-rate, captured frame counter,
  current video size, selected microscope magnification, cooling temperature (Touptek cooled
  cameras), current unit, calibration state.
- **Toolbar:** standard + measurement + processing shortcuts; user-customizable toolbar.
- **Backends:** native Touptek USB (`toupcam.dll`, 166 `Toupcam_*` API functions, 997 device IDs),
  network/file (`toupnam.dll`: RTSP/IP cameras, video file read/write, FFmpeg),
  UVC/generic (`uvcsam.dll` 14 functions + DirectShow `dscap.dll` 114 functions + marker,
  broadcast, overlay, recording), image processing (`imagepro.dll` 45 `ipex_*` + 17
  `imagepro_*`), image I/O (`imagelib.dll` 19), localization (`i18n.dll`).

### 2.2 Camera sidebar — 21 groups

| Group | Controls / behaviour | Hardware or software |
|---|---|---|
| Camera List | Lists connected supported cameras; click to open | — |
| Capture & Resolution | Snap (continuous), Record toggle, Live resolution, Snap resolution, Format RGB24 / RAW / RGB48 | Mixed; RAW/RGB48 ToupTek-dependent |
| Exposure & Gain | Auto Exposure checkbox, Exposure Target slider, draggable Exposure ROI overlay, Exposure Time slider + numeric dialog, Gain slider; 50/60 Hz anti-banding linked to auto exposure; Auto Exposure Policy in Preferences | Hardware (ToupTek) |
| White Balance | One-push WB on a draggable ROI; Temperature/Tint sliders; optional RGB-gain mode (requires restart) | Hardware |
| Black Balance | Capture with black ROI, R/G/B sliders | Hardware (higher-end models) |
| Color Adjustment | Hue, Saturation, Brightness, Contrast, Gamma sliders; Defaults; persisted | Hardware |
| Bit Depth | 8 / 10 / 12 / 14-bit selection | Hardware (ToupTek) |
| Power Frequency | 50 Hz / 60 Hz / off for rolling-shutter flicker (active in auto exposure) | Hardware |
| Frame Rate | Slider to limit FPS if USB bandwidth is insufficient | Hardware |
| Color/Gray | Color or Gray preview toggle | Software |
| Flip | Horizontal / Vertical | Software or hardware |
| Rotate | 0° / 90° / 180° / 270° | Software |
| Sampling | Binning / Skip (subsampling) | Hardware |
| ROI | Draggable ROI rectangle with handles; Apply / Defaults; numeric entry dialog | Hardware |
| Digital Binning | Additive (brighter) or Average (lower noise) N×N, done on CPU | Software |
| Histogram | Live RGB histogram, draggable black/white limits, numeric bounds, linear/log scale, Auto, Defaults | Software |
| Dark Field Correction | Capture dark frames; Enable; removes fixed-pattern noise / hot pixels | Software/Backend |
| Flat Field Correction | Capture N background frames; Enable; Export/Import `.ffc`; re-do when optics/exposure change | Software/Backend (uvcsam supports FFC import/export) |
| Sharpen | Sharpness slider | Software |
| Misc | Negative (invert), Tone Mapping (logarithmic / polynomial) | Software |
| Parameters | Save / Load / Overwrite / Manage camera parameter profiles | — |

### 2.3 Capture, recording, broadcast

- **Capture Image (F8):** still snap at live or snap resolution; RGB24 image window, RAW→DNG/TIFF
  or RGB48 TIFF for >8-bit cameras.
- **Start Time-lapse (Auto Capture):** interval, count/time; runs unattended.
- **Start Record (F9):** video recording — MP4 (H.264), MP4 (H.265), WMV, AVI (deprecated).
- **Batch Record:** record several clips sequentially.
- **Auto Capture / Batch Save:** batch processing of captured files.
- **Start Broadcast:** network video server (configurable address/port); remote users open it
  with File → Open Broadcast.
- **Open Broadcast:** receive a stream from another instance.
- **Open Video:** play video files (`.ser .wmv .asf .avi .mp4 .m4v .3gp .3g2 .mov .mkv .flv
  .rm .rmvb .264 .h264 .265 .h265`).
- **Video Overlay / Marker:** overlay image, marker; **Video Watermark:** move/rotate watermark
  overlay text/image; reset position/angle.
- **Gray Calibration** for the video window.
- **Dark/Flat field** captures (see sidebar).

### 2.4 Image / Process menu

- **Mode:** Color Quantize, Gray Scale, Contrast Preserving Decolorization.
- **Adjust:** Brightness/Contrast, Color (HMS? hue/saturation), Curve, Filter Color, Extract
  Color, Invert, Auto Level, Auto Contrast, Histogram Equalization, Gamma, Edge Preserving
  Smooth, Detail Enhance, Local Color Correction, Color Toning, Deinterlace, Auto White Balance
  (video), HDR (image/Browse/Thumbnail), Sharpen (Laplacian, UnSharp Mask), Denoise (Adaptive
  Wiener, Bilateral, Non-Local Means, BM3D), Filter (Image Enhance, Edge Enhance, Morphological,
  Kernel).
- **Geometry:** Rotate 90/180/270/arbitrary, Flip H/V, Crop, Image Size, Resolution, DPI,
  Mosaic, Stitch (live stitch from video, image stitch, Browse/Thumbnail stitch).
- **Analysis/Transform:** Histogram, Binary, Range, Pseudo Color, Surface Plot, Line Profile,
  Color Composite, Segmentation & Count (Manual, Watershed, OTSU Dark/Bright, RGB Histogram,
  HSV Histogram, Color Cube, Split Objects, Count Result), Image Stacking, EDF (Extended Depth
  of Field; video/image/Browse), Deinterlace.
- **Extras:** Measure tools' Extras — Hollowness (circle/polygon), Profile Degree, Flatness
  Ratio; Pipette, Crosshairs, ST4 Test (astronomy guiding), Thumbnail, image select.
- **Layers:** New, Remove, Current, Show/Hide, Rename, Export to Image (F2), Export to Excel
  (F3), Export all to Excel (F4), Merge to Image; layers support non-destructive measurement
  and label overlays.
- **Dyes:** Edit Dye List; Dyeing (used for color-based images/counting).

### 2.5 Measurements, calibration, overlays

- **Tools:** Object Select; Angle (3-point, 4-point); Point; Line (arbitrary, horizontal Ctrl+drag,
  vertical Shift+drag, multipoint connection, 3-point line); Parallel; Two Parallels; Vertical
  (3-point/4-point); Rectangle; Ellipse; Circle (center+radius, 2-point, 3-point); Annulus;
  Two Circles (center+radius / 3-point); Arc; Text; Polygon; Curve (random / multipoint); Scale
  Bar; Arrow; Z-order (Top/Bottom/Move up/Move down); line & angle units.
- **Calibration:** Options → Calibrate (units, magnification table), Set Magnification (Ctrl+M),
  auto correction, units page (length: mm/cm/µm/m/nm/inch/mil etc.; angle: deg/rad), object
  settings, sheet settings. Measurement values per pixel derived from calibration.
- **Measurement Sheet:** tabular list, HTML export, Excel export, CSV export / append / reset,
  auto-highlight, settings.
- **Lua scripting (5.1):** `main(tt, gg)` receives measurement object array and globals
  (`unitratio`, `unitabbr`, `resolution` in px/m); sample scripts `average.lua`, `check.lua`,
  `hollowness.lua`, `dump.lua` — custom computed measurements/pass-fail checks.
- **Report:** Microsoft Word report templates (`imageview.docx`, `.xlsx`), export to HTML/Excel/
  Clipboard/Image, External Application (F7), print/setup/preview (Ctrl+P / Ctrl+Shift+P).
- **TWAIN** select device/acquire.
- **Browse / icons / grids / watermark** included.

### 2.6 Options / Preferences (Options menu)

- Preferences (Shift+P): Quick Save (format, folder, naming), Quick Record, File, Report, Grids,
  Capture, Metadata, Misc (including show/hide camera-sidebar groups, white-balance mode,
  auto-exposure policy, recent-files count, language, etc.).
- Measurements (Shift+M): General, Length Unit, Angle Unit, Sheet, Object defaults.
- Magnifications (Ctrl+M), Calibrate, Edit Dye List, Auto Correction.
- Window: Activate Video Window (F6), Close All, Reset Layout, Windows list.
- Help: Help (F1), Diagnose, About.

### 2.7 General file formats

- Images: JPEG, PNG, TIFF, JPEG 2000 (standard/codestream), WebP, DICOM (`.dcm`), FITS, BMP/DIB/
  RLE, GIF, raw formats (RAW/DNG/TFT with embedded measurement objects). `imagelib.dll` bundles
  Exiv2/XMP, Imebra DICOM, CFITSIO, libpng/libtiff/libwebp/OpenJPEG/JBIG-KIT.
- Videos: see Open Video list; recording MP4 (H.264/H.265), WMV, AVI.
- Param/calibration/FFC/measurement sidecar data in proprietary formats; parameter files,
  `.ffc` flat-field import/export.

### 2.8 Selected limitations and caveats (manual + strings evidence)

| Area | Limit / caveat |
|---|---|
| Version drift | x64 `imageview.exe` carries version `4.11.19661.20211006`; manual PDF dated Feb 2021. Features present in the binary but absent from the manual: Database details, Lua custom calculation UI, cooling/heating, conversion gain, trigger modes, IO control, live stack, auto focus, FITS/SER filters. |
| Camera support | Camera List only shows supported cameras; hardware features depend on camera model/firmware; several sidebar groups are optional/hidden when unsupported. |
| Bit depth / format | Hardware-dependent 8/10/12/14-bit. RAW snap saves DNG or TFT, no image window. RGB48 output saves as TIFF only. |
| ROI | Width and height must be > 32 px. |
| Calibration | Cannot calibrate while binning is active. Image Size resampling does not update calibrated resolution (measurements after resize are wrong). |
| Metadata retention | Calibration/measurement layers retained in JPEG/PNG/TIFF/JPEG 2000/WebP/TFT; BMP does not. Some formats only keep a flattened image. |
| Flat field | Must recapture after any change in optics, illumination, exposure or gain. DFC needs darkness; FFC needs sample removed. |
| Color Composite | Grayscale inputs of identical size only. |
| Segmentation & Count | 24-bit images only; other bit depths disable it. |
| Morphology | Distance, Thinning, Watershed require grayscale. |
| Pseudo Color / HMS | Pseudo Color requires grayscale; HMS limited to 24-bit true colour. |
| EDF | Inputs must have identical dimensions; max image count enforced; still methods = Maximum Contrast, Weighted Average, FFDSSD; video EDF adds Stack; live EDF needs manual focus movement and does not produce 3D. |
| Live Stitch | Needs overlapping fields, stable exposure/focus, ideally global shutter; rolling-shutter/slow stage/featureless areas fail; disable Auto Exposure. |
| Image Stacking | Uses first frame as reference; alignment/averaging can leave black borders. |
| GPU / encoding | GPU acceleration optional (restart); hardware video encoding Windows 8+ only, falls back to software if unsupported. |
| Auto exposure policy | Max exposure `[10, 5000]` ms (default 350 ms); max analog gain `[100, 5000]` % (default 500%); policies Exposure Only / Exposure Preferred / Gain Only / Gain Preferred. |
| Reports | Word/Excel reports require Word/Excel 2007+ installed. |
| Database | ODBC-based; needs driver/server/credentials/schema; not documented. |
| Broadcast | Performance depends on LAN/bandwidth; only one video window at a time; opening video/broadcast disabled while camera active; port-in-use error; exact transport/protocol not named (Network/Multicast/Unicast strings exist). |
| Bandwidth | Explicit errors for insufficient USB bandwidth; lower frame rate or change port. |
| x86 | "Not enough memory; use the x64 version" for 32-bit exhaustion. |
| Lua | Only `main(tt, gg)` entry + samples documented; full object schema/return types not specified. |

### 2.9 Backend DLL roles (evidence from exports/imports)

| DLL | Summary |
|---|---|
| `toupcam.dll` | Native ToupTek USB2/USB3 SDK: Enum/EnumV2/Open/Close, pull/push streaming, still snap/trigger, 62 get_/47 put_ controls, ROI, DFC/FFC, EEPROM/UART/Pipe, ST4 guider; ToupTek USB driver. **Not used by our UVC camera.** |
| `toupnam.dll` | Network/IP cameras + video files: enum/open/stream/seek, record/write, thumbnails, duration/pos/codec, WiFi/AP/IP list; bundles FFmpeg network/RTSP/H264/HEVC/MJPEG pieces. |
| `uvcsam.dll` | Generic UVC backend: `Uvcsam_enum/open/close/run/start/bind/image/id/get/put/range/ffcexport/ffcimport/version`. |
| `dscap.dll` | Capture manager: DirectShow/WDM enumeration, start/stop, still capture, AVI writer, MP4/H264/H265/HEVC NVENC strings, broadcast (RTSP/HTTP style), overlay/watermark, ROI/flip/chrome/negative/histogram, trigger, DFC/FFC, markers; imports uvcsam.dll and dynamically uses Toupnam_*. |
| `imagepro.dll` | 45 `ipex_*` image-processing ops (CLAHE, bilateral, BM3D, NLM, HDR, decolor, deinterlace, detail enhance, edge-preserving smooth, Laplacian sharpen, unsharp mask, adaptive Wiener, AMSR, matcher, entropy, segmentation, live stack, stitch) + `imagepro_*` demosaic/resize/EDF/stitch; built with OpenCV 4.5.3 + OpenCL. |
| `imagelib.dll` | Image codecs, metadata, format detection, options dialogs; Exiv2/XMP etc. |
| `i18n.dll` | Localization loader for i18n XML (19 languages in package). |

---

## 3. VS-V Draw (`VSsetup.exe` → `Draw.exe`)

A Qt5/OpenCV camera + drawing/measurement program (translation context `drawcli`, brand `VS-V`),
2019, with Chinese/English/Traditional-Chinese UI and a dongle/licensing check. Capture uses an
embedded DirectShow layer (`videoInput` classes) and OpenCV `VideoWriter` for recording; there
is no ToupTek SDK usage. `VMProtectSDK32.dll` is present but not imported.

- **Camera panel:** Camera List, preview; Resolution and format; Exposure and gain; OnePushExposure,
  One Push (white balance); Image Adjust: Red/Green/Blue Gain, Exp time, gain, contrast,
  Luminance, hue, saturation, Gamma, Sharpness, Temperature, white balance, color mode, flip
  horizontal/vertical; property pages; quit preview; camera settings; output view.
- **Capture:** still capture; video record (AVI via OpenCV VideoWriter, YUY2/MJPG/RGB pixel
  formats); image storage folder; save graphic image.
- **Drawing / annotation tools:** rect, line, arc, 2-circle, 3-circle, circle-centre, concentric
  circles, polygon, multiline, parallel line, point-line distance, line distance, point distance,
  cross, grid, text, linellae (hatch/leader), area, angle, length, radius; Point List.
- **Calibration:** Measure Calibration, Calibration List, Calibration Value, units pix / mm / cm
  / in / µm, actual length; sensor/calibration files (`SensorIDFile.ini`, `SensorID/*`).
- **View:** zoom; `para.ini` persists colours, line width/text size, last camera/format/preview &
  photo size, colour mode/flip flags, zoom, calibration name/count, language.

---

## 4. VimicroCam 3.1.0.4 (`VimicroCam20080819.exe`)

A 2008 DirectShow AmCap-style sample application; imports only system DLLs and uses DirectShow
COM (no VFW, no proprietary camera DLL). UI strings and dialogs:

- Menus: File (Set Capture File…, Exit), Devices, Options, Preview (Audio Format), Capture (Start
  Capture, Stop Capture, Capture Audio, Closed Captioning, Master Stream None/Audio/Video, Set
  Frame Rate, Set Time Limit), StiCap (SoftCapEnable, GetImage, Still Resolutions, Autosave
  Images, HWCapEnable), Help (About).
- Dialogs: Set File Size, Choose Frame Rate, Ready to Capture, Capture Time Limit.
- Video: preview; AVI capture (file-size/time/frame-rate limits); audio capture (ACM); still
  images BMP/JPG/RAW and autosaved `%04d.jpg`/`%04d.bmp`; supports YUY2/MJPG/RGB24/I420/IJPG
  media subtypes; DirectShow filter property pages for camera settings (Video Capture Filter,
  Video Source, Video Display, Capture/Preview Pin, Crossbar, Audio Capture Pin).
- No app-level brightness/contrast/exposure UI: all image controls are delegated to the
  DirectShow driver property pages. USB device enumeration/hotplug via SETUPAPI
  ("Please check your camera plug in again!").

---

## 5. Electroscope 0.1.2 (open-source reference, MIT)

`UnlikeOtherAI/Electroscope` — an Electron live viewer built around Chromium `getUserMedia` /
`ImageCapture`. Relevant to us as an open-source feature benchmark for the "marking" workflow and
MCP integration (we extracted its source maps from the DMG for study; it is a separate product).

- Live camera view with device picker, hotplug handling, stall detection and automatic reopen
  (up to 6 tries), busy-camera retry, explicit permission/error messages.
- Camera controls exposed through `MediaStreamTrack.getCapabilities()/applyConstraints`
  (zoom, pan, tilt, focusDistance, exposureTime, exposureCompensation, brightness, contrast,
  saturation, sharpness, colorTemperature; focus/exposure/whiteBalance modes). On macOS
  Chromium exposes almost none of these (only PTZ for UVC cameras), on Windows via
  IAMVideoProcAmp/IAMCameraControl. Controls that accept but ignore changes are auto-probed and
  marked unresponsive.
- Orientation (rotation + mirror), picture adjustments (filter-based), zoom/pan view, focus
  score (Laplacian-style sharpness metric with peak hold), annotations/marks, snapshots with
  full-resolution crop region, capture sequences, save photo; per-camera settings persistence.
- MCP server with tools: `get_status`, `list_cameras`, `select_camera`, `set_camera_controls`,
  `set_orientation`, `set_view`, `set_image_adjustments`, `annotate`, `clear_annotations`,
  `capture_snapshot`, `capture_sequence`, `save_photo` — AI agents can inspect and drive the
  camera alongside the human viewer.
- **Gaps vs our goal:** no recording, no calibrated measurement, no image processing beyond
  CSS-like adjustments, no project/report workflow; and on macOS it cannot touch the camera's
  UVC image controls. It is a good UX reference for live view + annotations + MCP, not a feature
  superset.

---

## 6. Synthesis: what "feature parity" means and what is realistic

### 6.1 Feature tiers

| Tier | Contents | Vendor source | Priority for electronics-focused app |
|---|---|---|---|
| T1 — Capture & control | Live view, camera/resolution/fps selection, capability-probed image controls (hardware + software fallback), capture/snap, record, freeze, orientation, presets | All three apps + MII sidebar | P0 (must) |
| T2 — Marking & measuring | Annotations/marks, layers, calibrated measurement tools, units, measurement sheet, tolerance/pass-fail, CSV/JSON export, calibration wizards | MII Measurements + Draw + Electroscope marks | P0/P1 (must) |
| T3 — Image pipeline & inspection tools | Adjust/filters/denoise/sharpen/histogram/Curve/tone mapping, dark/flat field, EDF, HDR, stitching, color composite, segmentation/count, line profile, pseudo color | MII Process menu + imagepro.dll | P1/P2 |
| T4 — Workflow & library | Tabs, Browse/gallery, sorting, batch operations, grids, watermark/overlay, reports (Word/Excel/HTML/CSV), TWAIN, database, dyeing, ST4, Lua scripting | MII | P2/P3 |
| T5 — Network & broadcast | Broadcast server/client, network camera backend, video file playback | MII | P3 (optional) |
| T6 — Hardware-specific ToupTek features | RAW/RGB48, bit depth, ROI, trigger, hardware binning, dark/flat on camera, cooling, ST4, native USB control set | MII + toupcam.dll | Out of scope for UVC unit; capability-gate for future native backends |

### 6.2 Feature feasibility on the connected camera

| Feature group | On this camera (`0ac8:3420`) |
|---|---|
| Live MJPEG stream, 7 resolutions to 4K | ✅ Native; ~30 fps at all sizes; 4K ~28 fps |
| Hardware brightness/contrast/saturation/sharpness/gamma/power-line | ✅ via UVC PU controls (verified visible effect) |
| Hardware focus / focus-auto | ✅ partially (relative value; auto flag) |
| Hardware exposure / gain / WB temperature / hue / backlight | ❌ stall/unimplemented; must be **software** |
| UVC extension-unit (XU) controls | ❌ stalls; treat unsupported unless reversed separately |
| RAW / >8-bit / hardware ROI / trigger / binning / cooling | ❌ not supported by device |
| 60 fps | ❌ device offers 30/15/10 only |
| Record H.264/H.265, time-lapse, broadcast | ✅ host-side (software) |
| Software processing, measurement, annotation, reports | ✅ host-side; camera-agnostic |
| Full ToupTek native controls | ❌ only for ToupTek cameras; optional future native backend |

### 6.3 Conclusions from the evaluation

1. **The vendor bundle is a Windows-only, closed-source trio**; the modern reimplementation must
   be cross-platform and can reuse none of the binaries. The real product is MII ImageView
   (ToupView), whose value is the breadth of capture + measurement + image-processing
   functionality; the other two apps are thin DirectShow clients whose functions are subsets
   (VimicroCam basic capture; Draw = measurement/annotation + camera panel).
2. **For the connected UVC camera, feature parity is dominated by host-side functionality.**
   Only a handful of hardware controls are real; everything else (exposure/gain/WB quality,
   focus assist, document modes, electronics overlays) is software and thus portable across
   macOS/Linux/Windows.
3. **The key platform-specific risk is camera access, not features.** macOS needs UVC class
   requests over libusb for controls (solved, proven) while AVFoundation streams; Linux uses
   V4L2 for both; Windows uses Media Foundation/DirectShow + IAMVideoProcAmp/IAMCameraControl.
   Electroscope demonstrates the ceiling of a pure-Chromium approach on macOS (almost no camera
   controls), so our app should own the capture path natively instead.
4. **The vendor UI is a 2000s multi-window, 21-group accordion with modal dialogs.** Parity
   applies to the functions, not the chrome: a modern workspace (Live / Analysis, capability-
   driven panels, command palette, tabs, dock, overlays) covers every legacy function while
   being far more usable (see `docs/ui-design.md`).
5. **Electronics-first additions are the differentiator** (marking/callouts, calibrated quick
   calipers, tolerance/pass-fail, pin-out/footprint templates, net tracing, board compare,
   EDF/HDR/stitch, MCP/AI assist). They go beyond the vendor features and align with the user's
   PCB reverse-engineering and soldering workflows (see `docs/feature-proposals-electronics.md`).
6. **Scope is large**: the full MII feature set is ~50 processing operators, 20+ measurement
   tools, layers, database, reports, Lua scripting, broadcast, and dozens of file formats.
   A phased plan (Core → Electronics toolkit → Analysis suite → Automation/ecosystem) is
   required; raw parity is not an MVP target.

---

## Appendix A — Exact ranges, defaults and behaviours observed in MII ImageView

Collected from the manual text (`help/en.txt`) and UI strings (`i18n/en.xml`); where values
conflict or are ambiguous they are flagged. These are parity targets for the later analysis
suites (M3/M4+).

### A.1 Camera sidebar specifics

- **Capture & Resolution:** live + snap resolution lists; format RGB24 / RAW / RGB48. RAW →
  16-bit DNG/TFT, no image window. RGB48 → TIFF for >8-bit.
- **Exposure & Gain:** Auto Exposure; Exposure Target (120); Exposure Time slider + exact entry
  (example 16.000 ms); Gain (1.00); Defaults; draggable green exposure-target ROI; manual mode
  disables Target. AE policy: Exposure Only / Exposure Preferred (default) / Gain Only / Gain
  Preferred; max exposure `[10, 5000]` ms default 350; max gain `[100, 5000]` % default 500.
- **White Balance:** ROI + White Balance button; Temperature (e.g. 6719), Tint (e.g. 1070),
  Defaults; RGB-gain mode selectable in Preferences (restart required).
- **Black Balance:** R/G/B sliders, Black Balance, Defaults; black ROI; run after temperature /
  shutter / mode changes.
- **Color Adjustment:** Hue, Saturation, Brightness, Contrast, Gamma, Defaults; values persist.
- **Bit Depth:** 8 / 12 (14 where supported) — hardware-dependent; higher depth lowers FPS.
- **Power Frequency:** AC 50 Hz / AC 60 Hz / DC; at 50 Hz exposure is restricted to 10 ms
  multiples, at 60 Hz to 1000/120 ms; AE accounts for this (anti-flicker).
- **Sampling:** Bin (average → SNR) / Skip (decimate → speed); some Bayer modes lose colour.
- **ROI:** draggable handles + W×H numeric; Apply/Defaults; W,H > 32 px.
- **Digital Binning:** Additive / Average; Number 1–4; output W/n × H/n; software-only.
- **Histogram:** RGB/R/G/B, Left/Right 0–255, Linear/Log, Auto, Defaults; plus RGB sum/luma.
- **Dark Field / Flat Field:** Capture + Quantity (defaults 10 / 5) + Enable; FFC Import/Export
  `.ffc`; re-capture rule on optics/illumination/exposure/gain change.
- **Sharpen:** 0–500 % (UI shows "0% (Double)"); model-dependent.
- **Misc:** Negative; Tone Mapping Logarithmic / Polynomial; Defaults.
- **Parameters:** Factory Settings + user presets; Load / Save / Overwrite (user presets only) /
  Management.
- **Optional model-dependent groups** (ToupTek hardware): Auto Focus (Focused/Focusing/Defocus,
  C-mount calibration); Pixel Format; Bitrate (Mbps); Conversion Gain (HCG/LCG/HDR);
  Cooling/Heating (TEC power, fan, target temp); Trigger (Video/Trigger mode: Single/Loop/
  Sequence, source); Live Stack (Planet/DeepSky); IO Control (GPIO, strobe, counter/PWM, debounce,
  TTL/LVDS/RS422).

### A.2 Capture / record / streaming specifics

- **Time-lapse:** interval 2–3600 s (intro) vs 1–3600 s (detail) — conflict; Total Images 1–9999
  (unchecked = indefinite); every frame or time-slot; output BMP/JPG/PNG/TIF; base/subfolder/
  prefix/sequence start; X strings add "show in video window / new window / save to disk".
- **Recording (F9/Record):** MP4 H.264, MP4 H.265, WMV, AVI (deprecated); bitrate 7.63–122 Mbps
  (default 30.5); quality 1–100 (default 100); keyframe interval 1–30 s (default 4); optional
  GPU encoder (Windows 8+); optional title/author/copyright/description; time limit 1–86400 s;
  record time-lapse 1–100 frames or 1–600 s; Quick Record reuses codec; Batch Record = number of
  videos + interval.
- **Broadcast:** port + optional simultaneous recording; same encoder page; receiver uses
  Address + Port (example/default 2080); transport protocol not named; port-in-use error; only
  one video window at a time.
- **Overlay page:** scale, magnification, date/time, clarity factor, position/background/font.
  **Markers:** None / Cross / Rectangle / Circle / Cross+Rectangle / Cross+Circle with offsets,
  rotation, graduated scale. **Watermark:** 24-bit BMP (first pixel transparent colour key) or
  32-bit BMP alpha; default 50 % transparency; move X/Y; rotate; reset.
- **Gray Calibration:** video-only, manual exposure, adjustable ROI, average gray target
  (example 254.9).

### A.3 Image / Process ranges

- Brightness/Contrast: −100…+100; RGB/CMYK ±100; HSI H ±180, S ±275, I ±442; HLS H ±180,
  L/S ±100; HMS −100…+100 (24-bit only).
- Gamma 0–3.0 (default 1); CLAHE strength; LCC 1–100 (default 50); Auto Level/Contrast with
  0.5 % clipping; Decolor (contrast preserving); Color Quantize 24/8/1-bit; DPI 150/300/600/1200.
- USM Radius/Threshold/Amount; Laplacian sharpen; Denoise: Adaptive Wiener, Bilateral, NLM
  (template 7 / search 21 recommended), BM3D (strength 1; template 4×4, search 16×16).
- Filters: low/high pass, Gauss, high Gauss, equalization, flatten, median, rank; Sobel/
  Roberts/Sculpt/Laplace/Variance/H/V edge; morphology erode/dilate/open/close/tophat/well/
  gradient/distance/thinning/watershed; editable kernels up to 9×9.
- EDF: Maximum Contrast, Weighted Average, FFDSSD (FFT domain; alignment none/shift+scale/
  shift+scale+rotate; max angle 1°); video EDF adds Stack. No standalone FFT/deconvolution.
- Stitch: straighten H/V/None; projections Plane/Cylindrical/Spherical/Fisheye/Stereographic/
  Mercator/Transverse Mercator; seams None/Voronoi/GraphCut; exposure None/Gain/Blocks Gain;
  bundle Ray/Reprojection; confidence 1–100; match/panorama/blend strengths 0–100.
- Segmentation & Count: 7 methods (Manual, Watershed, OTSU Dark/Bright, RGB histogram, HSV
  histogram, Color Cube + Split Objects + Count Result); outline/fill, labels XOR/True/False,
  index/area/perimeter, circle/ellipse fit, holes, min/max area/perimeter; 24-bit images only.
- Image Stacking: aligned average of frames, first frame reference; black borders possible.

### A.4 Measurement specifics

- Tools also include **Circle with hole**, Parallel 3/4/8-point and arbitrary, Vertical 3/4-point,
  Rectangle 2/3, Ellipse 2/3/5, Annulus C+R/3-point, Two Circles, Arc, Curve random/multipoint,
  Point, Text, Scale Bar, Arrow, Z-order.
- Derived values: centre, radius/diameter, axes, area, perimeter, length, angle, start/end,
  distance, width/height, slope, intersection, foot, ratio, eccentricity, profile degree,
  hollowness variants, flatness ratio, mean intensity, min/max/avg/SD.
- Units: m, cm, mm, µm, nm, pm, Å, inch, mil; user-defined unit with symbol + metres-per-unit;
  angles rad/deg/π. Decimals 0–6 (default 2); label font 5–15 (default 15, red); unit/name
  toggles; auto-name; hide label while moving.
- Calibration: stage micrometer line calibration at max resolution/100 %; blocked with binning;
  magnifications stored in `.magn`.
- Measurement sheet: fixed Index/Name + custom rows/columns/objects/calculations/statistics;
  HTML/XLSX/CSV export, append, auto-highlight.

### A.5 Layers

Background + unlimited object layers; objects stay non-destructive; New Ctrl+N; Remove (not
Background/Current); Current always visible; Show/Hide; Rename; Merge/Export to Image F2
(flattens); Export layer to Excel F3; export all open layers F4; first layer auto-created by
measuring.

### A.6 Formats

- Open: BMP/DIB/RLE, JPEG, PNG, TIFF, PCX, TGA, PSD, ICO, EMF, WMF, WBMP, JP2, J2K, DCM, DNG,
  WebP, TFT (X/B also FITS, SER).
- Save: same minus PSD/ICO/EMF/WMF/WBMP; with calibration/objects only JPEG, PNG, TIFF, JP2,
  WebP, TFT; >8-bit/RGB48 only TIFF; RAW only DNG/TFT.
- Options: JPEG quality 0–100 (default 75), progressive/optimize/smoothing; PNG interlaced;
  TIFF multi-page/compression/predictor; JP2 lossless or ratio 1–100; WebP lossless/presets/
  quality; DCM lossless JPEG/RLE/none.
- Video open: WMV/ASF/AVI/MP4/M4V/3GP/3G2/3GP2/3GPP/MOV/MKV/FLV/RM/RMVB + raw H.264/H.265.

### A.7 Preferences / Options pages

Preferences: Quick Save, Quick Record, File, Report, Grids, Capture, Metadata, Misc (15 languages,
GPU acceleration restart, sidebar group visibility, WB mode restart, AE policy, recent files 0–8
default 4, print headers/footers + printable measurement table, external app, UI style, privacy).
Plus Options: Measurements (General/Length/Angle/Sheet/Object), Magnifications, Calibrate,
Edit Dye List, Auto Correction (default 0.5 % clipping), Grids, Window, Help → Diagnose.

### A.8 Lua and reports

- Lua 5.1: `main(tt, gg)` — `tt` measurement objects (`type`, `name`, `length`/`area`,
  `pt[{x,y}]`), `gg` = `unitratio` (cm = 100), `unitabbr`, `resolution` (px/m). Samples return a
  number (average), boolean (check), or string (dump via `io.open`). Full schema undocumented.
- Word report (F10) templates with placeholders `{{YYYY}} {{mm}} {{DD}} {{HH}} {{MM}} {{SS}}
  {{LD}}/{{SD}} {{IP}}/{{IP1}}… {{MT}} {{MH}} {{MT.i.x.y}} {{LU}}{{AU}}{{SU}}` + lowercase unit
  abbreviations; requires Word 2007+. Bundled `mso/imageview.docx`, `imageview.xlsx`.
- Measurement sheet exports: HTML (all layers), XLSX/CSV (current layer), append/reset CSV,
  auto-highlight; print with optional measurement table, headers/footers.
