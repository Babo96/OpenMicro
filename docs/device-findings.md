# Connected microscope — live device findings (2026-12-28)

Evidence produced by the probe programs in `tools/camera-probes/` while the camera was attached to the
MacBook (macOS 26.x, arm64). Electroscope was closed before running USB control probes.

## 1. Identity

| Field | Value |
|---|---|
| USB VID:PID | `0ac8:3420` (vendor string says "Linux Foundation", product string "Webcam gadget") |
| Vendor ID in Apple names | `2760` decimal = `0x0AC8` (Vimicro OUI) |
| bcdDevice | `0x0409` (device release 4.09) |
| Device class | `0xEF/0x02/0x01` (Misc / IAD / Interface Association = composite UVC device) |
| USB speed | High-Speed (480 Mbit/s) |
| Manufacturer / Product strings | "Linux Foundation" / "Webcam gadget" |
| Apple model | `UVC Camera VendorID_2760 ProductID_13344` |
| Unique ID | `0x1320000ac83420` |

Conclusion: this is **not** a Touptek/ToupCam camera. It is a generic **UVC 1.0** device whose
descriptors are the defaults of the Linux USB gadget UVC function (`g_webcam` / userspace
`uvc-gadget` style firmware), with the Vimicro vendor ID programmed. It enumerates as a standard
UVC camera + UAC-free composite device.

External reports (research, Dec 2026): `0ac8:3420` is the Vimicro/Z-Star "Venus USB 2.0 Camera"
(with a Linux bandwidth quirk); an identical ID/string combination appears in a Linux Mint
thread as V4L2 product **"Webcam gadget: H1612 Camera"** — the H1612 is an Oseecam/Koppace
4K 8.3MP HDMI/Type-C measurement camera, consistent with our 4K MJPEG modes. The extension-unit
GUID is the **SunplusIT UVC XU GUID**; selector semantics are undocumented and two XUs sharing
it is nonstandard/placeholder-like.

## 2. UVC descriptors (parsed from config descriptor, 706 bytes)

- **VideoControl interface 0**: class `0x0E/0x01/0x00`, interrupt endpoint `0x86` (16 B, 8 ms).
  - UVC version `1.00`, clock 48 MHz.
  - Camera Terminal id 1, type `0x0201` (ITT_CAMERA), `bmControls = 0` (advertises no controls).
  - Processing Unit id 3, source 1, max multiplier 0x4000, `bmControls = 0xFFFF`
    (advertises all 16 processing controls) — but see actual GET_INFO results below.
  - Extension Unit id 6, GUID `{63610682-5070-49ab-b8cc-b3855e8d221d}`, bNumControls 0,
    bmControls `0xFFFF` (inconsistent descriptor).
  - Extension Unit id 2, same GUID, bNumControls 6, bmControls `0x003F`.
  - Output Terminal id 7 (streaming).
- **VideoStreaming interface 1**: class `0x0E/0x02/0x00`, 15 alternate settings, all with
  isochronous IN endpoint `0x81`, max packet sizes 64 → 5120 bytes, bInterval 1.
  - One format only: **MJPEG** (bFormatIndex 1, 7 frame descriptors).
  - Frames (width × height, default interval 333333 = 30 fps, intervals 30 / 15 / 10 fps):

| Frame | Resolution | Max frame buffer | Min/Max bitrate |
|---|---|---|---|
| 1 | 320×240 | 153,600 B | 12.3 / 36.9 Mbit/s |
| 2 | 640×480 | 614,400 B | 49.2 / 147.5 Mbit/s |
| 3 | 1280×720 | 1,843,200 B | 147.5 / 442.4 Mbit/s |
| 4 | 1920×1080 | 4,147,200 B | 331.8 / 995.3 Mbit/s |
| 5 | 2560×1440 | 7,372,800 B | 589.8 Mbit/s |
| 6 | 3840×2160 | 16,588,800 B | 1327.1 Mbit/s |
| 7 | 424×240 | 203,520 B | 16.3 Mbit/s |

  - VS still-image frame descriptor present (3840×2160, 2560×1440, 1920×1080, 1280×720, 640×480).
  - **No H.264, no YUY2/NV12 on the wire** — MJPEG only. Everything else is host-side decode.

## 3. Streaming behaviour (AVFoundation, macOS)

`AVCaptureDevice` sees the camera as "USB Camera" with 7 `420v` (NV12) formats and frame-rate
ranges 30/15/10 fps. Measured throughput through `ffmpeg -f avfoundation -framerate 30`:

| Requested size | Observed average fps over 2 s | Notes |
|---|---|---|
| 640×480 | ~35–37 | |
| 1280×720 | ~33–35 | |
| 1920×1080 | ~34 | |
| 2560×1440 | ~32 | |
| 3840×2160 | ~28 | MJPG decode + USB bandwidth limited but near 30 fps |

AVFoundation exposes **no** brightness/contrast/saturation/gain/exposure-time/white-balance
controls for this camera:
- exposure modes supported: `locked`, `continuousAutoExposure`
- white-balance modes supported: none
- focus modes: `locked`, `continuousAutoFocus` (no POI support)
- no zoom/pan/tilt properties on macOS AVFoundation.

## 4. Direct UVC class control requests — what actually works

macOS: `libusb_open()` + `libusb_control_transfer()` on endpoint 0 **works from an unprivileged
process without claiming any interface**, even while AVFoundation streams the same camera
(`kernel_driver_active(0)=1`, `kernel_driver_active(1)=1`). This matches the approach documented
by the open-source `uvc-avf` project (2026). pyusb's convenience wrapper fails with
"Access denied" unless the low-level libusb handle is used without claiming.

Request encoding used (standard UVC):
- GET: `bmRequestType 0xA1`, `bRequest {GET_CUR 0x81, GET_MIN 0x82, GET_MAX 0x83, GET_RES 0x84,
  GET_LEN 0x85, GET_INFO 0x86, GET_DEF 0x87}`, `wValue = (CS << 8)`, `wIndex = (unit << 8) | VC interface (0)`
- SET: `bmRequestType 0x21`, `bRequest 0x01 (SET_CUR)`, `wValue = (CS << 8)`,
  `wIndex = (unit << 8) | VC interface (0)`; writes return `LIBUSB_TRANSFER_TIMED_OUT (2)` on this
  firmware but **are applied** (verified by read-back and by frame brightness).

### Processing Unit 3 — actual responses

| Control | CS | GET_INFO | Range (min..max, res) | Current | Default | Supported |
|---|---|---|---|---|---|---|
| Brightness | 0x02 | 0x03 (get+set) | 0..100 step 1 | 50 | 50 | YES |
| Contrast | 0x03 | 0x03 | 0..100 step 1 | 50 | 50 | YES |
| Saturation | 0x07 | 0x03 | 0..100 step 1 | 50 | 50 | YES |
| Sharpness | 0x08 | 0x03 | 0..128 step 1 | 50 | 50 | YES |
| Gamma | 0x09 | 0x03 | 0..100 step 1 | 56 | 56 | YES |
| Power Line Frequency | 0x05 | 0x03 | 0..2 step 1 | 1 | 1 | YES (1=50Hz, 2=60Hz, 0=auto/off) |
| White Balance Component | 0x0B | 0x03 | returns 1 (wLen 2) | 1 | 1 | claimed, semantics unclear (likely a stub) |
| White Balance Temperature | 0x0A | 0x03 but GET_LEN=0, GET times out | — | — | — | NO (stalls/times out) |
| Backlight Comp, Gain, Hue, Digital Multiplier, Auto modes | 0x01,0x04,0x06,0x0C–0x10 | STALL (-EPIPE) | — | — | — | NO |

### Camera Terminal 1 — actual responses (despite bmControls=0)

| Control | CS | Result |
|---|---|---|
| Exposure Time (relative) | 0x02 | GET_INFO ok, cur=8, res=1, def=8; SET_CUR(30) applied then read back as 1 → semantics uncertain / stub-like |
| Focus (relative) | 0x04 | cur=13000, min=1000, max=34835, res=1000, def=13000 (looks like an absolute 16-bit value despite selector name) |
| Focus Auto | 0x05 | cur=1 (auto), get/set |
| All others (exposure abs, focus abs, zoom, pan/tilt, roll, iris, ROI) | — | STALL |

### Extension Units 2 and 6

All selectors 1..8 on both units STALL (`-EPIPE`). The XU descriptors exist but the firmware
does not implement them (at least not through standard GET_INFO/GET_LEN/GET_CUR). Treat vendor
XU control as unavailable unless reversed separately.

### Verified writes and visible effect

- Brightness 50 → 60 → read-back 60 → restored 50.
- Power Line Frequency 1 → 2 → read-back 2 → restored 1.
- Video frame Y-average with brightness 20 / 50 / 80 = 101.9 / 122.9 / 157.0 → controls really
  change the sensor/ISP output, not just a register.
- Works identically while AVFoundation streams (`ffmpeg` capture running).

## 5. Practical implications

1. **Streaming** can use the OS camera stacks everywhere: AVFoundation (macOS), V4L2 (Linux),
   Media Foundation or DirectShow (Windows). MJPEG decode is needed for best performance and
   all resolutions (the OS may give decoded NV12 on macOS; V4L2 can deliver MJPEG directly).
2. **Hardware image controls** actually available on this unit are only:
   brightness, contrast, saturation, sharpness, gamma, power-line frequency (50/60 Hz anti-flicker),
   plus camera-terminal focus (value 1000..34835), focus-auto, and a dubious relative exposure.
   No gain / exposure-time / hue / white-balance temperature / backlight are exposed.
   A UI must probe capability per control (GET_INFO + GET range) and hide/disable unsupported ones,
   exactly as the vendor apps do.
3. **macOS control path**: send UVC class requests through libusb on the default control pipe
   without claiming the interface; video keeps coming through AVFoundation. No root needed.
   (Claiming interfaces / libuvc streaming is blocked on macOS without root/entitlements.)
4. **White balance / exposure / gain parity** will be mostly *software* on this camera:
   software white-balance gain sliders, software exposure-like brightness curve, tone mapping,
   etc., layered on top of the stream; plus optional manual focus and frame rate/anti-flicker
   via hardware where supported.
5. The vendor's Touch/ToupTek SDK (`toupcam.dll`) and its advanced controls (12/14-bit RAW,
   hardware ROI, trigger, etc.) are **not applicable** to this UVC camera.

## 6. Probe artifacts

| File | Purpose |
|---|---|
| `probe_avf.swift` | AVFoundation formats + control-mode capability dump |
| `uvc_dump.py` | Fetches config descriptor via pyusb and decodes UVC VC/VS descriptors |
| `uvc_config.bin` | Raw 706-byte configuration descriptor |
| `uvc_ctrl.c` | Minimal libusb control-transfer test (open without claim) |
| `uvc_ctrl2.c` / `uvc_controls_report.txt` | Full PU / CT / XU capability scan |
| `uvc_set_test.c` | Write/read-back test (idle and while streaming) |
| `uvc_ct_set.c` | Single control GET/SET helper |
| `still_1080p_01.png` | Sample 1920×1080 frame (fabric weave) |
