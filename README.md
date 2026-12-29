# OpenMicro

Cross-platform (macOS / Linux / Windows) Rust reimplementation of the features of the Yizhuan
vendor microscope software (MII ImageView 2021 / ToupView OEM, VS-V Draw, VimicroCam), optimised
for electronics work: PCB reverse engineering, inspection, and soldering/rework.

The app controls and displays any UVC USB microscope camera, adds Electroscope-style marking
and calibrated measurement, and layers electronics-specific workflows on top.

## Status

Implementation in progress (M1/M2). On `main`:

- **Core crates:** `om-core` domain types; `om-uvc` UVC descriptor parser + control protocol; `om-ctrl` libusb
  UVC transport + capability probe; `om-camera` capture backends (macOS AVFoundation, Linux V4L2,
  Windows Media Foundation/DirectShow — the latter two compile-checked only) + synthetic `FakeBackend`;
  `om-image` decode (MJPEG/RGBA/BGR/NV12/YUY2) + software adjustments, histogram, focus score;
  `om-annotate` annotation/layer/undo model; `om-measure` calibration, units, tolerances, measurement sheet;
  `om-record` replay ring buffer + MJPEG AVI writer; `om-encode` hardware-accelerated recorder
  (macOS AVAssetWriter/VideoToolbox H.264/HEVC, openh264 software fallback); `om-stitch` PCB tile
  stitching engine; `om-align` two-sided front/back registration (shape, holes/vias, manual).
- **Desktop app (`apps/desktop`):** Darkroom Instrument egui shell wired to the real macOS camera by
  default (`OPENMICRO_BACKEND=fake` for synthetic): live NV12→RGBA view, capability-driven hardware
  controls via libusb UVC (9 controls on the connected unit), working software adjustments panel,
  format switching, snapshot PNG, live histogram, presets, freeze/zoom/pan; M2 marking tools
  (callouts/text/highlights/arrows/pins/traces, layers, undo/redo, CSV exports), calibration wizard,
  calibrated Quick Caliper with tolerance/verdict, measurement sheet; hardware-accelerated recording
  (Record/F9, REC HUD, codec/acceleration/quality options); live focus helper (Electroscope-style
  meter + peak hold) and camera orientation (rotation 0/90/180/270° + mirror H/V); Board Scan
  (F7 tile capture & stitching, overlap hint, auto-capture) and two-sided alignment window
  (auto shape/holes/combined, manual hole-pair picking with per-pane zoom/pan up to 16×, overlay
  preview, exports); Library (gallery of boards/images/recordings from the configurable library
  folder, image viewer, two-sided aligned board viewer, "new board from images", board manifests);
  Save-As dialogs for board sides and alignment exports; persisted Settings (library folder,
  gear button / ⌘,).
- **Next:** GPU shader preview path, project save/load + reports, more measurement tools/edge snap,
  replay ring UI, real Windows/Linux hardware validation, M3 polish.

## Builds, CI and releases

GitHub Actions workflow: [`.github/workflows/ci.yml`](.github/workflows/ci.yml).

- **Every PR** runs `cargo test --workspace --locked` on Linux x64, Windows x64 and macOS arm64.
- **Every push to `main`** runs the tests, builds release artifacts for all three OSes and refreshes the
  rolling pre-release **`main-latest`** (not a stable release):
  - `OpenMicro-macOS-universal.zip` — macOS app bundle (arm64 + x86_64, ad-hoc signed)
  - `OpenMicro-linux-x64.tar.gz` — Linux x64 binary + `.desktop` entry + icon
  - `OpenMicro-windows-x64.zip` — Windows x64 executable
- **Tagged releases** use semver tags (`vMAJOR.MINOR.PATCH`, optional `-prerelease`, e.g. `v0.1.0`
  or `v0.2.0-rc.1`). Pushing such a tag validates the tag, runs the tests, packages all three OS
  artifacts and publishes a GitHub Release with generated release notes and the artifacts attached.
  Tags with a pre-release suffix are published as pre-releases.

```bash
# cut a release from main
git tag v0.1.0
git push origin v0.1.0
```

**Local macOS packaging:** `scripts/package_macos.sh [--universal] [--install]` builds
`dist/OpenMicro.app` (optionally arm64 + x86_64) and with `--install` copies it to
`/Applications/OpenMicro.app`.

## Documents

| File | What it covers |
|---|---|
| [`docs/software-evaluation.md`](docs/software-evaluation.md) | What the vendor package actually contains, complete function inventory of the three Windows programs + backend DLLs, exact ranges/defaults, live connected-camera findings, Electroscope comparison, feasibility and parity tiers |
| [`docs/implementation-plan.md`](docs/implementation-plan.md) | Rust vs Go decision, UI stack decision, architecture + crate mapping, platform camera/control backends, imaging pipeline, measurement/annotation engine, recording, phases M0–M5 with estimates, feature traceability matrix, testing, risks, open decisions |
| [`docs/ui-design.md`](docs/ui-design.md) | Modern "Darkroom Instrument" design brief: design tokens, IA, panels, interactions, accessibility, electronics workbench presets, marking palette, Quick Caliper, Solder/Reverse-engineer wireframes |
| [`docs/feature-proposals-electronics.md`](docs/feature-proposals-electronics.md) | Prioritised feature proposals for PCB reverse engineering, soldering, marking/measuring, software image pipeline, automation |
| [`docs/device-findings.md`](docs/device-findings.md) | Live device evidence for the connected microscope (`0ac8:3420`): descriptors, modes, fps measurements, UVC control probe results, macOS libusb path |

## Key findings in one screen

- **Vendor package** = 3 Windows-only apps: MII ImageView 2021 (OEM ToupView by ToupTek — the real
  full-featured camera + image analysis suite, multiple backends), VS-V Draw (Qt5/OpenCV camera +
  calibrated drawing/measurement, dongle-protected), VimicroCam (2008 DirectShow AmCap sample).
  ToupTek driver INF covers ToupTek USB cameras only.
- **Connected camera** = `0ac8:3420` ("Linux Foundation / Webcam gadget"), UVC 1.0, **MJPEG only**,
  7 modes 320×240 → 3840×2160 at 30/15/10 fps (measured ~28–37 fps via AVFoundation).
- **Actually working UVC controls on this unit**: brightness, contrast, saturation, sharpness,
  gamma, power-line frequency, focus (relative value), focus-auto; stub exposure; everything else
  (gain, hue, WB temperature, backlight, XU controls) stalls. Software pipeline is therefore
  essential for WB/exposure/gain-like controls.
- **macOS control path**: UVC class requests while AVFoundation streams—production route IOKit
  user-space `ControlRequest` (Chromium/CameraController approach); libusb endpoint-0 requests
  without claiming interfaces were verified unprivileged on this Mac. AVFoundation alone exposes
  no image controls.
- **Recommended stack**: Rust workspace; core crates (`om-core`, `om-uvc`, `om-camera`, `om-ctrl`,
  `om-image`, `om-annotate`, `om-measure`, `om-record`, `om-session`) + egui/eframe (wgpu) desktop
  app. Linux = V4L2, Windows = Media Foundation + KsProperty/DirectShow, macOS = AVFoundation +
  IOKit `ControlRequest` (libusb fallback).
- **Roadmap**: M0 spikes → M1 core viewer (~2–3 wks) → M2 electronics marking & measurement
  (~2–3 wks) → M3 PCB RE toolkit (stitch/EDF/HDR/compare/templates) → M4 full MII analysis parity
  → M5 polish/distribution/MCP.

## Analysis workspace

`analysis/` holds extracted vendor files, probe source, and raw results used to produce the
documents. It is not intended for redistribution (vendor binaries remain under their own
licenses; the Electroscope source maps extracted there are MIT). The app itself is a clean-room
reimplementation: no vendor code or binaries are reused.
