# OpenMicro

**USB microscope software for electronics work, PCB inspection and reverse engineering — for macOS, Linux and Windows.**

[![CI](https://github.com/Babo96/OpenMicro/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Babo96/OpenMicro/actions/workflows/ci.yml)
[![Latest build](https://img.shields.io/github/v/release/Babo96/OpenMicro?include_prereleases&label=latest&color=C9F26B)](https://github.com/Babo96/OpenMicro/releases)
[![Rust](https://img.shields.io/badge/Rust-1.85%2B-orange?logo=rust&logoColor=white)](https://www.rust-lang.org/)

OpenMicro turns any UVC USB microscope or webcam into a fast, keyboard-driven bench instrument:
live view with hardware camera controls, calibrated measuring and marking, hardware-accelerated
recording, high-resolution PCB board scans (front + back aligned), focus stacking (EDF), and a
searchable library of everything you captured.

![OpenMicro live view on a PCB](docs/screenshots/live.png)

## Features

### Live camera & image
- **Plug and play UVC capture** — AVFoundation (macOS), V4L2 (Linux), Media Foundation (Windows),
  MJPEG/NV12, resolutions up to 4K, 30/15/10 fps modes.
- **Capability-probed hardware controls** — brightness, contrast, saturation, sharpness, gamma,
  power-line anti-flicker (50/60 Hz), focus / focus-auto, white balance temperature — only controls
  the camera actually answers are shown.
- **Software adjustments** — brightness, contrast, saturation, hue, gamma, temperature/tint,
  sharpness, sharpen, invert, grayscale apply after capture, covering controls the camera lacks.
- **Focus helper** — live sharpness score with a 20-bar history, trend and peak-hold (Electroscope-style).
- **Orientation** — rotate 0°/90°/180°/270°, mirror H/V; applies to live view, snapshots, metrics and
  recording, and re-anchors existing annotations and measurements.
- **Presets** — Solder, Inspect PCB, Read IC marking, Photograph board, Reverse-engineer.
- **Pop-out camera window** — the top-bar pop-out button opens a second native presentation window
  (`OpenMicro — Camera`) mirroring the live/frozen camera view, with every overlay, marking, trace and
  tool editable from either window. Zoom/pan/fit are independent per window; `F11` toggles fullscreen.
- Freeze, zoom-to-cursor, pan, 1:1 pixel view, fit, live histogram, keyboard-first workflow.

### Capture & recording
- **Snapshots (F8)** → PNG with automatic naming, or custom Save As.
- **Hardware-accelerated recording (F9)** — H.264 / HEVC MP4, quality presets, codec/acceleration
  options, REC HUD with backend indicator and frame pacing. On macOS this uses
  **VideoToolbox** (hardware by default) with automatic **openh264** software fallback.
- Recording captured from what you see: orientation + software adjustments applied.

### Marking & measuring
- **Marking tools** — numbered callouts (`N`), text (`T`), highlight boxes (`B`), arrows (`A`), pins (`P`),
  path traces (`G`), auto trace (`D`), select/delete (`V`, Del), layers, undo/redo, CSV marking log.
- **Auto trace detection (`D`)** — on a frozen live frame (also in the pop-out window) or any Library
  still image / board view, click a copper trace and the detector follows it (colour/contrast mask →
  skeleton → straight-line fit) and paints a clean straight-segment path with crisp corners. Each
  detected trace cycles its own ink colour and behaves like any trace (select, recolor, layers, undo,
  CSV, sidecar save). Freeze live with `Space` first.
- **PCB path tracing (`G`)** — click-to-click straight segments snapped to **45°** by default
  (`Q` cycles 45° / 90° / Free; hold **Shift** for a free angle), live angle + length readout.
  Each new path cycles a **different ink color** (six-swatch picker; recolor selected paths).
  Hover a trace endpoint to **continue** it in place (`Alt` starts a new path there).
- **Trace editing (manual + auto traces)** — select any trace to show vertex handles: drag any point
  to reshape it, click a point and press **Delete** to remove it, and trim points from either end
  with **− Start** / **− End** in the inspector (or the still-image editor). Trimming below two
  points removes the trace; every edit is one undo step, mirrors to the pop-out, and persists in
  still-image sidecars.
- **Calibrated measuring** — two-point calibration from pin pitches (2.54 / 1.27 / 0.5 mm) or a
  known length; units mm / µm / mil / inch.
- **Quick Caliper (`M`)** — Distance / Width / Diameter in two clicks, pinned calipers, midpoint HUD.
- **Tolerances & verdicts** — ± tolerance, minimum or maximum rules with ✓ PASS / ✕ FAIL chips.
- **Measurement sheet** — sortable table, labels, CSV export, on-image annotations.

### PCB Board Scan — stitched, two-sided, aligned
- **Tile & stitch (F7)** — move the board, capture overlapping tiles, auto-stitch into one high-res
  panorama. Handles a moving board on a static background, rejects duplicate/no-movement captures,
  live overlap hint, auto-capture when steady, undo last tile, reset side.
- **Sharpness-first blending** — overlaps are weighted toward each tile's **central, sharpest**
  pixels (centre + local/global sharpness weighting) instead of a flat 50/50 average. A same-position
  capture that is sharper than what is already there is accepted as a **sharpness upgrade**, so
  refocusing and capturing again upgrades the stitched photo to maximum sharpness.
- **Preview mode** — toggle **Preview mode** in the Board Scan panel: the main preview shows the
  current stitched scan and the live camera as a translucent **ghost layer**. Features are matched
  continuously; as soon as the live frame is matched, the ghost **attaches live** to the scan at its
  true position (with inlier/confidence status and an opacity slider). Capture with F7 as usual;
  `Esc` leaves preview mode. Works in the pop-out window too.
- **Front / Back scanning** — independent stitched mosaics for both sides of a PCB.
- **Two-sided alignment** — automatically by board shape, by vias/holes (RANSAC on detected circular
  through-holes), combined, or **manually** by clicking matching features in zoomable panes
  (scroll = zoom up to 16×, drag = pan, click pair = front then back).
- **Aligned viewer** — Front | Back | Aligned with opacity slider and toggleable cyan X-ray tint.
- **Save As** for front, aligned back, overlay preview and alignment JSON; board manifests keep
  everything linked in the Library. “Store front & back in Library” saves clean, untinted sides.

### Focus stacking (EDF)
- **Capture a focus stack (F6)** — add live frames while turning the focus ring, or import files.
- **Automatic frame alignment** (translation via phase correlation) for slight camera shifts.
- **Smooth** or **Sharpest** blending, local focus measure, background processing with progress,
  result preview, depth/focus-plane map, Save As PNG (defaults into the Library).

### Library
- **Gallery** of Boards, Images and Recordings from your library folder (configurable in
  **Settings**, gear button / `⌘,` · `Ctrl+,`).
- **Board viewer** — Front / Back / Aligned, zoom & pan, alignment info, re-open *Align sides…*.
- **Image viewer**, **new board from two existing images**, replace a board side image.
- **Marking on still images & boards** — the same callout / text / highlight / arrow / pin / path-trace / auto-trace tools,
  layers, undo/redo, selected-object editing and CSV log work on opened pictures and on each board
  view (Front / Back / Aligned); annotations are saved automatically as sidecar JSON files.
- Background thumbnail loading, filters, instant refresh when captures/boards are saved.

### Workflow
- **Darkroom Instrument UI** — modern dark-first interface with a light theme, designed for long
  bench sessions; high-DPI aware; 1024×640 and up.
- **Themes, settings, keyboard shortcuts**, toasts, camera reconnect handling.
- **Cross-platform release pipeline** — PR tests, rolling `main-latest` pre-release, and semver
  tagged GitHub Releases with macOS, Linux and Windows builds.

## Screenshots

| Library | Board viewer — aligned |
|---|---|
| ![Library](docs/screenshots/library.png) | ![Two-sided board viewer](docs/screenshots/aligned.png) |

| Two-sided alignment window | Focus stacking (EDF) |
|---|---|
| ![Two-sided alignment](docs/screenshots/twosided.png) | ![Focus stacking](docs/screenshots/focusstack.png) |

## Compatibility

**Every UVC-class USB microscope, camera and webcam works out of the box** for live view — the
operating system's UVC driver handles capture, and OpenMicro reads the formats the camera exposes.
Camera-side controls are probed per device: whatever the camera's UVC controls implement appears in
the UI, and controls it does not expose are covered by the software adjustments pipeline.

### App platform support

| Platform | Status | Capture | Camera controls | Recording encoder |
|---|---|---|---|---|
| **macOS 13+** (universal: arm64 + x86_64) | ✅ Tested / primary | AVFoundation | libusb UVC class requests (`IOKit`-free, no root) | **VideoToolbox H.264 / HEVC hardware** + openh264 fallback |
| **Linux x64** | ◐ Beta (builds + unit tests in CI; hardware validation pending) | V4L2 (mmap MJPEG/YUY2) | V4L2 camera controls | openh264 software (VA-API planned) |
| **Linux ARM64** (Raspberry Pi 3/4/5, Zero 2 W — 64-bit Raspberry Pi OS) | ◐ Beta (native ARM64 build + unit tests in CI; hardware validation pending) | V4L2 (mmap MJPEG/YUY2) | V4L2 camera controls | openh264 software (CPU-heavy on a Pi; hardware encode planned) |
| **Windows 10/11 x64** | ◐ Beta (builds + unit tests in CI; hardware validation pending) | Media Foundation SourceReader | DirectShow VideoProcAmp / CameraControl | openh264 software (Media Foundation hardware planned) |

✅ tested  ·  ◐ implemented and CI-verified build  ·  ❌ not yet supported

### Camera / device matrix

| Camera / model | USB ID | macOS | Linux | Windows | Notes |
|---|---|---|---|---|---|
| **Vimicro / Z-Star UVC 4K microscope** — tested unit; sold as *Oseecam / Koppace H1612-class 4K measurement camera*, Linux-gadget style firmware (`Webcam gadget`) | `0ac8:3420` | ✅ Tested | ◐ V4L2 path | ◐ MF path | MJPEG only; 320×240, 424×240, 640×480, 1280×720, 1920×1080, 2560×1440, **3840×2160** at 30/15/10 fps. Hardware controls that respond: brightness, contrast, saturation, sharpness, gamma, power-line 50/60 Hz, focus, focus-auto, WB temperature. No hardware gain/hue/exposure → software adjustments. |
| **Any other UVC 1.0 / 1.5 USB microscope or webcam** (generic, vendor-branded, no-name) | any | ✅ | ✅ | ✅ | Capture always works through the OS UVC driver. Available hardware controls depend on the camera's UVC descriptors (probed automatically); missing controls fall back to software. |
| **Built-in / external UVC webcams** (e.g. FaceTime, USB webcams) | various | ✅ | ✅ | ✅ | Same pipeline as microscopes; useful for testing without a microscope. |
| **ToupTek native-USB cameras** (non-UVC models, e.g. cooled cameras) | `0547`* | ❌ | ❌ | ❌ | Needs a native ToupTek SDK backend (planned). ToupTek models that expose a standard UVC interface work through the UVC path. |
| **Synthetic test camera** | — | ✅ | ✅ | ✅ | `OPENMICRO_BACKEND=fake` — animated test pattern for demos and UI testing. |

\* `0547` is ToupTek's native-USB vendor ID; those cameras need a proprietary USB driver/SDK.

## Download & install

Grab prebuilt binaries from [**GitHub Releases**](https://github.com/Babo96/OpenMicro/releases):

| Asset | Platform | Contents |
|---|---|---|
| `OpenMicro-macOS-universal.zip` | macOS 13+ (arm64 + x86_64) | `OpenMicro.app` (ad-hoc signed — first launch: right-click → Open, or allow in Privacy & Security; camera permission prompt on first use) |
| `OpenMicro-linux-x64.tar.gz` | Linux x64 | `openmicro` binary, `.desktop` entry, icon, README |
| `OpenMicro-linux-arm64.tar.gz` | Linux ARM64 (64-bit Raspberry Pi OS, Debian 12+, other ARM64 Linux) | `openmicro` binary, `.desktop` entry, icon, README with Raspberry Pi setup notes |
| `OpenMicro-windows-x64.zip` | Windows 10/11 x64 | `OpenMicro.exe` + README |

- **Stable releases:** semver tags `vX.Y.Z` (pre-release tags like `v0.2.0-rc.1` are published as pre-releases).
- **Latest development build:** every push to `main` refreshes the rolling
  [`main-latest`](https://github.com/Babo96/OpenMicro/releases/tag/main-latest) pre-release with fresh
  builds for macOS, Linux x64, Linux ARM64 and Windows.

**Raspberry Pi:** use a **64-bit** Raspberry Pi OS desktop session (Bookworm or newer) on a Pi 3, 4,
5 or Zero 2 W and download `OpenMicro-linux-arm64.tar.gz`. Add your user to the `video` group for
camera access (`sudo usermod -aG video "$USER"`, then log out/in). Minimal installs may need runtime
libraries — see the README inside the archive. Software H.264 recording is CPU-heavy on a Pi; use
lower resolutions/frame rates or shorter clips.

### Build from source

```bash
git clone https://github.com/Babo96/OpenMicro.git
cd OpenMicro
cargo build --release -p openmicro
```

<details>
<summary>Platform prerequisites</summary>

- **Rust:** stable toolchain (1.85+), installed with [rustup](https://rustup.rs/).
- **macOS:** Xcode Command Line Tools. App bundle: `scripts/package_macos.sh [--universal] [--install]`.
- **Linux (Ubuntu/Debian):**
  ```bash
  sudo apt-get install -y pkg-config libudev-dev libxkbcommon-dev libwayland-dev \
    libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libx11-dev
  ```
- **Windows:** MSVC build tools (`x86_64-pc-windows-msvc`).

</details>

## Quick start

1. **Connect** your USB microscope — it appears in the camera picker (`USB Camera`, etc.).
2. **Live view:** adjust hardware controls (Image adjustments) and software adjustments in the
   Capture panel; watch the Focus helper to nail focus.
3. **Snap** with `F8`, **record** with `F9`, or **freeze** with `Space` to inspect a frame.
4. **Measure & mark:** calibrate once (pin header pitch → `C`), then `M` for Quick Caliper, `N` for
   numbered callouts.
5. **PCB scan:** press `F7` → Board Scan; capture overlapping tiles, finish/save each side, then
   **Align sides…** (auto by shape / holes, or manual with zoom) and review in **Library**.
6. **Focus stacking:** `F6` opens the Focus stacking window; add frames while turning the focus
   ring, press **Stack frames**, save the all-in-focus result + depth map.

### Keyboard shortcuts

| Keys | Action | Keys | Action |
|---|---|---|---|
| `F6` | Focus stacking window / add frame | `F7` | Board Scan / capture & stitch tile |
| `F8` | Snap PNG | `F9` | Start / stop recording |
| `Space` | Freeze / unfreeze | `F` | Fit view |
| `1` | 100% zoom | `Z` | Cycle zoom presets |
| `V` | Select tool | `N` | Callout (numbered) |
| `T` | Text | `B` | Highlight box |
| `A` | Arrow | `P` | Pin |
| `G` | Path trace (click points, `Q` cycles 45°/90°/Free) | `D` | Auto trace (still image) |
| `M` | Quick Caliper | `K` | Pin / unpin caliper |
| `C` | Calibration window | `F11` | Popout fullscreen (in popout) |
| `Delete` / `Backspace` | Delete selection | `Esc` | Cancel / close / back |
| `⌘/Ctrl + Z` | Undo | `⇧⌘/Ctrl + Z` | Redo |
| `Tab` | Hide / show chrome | `⌘/Ctrl + ,` | Settings |

## Data & folders

| What | Default location |
|---|---|
| Library root (snaps, `boards/`, `recordings/`, exports) | `~/Pictures/OpenMicro` — configurable in Settings |
| Settings | `~/Library/Application Support/OpenMicro/settings.json` (macOS), `~/.config/openmicro/settings.json` (Linux), `%APPDATA%\OpenMicro\settings.json` (Windows) |
| Board manifests | `<library>/boards/<board>.json` (front/back paths + alignment transform) |

Environment overrides: `OPENMICRO_LIBRARY_DIR` (library/capture root), `OPENMICRO_BACKEND=fake`
(synthetic camera).

## Development

- [`docs/implementation-plan.md`](docs/implementation-plan.md) — architecture, platform backends, roadmap
- [`docs/ui-design.md`](docs/ui-design.md) — UI/UX design system and layout
- [`docs/feature-proposals-electronics.md`](docs/feature-proposals-electronics.md) — electronics workflow feature set
- [`docs/device-findings.md`](docs/device-findings.md) — live UVC device probing notes

**Workspace layout**

| Crate | Purpose |
|---|---|
| `apps/desktop` | egui/eframe application (UI, session, library, board scan, focus stacking, recording) |
| `om-core` | shared camera/control/frame/orientation types |
| `om-camera` | capture backends: AVFoundation, V4L2, Media Foundation + fake camera |
| `om-uvc`, `om-ctrl` | UVC descriptor/control protocol + libusb control transport |
| `om-image` | MJPEG/NV12/YUY2 decode, software adjustments, histogram, focus score |
| `om-measure`, `om-annotate` | calibration, measurement, tolerances, annotations/layers/undo |
| `om-encode`, `om-record` | hardware/software H.264/HEVC recording, MJPEG AVI writer, replay buffer |
| `om-stitch`, `om-align` | PCB tile stitching, two-sided front/back registration |
| `om-edf` | focus stacking / extended depth of field engine |

**CI/CD:** [`.github/workflows/ci.yml`](.github/workflows/ci.yml) runs tests on Linux, Windows and
macOS for every PR, packages artifacts for all three OSes on every push to `main`, refreshes the
`main-latest` pre-release, and publishes tagged semver releases.

```bash
git tag v0.1.0 && git push origin v0.1.0   # cut a release
```
