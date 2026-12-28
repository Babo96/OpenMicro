//! Pure parser for USB Video Class configuration descriptors.
//!
//! The parser reads a raw configuration descriptor byte slice (the blob
//! returned for `GET_DESCRIPTOR` type `0x02`) and extracts the VideoControl and
//! VideoStreaming interface information. It never touches the hardware and
//! performs no I/O.
//!
//! Device quirks are preserved as raw facts: for example this camera declares
//! two Extension Units with the same GUID and inconsistent `bNumControls` /
//! `bmControls` values, or a Camera Terminal that advertises no controls
//! (`bmControls = 0`) while the firmware still answers some requests. The
//! parser records what the descriptors say and does not reject such devices.

use std::fmt;

/// Errors raised while parsing a configuration descriptor or encoding values.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UvcError {
    /// Input was empty.
    #[error("empty descriptor input")]
    Empty,
    /// A descriptor header is malformed (zero length, too short, or runs past
    /// the end of the supplied buffer).
    #[error("descriptor at offset {offset} has invalid length {length} (remaining {remaining})")]
    InvalidDescriptorLength {
        offset: usize,
        length: usize,
        remaining: usize,
    },
    /// The blob does not start with a configuration descriptor.
    #[error("not a configuration descriptor")]
    NotConfigurationDescriptor,
    /// Value width must be 1..=8 bytes.
    #[error("invalid value size: {0} bytes")]
    InvalidValueSize(usize),
    /// The value does not fit the requested integer width.
    #[error("value {value} out of range for {size}-byte integer (signed={signed})")]
    ValueOutOfRange {
        value: i64,
        size: usize,
        signed: bool,
    },
}

const DESC_CONFIGURATION: u8 = 0x02;
const DESC_INTERFACE: u8 = 0x04;
const DESC_ENDPOINT: u8 = 0x05;
const DESC_CS_INTERFACE: u8 = 0x24;

const CLASS_VIDEO: u8 = 0x0E;
const SUBCLASS_VIDEO_CONTROL: u8 = 0x01;
const SUBCLASS_VIDEO_STREAMING: u8 = 0x02;

const VC_HEADER: u8 = 0x01;
const VC_INPUT_TERMINAL: u8 = 0x02;
const VC_OUTPUT_TERMINAL: u8 = 0x03;
const VC_PROCESSING_UNIT: u8 = 0x05;
const VC_EXTENSION_UNIT: u8 = 0x06;

const VS_INPUT_HEADER: u8 = 0x01;
const VS_OUTPUT_HEADER: u8 = 0x02;
const VS_STILL_IMAGE_FRAME: u8 = 0x03;
const VS_FORMAT_UNCOMPRESSED: u8 = 0x04;
const VS_FRAME_UNCOMPRESSED: u8 = 0x05;
const VS_FORMAT_MJPEG: u8 = 0x06;
const VS_FRAME_MJPEG: u8 = 0x07;
const VS_FORMAT_FRAME_BASED: u8 = 0x10;
const VS_FRAME_FRAME_BASED: u8 = 0x11;
const VS_FORMAT_STREAM_BASED: u8 = 0x12;
const VS_FORMAT_H264: u8 = 0x13;
const VS_FRAME_H264: u8 = 0x14;

const ITT_CAMERA: u16 = 0x0201;

/// Parsed UVC configuration: VideoControl (VC) and VideoStreaming (VS) halves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UvcConfig {
    /// `wTotalLength` from the configuration descriptor.
    pub total_length: u16,
    /// `bNumInterfaces` from the configuration descriptor.
    pub num_interfaces: u8,
    /// VideoControl interface, if present.
    pub video_control: Option<VideoControl>,
    /// VideoStreaming interface, if present.
    pub video_streaming: Option<VideoStreaming>,
}

/// VideoControl interface and its units/terminals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoControl {
    /// Interface number of the VideoControl interface.
    pub interface_number: u8,
    /// Alternate setting (always 0 for VC).
    pub alternate_setting: u8,
    /// Number of endpoints in the interface descriptor.
    pub num_endpoints: u8,
    /// UVC version (`bcdUVC`, e.g. `0x0100` for UVC 1.00).
    pub bcd_uvc: u16,
    /// Device clock frequency in Hz (`dwClockFrequency`).
    pub clock_frequency: u32,
    /// `baInterfaceNr` list of streaming interface numbers.
    pub in_collection: Vec<u8>,
    /// `wTotalLength` from the VC header descriptor.
    pub header_total_length: Option<u16>,
    /// Interrupt endpoint used for control status/notifications.
    pub interrupt_endpoint: Option<InterruptEndpoint>,
    /// Camera Terminals (Input Terminals of type `ITT_CAMERA`).
    pub camera_terminals: Vec<CameraTerminal>,
    /// Processing Units.
    pub processing_units: Vec<ProcessingUnit>,
    /// Extension Units.
    pub extension_units: Vec<ExtensionUnit>,
    /// Output Terminals.
    pub output_terminals: Vec<OutputTerminal>,
}

/// Interrupt endpoint descriptor of the VideoControl interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterruptEndpoint {
    pub address: u8,
    pub attributes: u8,
    pub max_packet_size: u16,
    pub interval: u8,
}

/// Camera Terminal descriptor (Input Terminal of type `ITT_CAMERA`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraTerminal {
    /// `bTerminalID`.
    pub id: u8,
    /// `wTerminalType` (0x0201 for a camera).
    pub terminal_type: u16,
    /// `bAssocTerminal`.
    pub assoc_terminal: u8,
    /// `iTerminal` string index.
    pub i_terminal: u8,
    /// `wObjectiveFocalLengthMin` (camera terminal field).
    pub focal_length_min: Option<u16>,
    /// `wObjectiveFocalLengthMax` (camera terminal field).
    pub focal_length_max: Option<u16>,
    /// `wOcularFocalLength` (camera terminal field).
    pub ocular_focal_length: Option<u16>,
    /// Raw `bmControls` bytes.
    pub bm_controls: Vec<u8>,
    /// `bControlSize` (byte count of `bmControls` when well-formed).
    pub control_size: u8,
}

impl CameraTerminal {
    /// `bmControls` folded into a little-endian bitmask.
    pub fn bm_controls_u32(&self) -> u32 {
        fold_controls(&self.bm_controls)
    }

    /// Control selectors advertised by this terminal's `bmControls` bitmask.
    pub fn advertised_selectors(&self) -> Vec<u8> {
        selectors_from_bitmap(&self.bm_controls)
    }
}

/// Processing Unit descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessingUnit {
    /// `bUnitID`.
    pub id: u8,
    /// `bSourceID`.
    pub source_id: u8,
    /// `wMaxMultiplier`.
    pub max_multiplier: u16,
    /// `bControlSize`.
    pub control_size: u8,
    /// Raw `bmControls` bytes.
    pub bm_controls: Vec<u8>,
}

impl ProcessingUnit {
    /// `bmControls` folded into a little-endian bitmask.
    pub fn bm_controls_u32(&self) -> u32 {
        fold_controls(&self.bm_controls)
    }

    /// Control selectors advertised by this unit's `bmControls` bitmask.
    pub fn advertised_selectors(&self) -> Vec<u8> {
        selectors_from_bitmap(&self.bm_controls)
    }
}

/// Extension Unit descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionUnit {
    /// `bUnitID`.
    pub id: u8,
    /// 16-byte GUID exactly as stored in the descriptor.
    pub guid: [u8; 16],
    /// `bNumControls` as declared (may be inconsistent, e.g. 0 with a non-empty
    /// `bmControls` on this firmware; kept as a raw fact).
    pub num_controls: u8,
    /// `baSourceID` input pins.
    pub source_ids: Vec<u8>,
    /// `bControlSize`.
    pub control_size: u8,
    /// Raw `bmControls` bytes.
    pub bm_controls: Vec<u8>,
}

impl ExtensionUnit {
    /// GUID formatted in the usual `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`
    /// display form (first three fields little-endian, as Windows displays it).
    pub fn guid_string(&self) -> String {
        format_guid(&self.guid)
    }

    /// Control selectors present in `bmControls`.
    ///
    /// For Extension Units the selector is a vendor-defined control index and
    /// the bitmask is one bit per control starting at index 1.
    pub fn advertised_selectors(&self) -> Vec<u8> {
        selectors_from_bitmap(&self.bm_controls)
    }
}

/// Output Terminal descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputTerminal {
    /// `bTerminalID`.
    pub id: u8,
    /// `wTerminalType` (0x0101 for USB streaming).
    pub terminal_type: u16,
    /// `bAssocTerminal`.
    pub assoc_terminal: u8,
    /// `iTerminal`.
    pub i_terminal: u8,
    /// `bSourceID`.
    pub source_id: u8,
}

/// VideoStreaming interface and its formats/frames/alternate settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoStreaming {
    /// Interface number of the VideoStreaming interface.
    pub interface_number: u8,
    /// `VS_INPUT_HEADER` descriptor contents.
    pub header: Option<VsHeader>,
    /// Format descriptors with their associated frame descriptors.
    pub formats: Vec<FormatDescriptor>,
    /// Still-image frame descriptor, if present.
    pub still_image: Option<StillImageDescriptor>,
    /// Alternate settings of the video streaming interface (including alt 0).
    pub streaming_alts: Vec<StreamingAlt>,
}

/// VideoStreaming Input Header descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VsHeader {
    pub num_formats: u8,
    pub total_length: u16,
    pub endpoint_address: u8,
    pub info: u8,
    pub terminal_link: u8,
    pub still_capture_method: u8,
    pub trigger_support: u8,
    pub trigger_usage: u8,
    pub control_size: u8,
    pub controls: Vec<u8>,
}

/// One alternate setting of the VideoStreaming interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamingAlt {
    /// Interface number.
    pub interface_number: u8,
    /// `bAlternateSetting`.
    pub alt_setting: u8,
    /// `bNumEndpoints` from the interface descriptor.
    pub num_endpoints: u8,
    /// Isochronous IN endpoint for this alternate setting (None for alt 0).
    pub endpoint: Option<VideoEndpoint>,
    /// Format index associated with this streaming interface (the first format
    /// declared for the interface; `None` if no formats were parsed).
    pub format_index: Option<u8>,
}

impl StreamingAlt {
    /// Whether this alternate setting carries an endpoint (non-zero bandwidth).
    pub fn is_active(&self) -> bool {
        self.endpoint.is_some()
    }
}

/// Endpoint descriptor of a VideoStreaming alternate setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoEndpoint {
    pub address: u8,
    pub attributes: u8,
    pub max_packet_size: u16,
    pub interval: u8,
}

/// One format descriptor (MJPEG, uncompressed, frame-based, H264, ...).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatDescriptor {
    /// `bFormatIndex`.
    pub format_index: u8,
    /// Format type and payload details.
    pub kind: FormatKind,
    /// `bNumFrameDescriptors`.
    pub num_frame_descriptors: u8,
    /// `bDefaultFrameIndex`.
    pub default_frame_index: u8,
    /// Frame descriptors following this format descriptor.
    pub frames: Vec<FrameDescriptor>,
}

/// Concrete format kind encoded by a VS format descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatKind {
    /// `VS_FORMAT_UNCOMPRESSED` (subtype 0x04).
    Uncompressed { fourcc: [u8; 4], bits_per_pixel: u8 },
    /// `VS_FORMAT_MJPEG` (subtype 0x06).
    Mjpeg,
    /// `VS_FORMAT_FRAME_BASED` (subtype 0x10).
    FrameBased { guid: [u8; 16], bits_per_pixel: u8 },
    /// `VS_FORMAT_H264` (subtype 0x13).
    H264,
    /// Any other/unknown format subtype.
    Other(u8),
}

impl FormatKind {
    /// Human-readable short name.
    pub fn name(&self) -> &'static str {
        match self {
            FormatKind::Uncompressed { .. } => "Uncompressed",
            FormatKind::Mjpeg => "MJPEG",
            FormatKind::FrameBased { .. } => "Frame-based",
            FormatKind::H264 => "H264",
            FormatKind::Other(_) => "Unknown",
        }
    }

    pub fn is_mjpeg(&self) -> bool {
        matches!(self, FormatKind::Mjpeg)
    }

    /// FourCC string for uncompressed formats.
    pub fn fourcc_string(&self) -> Option<String> {
        match self {
            FormatKind::Uncompressed { fourcc, .. } => {
                Some(String::from_utf8_lossy(fourcc).to_string())
            }
            _ => None,
        }
    }
}

impl fmt::Display for FormatKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormatKind::Other(sub) => write!(f, "Unknown(0x{sub:02x})"),
            other => f.write_str(other.name()),
        }
    }
}

/// One frame descriptor belonging to a format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameDescriptor {
    /// `bFrameIndex`.
    pub frame_index: u8,
    /// `bmCapabilities`.
    pub capabilities: u8,
    pub width: u16,
    pub height: u16,
    /// `dwMinBitRate` in bits per second.
    pub min_bit_rate: u32,
    /// `dwMaxBitRate` in bits per second.
    pub max_bit_rate: u32,
    /// `dwMaxVideoFrameBufferSize` in bytes (0 for frame-based descriptors,
    /// which carry a bytes-per-line value instead).
    pub max_frame_buffer: u32,
    /// `dwDefaultFrameInterval` in 100 ns units.
    pub default_interval: u32,
    /// Discrete frame intervals or a continuous range, in 100 ns units.
    pub intervals: FrameIntervals,
}

impl FrameDescriptor {
    /// Default frame interval in seconds.
    pub fn default_interval_secs(&self) -> f32 {
        self.default_interval as f32 / 10_000_000.0
    }

    /// Default frame rate in frames per second.
    pub fn default_fps(&self) -> f32 {
        interval_to_fps(self.default_interval)
    }

    /// Supported frame rates (fps) derived from [`Self::intervals`].
    pub fn fps(&self) -> Vec<f32> {
        self.intervals.fps()
    }
}

/// Supported frame intervals, in 100 ns units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameIntervals {
    /// List of discrete intervals.
    Discrete(Vec<u32>),
    /// Continuous range `[min, max]` with step `step`.
    Continuous { min: u32, max: u32, step: u32 },
}

impl FrameIntervals {
    /// Supported frame rates in frames per second.
    pub fn fps(&self) -> Vec<f32> {
        match self {
            FrameIntervals::Discrete(values) => {
                values.iter().map(|&v| interval_to_fps(v)).collect()
            }
            FrameIntervals::Continuous { min, max, step } => {
                if *step == 0 || *min == 0 || *max < *min {
                    return Vec::new();
                }
                let mut out = Vec::new();
                let mut v = *min;
                // Bound the list to avoid pathological descriptor values.
                while v <= *max && out.len() < 64 {
                    out.push(interval_to_fps(v));
                    match v.checked_add(*step) {
                        Some(next) => v = next,
                        None => break,
                    }
                }
                out
            }
        }
    }

    /// Raw intervals in 100 ns units (for continuous ranges, three values
    /// `[min, max, step]`).
    pub fn raw(&self) -> Vec<u32> {
        match self {
            FrameIntervals::Discrete(values) => values.clone(),
            FrameIntervals::Continuous { min, max, step } => vec![*min, *max, *step],
        }
    }
}

/// Convert a UVC frame interval (100 ns units) to frames per second.
pub fn interval_to_fps(interval: u32) -> f32 {
    if interval == 0 {
        0.0
    } else {
        10_000_000.0 / interval as f32
    }
}

/// Flattened format/frame information for UIs and probe reports.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameInfo {
    pub format_index: u8,
    pub format: FormatKind,
    pub frame_index: u8,
    pub width: u16,
    pub height: u16,
    pub max_frame_buffer: u32,
    pub default_interval: u32,
    pub default_fps: f32,
    pub intervals: FrameIntervals,
    pub fps: Vec<f32>,
}

/// Still-image frame descriptor (subtype 0x03).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StillImageDescriptor {
    /// `bEndpointAddress` used for still image capture (often 0 = none).
    pub endpoint_address: u8,
    /// `(width, height)` size patterns.
    pub patterns: Vec<(u16, u16)>,
    /// `bNumCompressionPatterns`.
    pub compression_patterns: Vec<u8>,
}

/// Format a 16-byte UVC GUID for display.
///
/// The first three components are little-endian on the wire; the last eight
/// bytes are shown in order.
pub fn format_guid(guid: &[u8; 16]) -> String {
    let d1 = u32::from_le_bytes([guid[0], guid[1], guid[2], guid[3]]);
    let d2 = u16::from_le_bytes([guid[4], guid[5]]);
    let d3 = u16::from_le_bytes([guid[6], guid[7]]);
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        d1, d2, d3, guid[8], guid[9], guid[10], guid[11], guid[12], guid[13], guid[14], guid[15]
    )
}

fn fold_controls(bytes: &[u8]) -> u32 {
    let mut v = 0u32;
    for (i, b) in bytes.iter().take(4).enumerate() {
        v |= (*b as u32) << (8 * i);
    }
    v
}

fn selectors_from_bitmap(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for (byte_idx, byte) in bytes.iter().take(4).enumerate() {
        for bit in 0..8 {
            if byte & (1 << bit) != 0 {
                let sel = byte_idx * 8 + bit + 1;
                if sel <= u8::MAX as usize {
                    out.push(sel as u8);
                }
            }
        }
    }
    out
}

fn u16_at(d: &[u8], off: usize) -> Option<u16> {
    let b = d.get(off..off + 2)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(d: &[u8], off: usize) -> Option<u32> {
    let b = d.get(off..off + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl UvcConfig {
    /// Parse a raw configuration descriptor.
    ///
    /// Returns an error only for structurally broken input (empty buffer,
    /// invalid descriptor framing, or a buffer that does not begin with a
    /// configuration descriptor). Semantically odd or short class-specific
    /// descriptors are tolerated and skipped/parsed as far as possible.
    pub fn parse(bytes: &[u8]) -> Result<Self, UvcError> {
        if bytes.is_empty() {
            return Err(UvcError::Empty);
        }

        // First pass: validate descriptor framing and collect slices.
        let mut descriptors: Vec<&[u8]> = Vec::new();
        let mut off = 0usize;
        while off < bytes.len() {
            if off + 2 > bytes.len() {
                return Err(UvcError::InvalidDescriptorLength {
                    offset: off,
                    length: 0,
                    remaining: bytes.len() - off,
                });
            }
            let len = bytes[off] as usize;
            if len < 2 || off + len > bytes.len() {
                return Err(UvcError::InvalidDescriptorLength {
                    offset: off,
                    length: len,
                    remaining: bytes.len() - off,
                });
            }
            descriptors.push(&bytes[off..off + len]);
            off += len;
        }

        let first = descriptors[0];
        if first.len() < 9 || first[1] != DESC_CONFIGURATION {
            return Err(UvcError::NotConfigurationDescriptor);
        }

        let total_length = u16::from_le_bytes([first[2], first[3]]);
        let num_interfaces = first[4];

        let mut config = UvcConfig {
            total_length,
            num_interfaces,
            video_control: None,
            video_streaming: None,
        };

        #[derive(Clone, Copy)]
        enum Current {
            None,
            Vc,
            Vs { alt: u8 },
        }
        let mut current = Current::None;

        for d in descriptors.iter().skip(1) {
            match d[1] {
                DESC_INTERFACE => {
                    if d.len() < 9 {
                        current = Current::None;
                        continue;
                    }
                    let number = d[2];
                    let alt = d[3];
                    let num_eps = d[4];
                    let class = d[5];
                    let subclass = d[6];
                    if class == CLASS_VIDEO && subclass == SUBCLASS_VIDEO_CONTROL && alt == 0 {
                        let vc = config.video_control.get_or_insert_with(|| VideoControl {
                            interface_number: number,
                            alternate_setting: alt,
                            num_endpoints: num_eps,
                            bcd_uvc: 0,
                            clock_frequency: 0,
                            in_collection: Vec::new(),
                            header_total_length: None,
                            interrupt_endpoint: None,
                            camera_terminals: Vec::new(),
                            processing_units: Vec::new(),
                            extension_units: Vec::new(),
                            output_terminals: Vec::new(),
                        });
                        vc.interface_number = number;
                        vc.num_endpoints = num_eps;
                        current = Current::Vc;
                    } else if class == CLASS_VIDEO && subclass == SUBCLASS_VIDEO_STREAMING {
                        let vs = config
                            .video_streaming
                            .get_or_insert_with(|| VideoStreaming {
                                interface_number: number,
                                header: None,
                                formats: Vec::new(),
                                still_image: None,
                                streaming_alts: Vec::new(),
                            });
                        if vs.streaming_alts.is_empty() {
                            vs.interface_number = number;
                        }
                        vs.streaming_alts.push(StreamingAlt {
                            interface_number: number,
                            alt_setting: alt,
                            num_endpoints: num_eps,
                            endpoint: None,
                            format_index: None,
                        });
                        current = Current::Vs { alt };
                    } else {
                        current = Current::None;
                    }
                }
                DESC_ENDPOINT => {
                    if d.len() < 7 {
                        continue;
                    }
                    let ep = VideoEndpoint {
                        address: d[2],
                        attributes: d[3],
                        max_packet_size: u16::from_le_bytes([d[4], d[5]]),
                        interval: d[6],
                    };
                    match current {
                        Current::Vc => {
                            if let Some(vc) = config.video_control.as_mut() {
                                // Interrupt endpoint: IN, interrupt transfer type.
                                if ep.address & 0x80 != 0 && ep.attributes & 0x03 == 0x03 {
                                    vc.interrupt_endpoint = Some(InterruptEndpoint {
                                        address: ep.address,
                                        attributes: ep.attributes,
                                        max_packet_size: ep.max_packet_size,
                                        interval: ep.interval,
                                    });
                                }
                            }
                        }
                        Current::Vs { alt } => {
                            if let Some(vs) = config.video_streaming.as_mut() {
                                if let Some(slot) = vs
                                    .streaming_alts
                                    .iter_mut()
                                    .rev()
                                    .find(|a| a.alt_setting == alt && a.endpoint.is_none())
                                {
                                    slot.endpoint = Some(ep);
                                }
                            }
                        }
                        Current::None => {}
                    }
                }
                DESC_CS_INTERFACE => {
                    if d.len() < 3 {
                        continue;
                    }
                    match current {
                        Current::Vc => {
                            if let Some(vc) = config.video_control.as_mut() {
                                parse_vc_cs(vc, d);
                            }
                        }
                        Current::Vs { .. } => {
                            if let Some(vs) = config.video_streaming.as_mut() {
                                parse_vs_cs(vs, d);
                            }
                        }
                        Current::None => {}
                    }
                }
                DESC_CONFIGURATION => {
                    // Ignore nested/duplicate config headers.
                }
                _ => {
                    // Unknown descriptor (IAD, CS_ENDPOINT, device qualifier, ...).
                }
            }
        }

        // Associate streaming alternate settings with the interface's first format.
        if let Some(vs) = config.video_streaming.as_mut() {
            let format_index = vs.formats.first().map(|f| f.format_index);
            for alt in vs.streaming_alts.iter_mut() {
                alt.format_index = format_index;
            }
        }

        Ok(config)
    }

    /// The VideoControl interface, if parsed.
    pub fn video_control(&self) -> Option<&VideoControl> {
        self.video_control.as_ref()
    }

    /// The VideoStreaming interface, if parsed.
    pub fn video_streaming(&self) -> Option<&VideoStreaming> {
        self.video_streaming.as_ref()
    }

    /// VideoControl interface number, if present.
    pub fn vc_interface(&self) -> Option<u8> {
        self.video_control.as_ref().map(|v| v.interface_number)
    }

    /// VideoStreaming interface number, if present.
    pub fn vs_interface(&self) -> Option<u8> {
        self.video_streaming.as_ref().map(|v| v.interface_number)
    }

    /// UVC version (`bcdUVC`), e.g. `0x0100` for 1.00.
    pub fn bcd_uvc(&self) -> Option<u16> {
        self.video_control.as_ref().map(|v| v.bcd_uvc)
    }

    /// Default (first) Camera Terminal.
    pub fn default_camera_terminal(&self) -> Option<&CameraTerminal> {
        self.video_control
            .as_ref()
            .and_then(|vc| vc.camera_terminals.first())
    }

    /// Default (first) Processing Unit.
    pub fn default_processing_unit(&self) -> Option<&ProcessingUnit> {
        self.video_control
            .as_ref()
            .and_then(|vc| vc.processing_units.first())
    }

    /// Find a Camera Terminal by unit id.
    pub fn camera_terminal(&self, id: u8) -> Option<&CameraTerminal> {
        self.video_control
            .as_ref()
            .and_then(|vc| vc.camera_terminals.iter().find(|t| t.id == id))
    }

    /// Find a Processing Unit by unit id.
    pub fn processing_unit(&self, id: u8) -> Option<&ProcessingUnit> {
        self.video_control
            .as_ref()
            .and_then(|vc| vc.processing_units.iter().find(|u| u.id == id))
    }

    /// Find an Extension Unit by unit id.
    pub fn extension_unit(&self, id: u8) -> Option<&ExtensionUnit> {
        self.video_control
            .as_ref()
            .and_then(|vc| vc.extension_units.iter().find(|u| u.id == id))
    }

    /// Find an Output Terminal by unit id.
    pub fn output_terminal(&self, id: u8) -> Option<&OutputTerminal> {
        self.video_control
            .as_ref()
            .and_then(|vc| vc.output_terminals.iter().find(|t| t.id == id))
    }

    /// All format descriptors across the streaming interface.
    pub fn formats(&self) -> &[FormatDescriptor] {
        self.video_streaming
            .as_ref()
            .map(|vs| vs.formats.as_slice())
            .unwrap_or(&[])
    }

    /// Flattened list of every format/frame combination.
    pub fn frame_infos(&self) -> Vec<FrameInfo> {
        self.video_streaming
            .as_ref()
            .map(|vs| vs.frame_infos())
            .unwrap_or_default()
    }
}

impl VideoStreaming {
    /// All format descriptors.
    pub fn formats(&self) -> &[FormatDescriptor] {
        &self.formats
    }

    /// Iterate over every `(format, frame)` pair.
    pub fn frames(&self) -> impl Iterator<Item = (&FormatDescriptor, &FrameDescriptor)> + '_ {
        self.formats
            .iter()
            .flat_map(|f| f.frames.iter().map(move |fr| (f, fr)))
    }

    /// Alternate settings that carry an endpoint (nonzero bandwidth), in order.
    pub fn active_streaming_alts(&self) -> impl Iterator<Item = &StreamingAlt> + '_ {
        self.streaming_alts.iter().filter(|a| a.is_active())
    }

    /// Flattened format/frame information for this interface.
    pub fn frame_infos(&self) -> Vec<FrameInfo> {
        let mut out = Vec::new();
        for f in &self.formats {
            for fr in &f.frames {
                out.push(FrameInfo {
                    format_index: f.format_index,
                    format: f.kind,
                    frame_index: fr.frame_index,
                    width: fr.width,
                    height: fr.height,
                    max_frame_buffer: fr.max_frame_buffer,
                    default_interval: fr.default_interval,
                    default_fps: fr.default_fps(),
                    intervals: fr.intervals.clone(),
                    fps: fr.fps(),
                });
            }
        }
        out
    }
}

fn parse_vc_cs(vc: &mut VideoControl, d: &[u8]) {
    match d[2] {
        VC_HEADER => {
            if d.len() < 12 {
                return;
            }
            vc.bcd_uvc = u16_at(d, 3).unwrap_or(0);
            vc.header_total_length = u16_at(d, 5);
            vc.clock_frequency = u32_at(d, 7).unwrap_or(0);
            let n = d[11] as usize;
            let end = (12 + n).min(d.len());
            vc.in_collection = d[12..end].to_vec();
        }
        VC_INPUT_TERMINAL => {
            if d.len() < 8 {
                return;
            }
            let id = d[3];
            let terminal_type = u16_at(d, 4).unwrap_or(0);
            let assoc_terminal = d[6];
            let i_terminal = d[7];
            if terminal_type != ITT_CAMERA {
                // Non-camera input terminals (e.g. composite/tuner) are not
                // modelled; skip gracefully.
                return;
            }
            if d.len() < 15 {
                // Camera terminal is truncated; record what we can.
                vc.camera_terminals.push(CameraTerminal {
                    id,
                    terminal_type,
                    assoc_terminal,
                    i_terminal,
                    focal_length_min: None,
                    focal_length_max: None,
                    ocular_focal_length: None,
                    bm_controls: Vec::new(),
                    control_size: 0,
                });
                return;
            }
            let control_size = d[14];
            let end = (15 + control_size as usize).min(d.len());
            let bm_controls = d[15..end].to_vec();
            vc.camera_terminals.push(CameraTerminal {
                id,
                terminal_type,
                assoc_terminal,
                i_terminal,
                focal_length_min: u16_at(d, 8),
                focal_length_max: u16_at(d, 10),
                ocular_focal_length: u16_at(d, 12),
                bm_controls,
                control_size,
            });
        }
        VC_OUTPUT_TERMINAL => {
            if d.len() < 9 {
                return;
            }
            vc.output_terminals.push(OutputTerminal {
                id: d[3],
                terminal_type: u16_at(d, 4).unwrap_or(0),
                assoc_terminal: d[6],
                i_terminal: d[7],
                source_id: d[8],
            });
        }
        VC_PROCESSING_UNIT => {
            if d.len() < 10 {
                return;
            }
            let control_size = d[7];
            let end = (8 + control_size as usize).min(d.len());
            vc.processing_units.push(ProcessingUnit {
                id: d[3],
                source_id: d[4],
                max_multiplier: u16_at(d, 5).unwrap_or(0),
                control_size,
                bm_controls: d[8..end].to_vec(),
            });
        }
        VC_EXTENSION_UNIT => {
            // Need at least bUnitID + 16-byte GUID; later fields are optional
            // so truncated descriptors are tolerated as raw facts.
            if d.len() < 20 {
                return;
            }
            let mut guid = [0u8; 16];
            guid.copy_from_slice(&d[4..20]);
            let num_controls = d.get(20).copied().unwrap_or(0);
            let num_pins = d.get(21).copied().unwrap_or(0) as usize;
            let pins_end = (22 + num_pins).min(d.len());
            let source_ids = if 22 <= d.len() {
                d[22..pins_end].to_vec()
            } else {
                Vec::new()
            };
            let mut pos = 22 + num_pins;
            let (control_size, bm_controls) = if pos < d.len() {
                let cs = d[pos];
                pos += 1;
                let end = (pos + cs as usize).min(d.len());
                (cs, d[pos..end].to_vec())
            } else {
                (0, Vec::new())
            };
            vc.extension_units.push(ExtensionUnit {
                id: d[3],
                guid,
                num_controls,
                source_ids,
                control_size,
                bm_controls,
            });
        }
        // Selector units and encoding units are not modelled.
        _ => {}
    }
}

fn parse_vs_cs(vs: &mut VideoStreaming, d: &[u8]) {
    match d[2] {
        VS_INPUT_HEADER => {
            if d.len() < 13 {
                return;
            }
            let control_size = d[12];
            let end = (13 + control_size as usize).min(d.len());
            vs.header = Some(VsHeader {
                num_formats: d[3],
                total_length: u16_at(d, 4).unwrap_or(0),
                endpoint_address: d[6],
                info: d[7],
                terminal_link: d[8],
                still_capture_method: d[9],
                trigger_support: d[10],
                trigger_usage: d[11],
                control_size,
                controls: d[13..end].to_vec(),
            });
        }
        VS_OUTPUT_HEADER => {
            // Output header has a different layout and is not used for capture.
        }
        VS_STILL_IMAGE_FRAME => {
            if d.len() < 5 {
                return;
            }
            let endpoint_address = d[3];
            let n = d[4] as usize;
            let mut patterns = Vec::new();
            for i in 0..n {
                let off = 5 + i * 4;
                let (Some(w), Some(h)) = (u16_at(d, off), u16_at(d, off + 2)) else {
                    break;
                };
                patterns.push((w, h));
            }
            let comp_off = 5 + n * 4;
            let compression_patterns = if comp_off < d.len() {
                let cn = d[comp_off] as usize;
                let end = (comp_off + 1 + cn).min(d.len());
                d[comp_off + 1..end].to_vec()
            } else {
                Vec::new()
            };
            vs.still_image = Some(StillImageDescriptor {
                endpoint_address,
                patterns,
                compression_patterns,
            });
        }
        VS_FORMAT_UNCOMPRESSED => {
            if d.len() < 11 {
                return;
            }
            let fourcc = [d[5], d[6], d[7], d[8]];
            vs.formats.push(FormatDescriptor {
                format_index: d[3],
                kind: FormatKind::Uncompressed {
                    fourcc,
                    bits_per_pixel: d[9],
                },
                num_frame_descriptors: d[4],
                default_frame_index: d[10],
                frames: Vec::new(),
            });
        }
        VS_FORMAT_MJPEG => {
            if d.len() < 6 {
                return;
            }
            vs.formats.push(FormatDescriptor {
                format_index: d[3],
                kind: FormatKind::Mjpeg,
                num_frame_descriptors: d[4],
                default_frame_index: d[5],
                frames: Vec::new(),
            });
        }
        VS_FORMAT_FRAME_BASED => {
            if d.len() < 22 {
                return;
            }
            let mut guid = [0u8; 16];
            guid.copy_from_slice(&d[5..21]);
            vs.formats.push(FormatDescriptor {
                format_index: d[3],
                kind: FormatKind::FrameBased {
                    guid,
                    bits_per_pixel: d[21],
                },
                num_frame_descriptors: d[4],
                default_frame_index: d.get(22).copied().unwrap_or(0),
                frames: Vec::new(),
            });
        }
        VS_FORMAT_H264 => {
            if d.len() < 6 {
                return;
            }
            vs.formats.push(FormatDescriptor {
                format_index: d[3],
                kind: FormatKind::H264,
                num_frame_descriptors: d[4],
                default_frame_index: d[5],
                frames: Vec::new(),
            });
        }
        VS_FORMAT_STREAM_BASED => {
            if d.len() < 5 {
                return;
            }
            vs.formats.push(FormatDescriptor {
                format_index: d[3],
                kind: FormatKind::Other(VS_FORMAT_STREAM_BASED),
                num_frame_descriptors: d[4],
                default_frame_index: 0,
                frames: Vec::new(),
            });
        }
        VS_FRAME_UNCOMPRESSED | VS_FRAME_MJPEG | VS_FRAME_FRAME_BASED | VS_FRAME_H264 => {
            if let Some(frame) = parse_frame(d, d[2]) {
                if let Some(format) = vs.formats.last_mut() {
                    format.frames.push(frame);
                }
            }
        }
        _ => {
            // Unknown VS class-specific descriptor: ignore gracefully.
        }
    }
}

fn parse_frame(d: &[u8], subtype: u8) -> Option<FrameDescriptor> {
    if d.len() < 26 {
        return None;
    }
    // (max_frame_buffer offset, default interval offset, num intervals offset,
    //  intervals data offset)
    let (max_fb_off, def_off, num_off, data_off): (Option<usize>, usize, usize, usize) =
        match subtype {
            VS_FRAME_UNCOMPRESSED | VS_FRAME_MJPEG => (Some(17), 21, 25, 26),
            VS_FRAME_FRAME_BASED | VS_FRAME_H264 => (None, 17, 21, 26),
            _ => return None,
        };

    let frame_index = d[3];
    let capabilities = d[4];
    let width = u16_at(d, 5)?;
    let height = u16_at(d, 7)?;
    let min_bit_rate = u32_at(d, 9)?;
    let max_bit_rate = u32_at(d, 13)?;
    let max_frame_buffer = max_fb_off.and_then(|off| u32_at(d, off)).unwrap_or(0);
    let default_interval = u32_at(d, def_off)?;
    let num_intervals = d.get(num_off).copied().unwrap_or(0) as usize;

    let intervals = if num_intervals == 0 {
        // Continuous range: min, max, step.
        if d.len() >= data_off + 12 {
            FrameIntervals::Continuous {
                min: u32_at(d, data_off)?,
                max: u32_at(d, data_off + 4)?,
                step: u32_at(d, data_off + 8)?,
            }
        } else {
            FrameIntervals::Discrete(Vec::new())
        }
    } else {
        let mut values = Vec::with_capacity(num_intervals.min(64));
        for i in 0..num_intervals.min(64) {
            let off = data_off + i * 4;
            match u32_at(d, off) {
                Some(v) => values.push(v),
                None => break,
            }
        }
        FrameIntervals::Discrete(values)
    };

    Some(FrameDescriptor {
        frame_index,
        capabilities,
        width,
        height,
        min_bit_rate,
        max_bit_rate,
        max_frame_buffer,
        default_interval,
        intervals,
    })
}
