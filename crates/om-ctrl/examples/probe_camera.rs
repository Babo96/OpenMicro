//! Probe the connected UVC camera: print the descriptor summary, discover
//! hardware controls with ranges/current values, and optionally read or write
//! one control (with read-back verification).
//!
//! Run with:
//! ```text
//! cargo run -p om-ctrl --example probe_camera
//! cargo run -p om-ctrl --example probe_camera -- --read brightness
//! cargo run -p om-ctrl --example probe_camera -- --set brightness 40
//! cargo run -p om-ctrl --example probe_camera -- --vid 0ac8 --pid 3420
//! ```
//!
//! The transport opens the camera with libusb without claiming interfaces and
//! sends UVC class requests on endpoint 0, so it works while another
//! application streams the camera.

use std::process::ExitCode;

use om_core::controls::{ControlKind, ControlValue};
use om_ctrl::{DeviceSelector, UvcControlTransport};
use om_uvc::UvcConfig;

const HELP: &str = "\
Usage: probe_camera [OPTIONS]

Options:
  --vid <hex>        USB vendor id (hex, e.g. 0ac8). With no --vid/--pid the
                     default camera 0ac8:3420 is opened.
  --pid <hex>        USB product id (hex, e.g. 3420)
  --interface <n>    Override the VideoControl interface number
  --timeout <ms>     Control transfer timeout in milliseconds (default 500)
  --read <id>        Read a probed control and print its value
  --set <id> <val>   Set a probed control (integer or true/false) and verify
                     it by reading back
  -h, --help         Show this help

Examples:
  probe_camera
  probe_camera --read brightness
  probe_camera --set brightness 40
  probe_camera --set focus_auto false
  probe_camera --vid 0ac8 --pid 3420 --timeout 1000
";

struct Args {
    vid: Option<u16>,
    pid: Option<u16>,
    interface: Option<u8>,
    timeout_ms: u64,
    read: Option<String>,
    set: Option<(String, String)>,
    help: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            vid: None,
            pid: None,
            interface: None,
            timeout_ms: om_ctrl::DEFAULT_TIMEOUT_MS,
            read: None,
            set: None,
            help: false,
        }
    }
}

fn parse_hex_u16(raw: &str) -> Result<u16, String> {
    let s = raw.trim();
    let s = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u16::from_str_radix(s, 16).map_err(|_| format!("invalid hex value '{raw}'"))
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut next = |flag: &str| -> Result<String, String> {
            it.next().ok_or_else(|| format!("{flag} requires a value"))
        };
        match arg.as_str() {
            "-h" | "--help" => args.help = true,
            "--vid" => args.vid = Some(parse_hex_u16(&next("--vid")?)?),
            "--pid" => args.pid = Some(parse_hex_u16(&next("--pid")?)?),
            "--interface" => {
                let v = next("--interface")?;
                args.interface = Some(
                    v.parse::<u8>()
                        .map_err(|_| format!("invalid interface number '{v}'"))?,
                );
            }
            "--timeout" => {
                let v = next("--timeout")?;
                args.timeout_ms = v
                    .parse::<u64>()
                    .map_err(|_| format!("invalid timeout '{v}'"))?;
            }
            "--read" => args.read = Some(next("--read")?),
            "--set" => {
                let id = next("--set")?;
                let value = next("--set")?;
                args.set = Some((id, value));
            }
            other => {
                return Err(format!("unknown argument '{other}' (try --help)"));
            }
        }
    }
    Ok(args)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    if args.help {
        print!("{HELP}");
        return Ok(());
    }

    // Default camera when neither --vid nor --pid is supplied; otherwise match
    // exactly the ids that were given (unspecified side = any).
    let selector = if args.vid.is_some() || args.pid.is_some() {
        let mut s = DeviceSelector::any_uvc();
        s.vendor_id = args.vid;
        s.product_id = args.pid;
        s
    } else {
        DeviceSelector::default()
    };
    let selector = DeviceSelector {
        interface: args.interface,
        timeout_ms: args.timeout_ms,
        ..selector
    };

    let transport = UvcControlTransport::open(&selector)
        .map_err(|err| format!("failed to open camera: {err}"))?;

    println!("== Device ==");
    if let Some(info) = transport.device_info() {
        println!(
            "USB {:04x}:{:04x}  bcdDevice {}  bus {} address {}  speed {}",
            info.vendor_id, info.product_id, info.bcd_device, info.bus, info.address, info.speed
        );
        if let Some(m) = &info.manufacturer {
            println!("  manufacturer: {m}");
        }
        if let Some(p) = &info.product {
            println!("  product:      {p}");
        }
        if let Some(s) = &info.serial {
            println!("  serial:       {s}");
        }
        println!("  VC interface: {}", info.vc_interface);
    }

    println!("\n== UVC descriptors ==");
    match transport.config() {
        Some(cfg) => print_config(cfg),
        None => println!("configuration descriptor unavailable (probing fallback units)"),
    }

    println!("\n== Hardware controls ==");
    let controls = transport.probe_controls();
    println!("discovered {} controls:", controls.len());
    for c in &controls {
        let addr = transport
            .endpoint_for(&c.id)
            .map(|ep| {
                format!(
                    "unit {} cs 0x{:02x} len {} info 0x{:02x}",
                    ep.unit, ep.selector, ep.size, ep.info
                )
            })
            .unwrap_or_default();
        println!(
            "  {:<26} {:<24} group={:<16} current={:<6} {:<42} read={} write={} [{}]",
            c.id,
            c.label,
            c.group,
            format_value(&c.current),
            format_kind(&c.kind),
            c.readable,
            c.writable,
            addr
        );
    }

    if let Some(id) = &args.read {
        let value = transport
            .get(id)
            .map_err(|err| format!("read {id}: {err}"))?;
        println!("\nread {id} = {}", format_value(&value));
    }

    if let Some((id, raw)) = &args.set {
        let value = parse_control_value(raw)?;
        transport
            .set(id, &value)
            .map_err(|err| format!("set {id} {raw}: {err}"))?;
        let readback = transport
            .get(id)
            .map_err(|err| format!("read-back {id}: {err}"))?;
        println!(
            "\nset {id} {raw}: OK (read-back {})",
            format_value(&readback)
        );
    }

    Ok(())
}

fn parse_control_value(raw: &str) -> Result<ControlValue, String> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" => Ok(ControlValue::Bool(true)),
        "false" | "off" | "no" => Ok(ControlValue::Bool(false)),
        _ => raw
            .parse::<i64>()
            .map(ControlValue::Int)
            .map_err(|_| format!("invalid value '{raw}' (expected an integer or true/false)")),
    }
}

fn format_value(value: &ControlValue) -> String {
    match value {
        ControlValue::Int(v) => v.to_string(),
        ControlValue::Bool(b) => b.to_string(),
        ControlValue::None => "none".to_string(),
    }
}

fn format_kind(kind: &ControlKind) -> String {
    match kind {
        ControlKind::Integer {
            min,
            max,
            step,
            default,
        } => format!("int min={min} max={max} step={step} default={default}"),
        ControlKind::Boolean { default } => format!("bool default={default}"),
        ControlKind::Menu { options, default } => format!(
            "menu [{}] default={default}",
            options
                .iter()
                .map(|o| format!("{}={}", o.value, o.label))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ControlKind::Button => "button".to_string(),
    }
}

fn hex_controls(bytes: &[u8]) -> String {
    let mut s = String::from("0x");
    for b in bytes.iter().rev() {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn print_config(cfg: &UvcConfig) {
    println!(
        "configuration: {} bytes, {} interfaces",
        cfg.total_length, cfg.num_interfaces
    );
    if let Some(vc) = cfg.video_control() {
        println!(
            "VideoControl interface {}: UVC {}.{:02}, clock {} Hz",
            vc.interface_number,
            vc.bcd_uvc >> 8,
            vc.bcd_uvc & 0xff,
            vc.clock_frequency
        );
        if let Some(ep) = &vc.interrupt_endpoint {
            println!(
                "  interrupt endpoint 0x{:02x}: max packet {} B, interval {} ms",
                ep.address, ep.max_packet_size, ep.interval
            );
        }
        for ct in &vc.camera_terminals {
            println!(
                "  Camera Terminal {} (type 0x{:04x}, assoc {}, bmControls={}, advertised={:?})",
                ct.id,
                ct.terminal_type,
                ct.assoc_terminal,
                hex_controls(&ct.bm_controls),
                ct.advertised_selectors()
            );
        }
        for pu in &vc.processing_units {
            println!(
                "  Processing Unit {} (source {}, bmControls={}, max multiplier {}, advertised={:?})",
                pu.id,
                pu.source_id,
                hex_controls(&pu.bm_controls),
                pu.max_multiplier,
                pu.advertised_selectors()
            );
        }
        for xu in &vc.extension_units {
            println!(
                "  Extension Unit {} (guid {}, num_controls {}, bmControls={}, sources={:?})",
                xu.id,
                xu.guid_string(),
                xu.num_controls,
                hex_controls(&xu.bm_controls),
                xu.source_ids
            );
        }
        for ot in &vc.output_terminals {
            println!(
                "  Output Terminal {} (type 0x{:04x}, source {}, iTerminal {})",
                ot.id, ot.terminal_type, ot.source_id, ot.i_terminal
            );
        }
    }
    if let Some(vs) = cfg.video_streaming() {
        let active: Vec<_> = vs.active_streaming_alts().collect();
        let max_packet = active
            .iter()
            .filter_map(|a| a.endpoint.as_ref().map(|e| e.max_packet_size))
            .max()
            .unwrap_or(0);
        println!(
            "VideoStreaming interface {}: {} format(s), still image: {}, active alt settings: {} (max packet {} B)",
            vs.interface_number,
            vs.formats.len(),
            if vs.still_image.is_some() { "yes" } else { "no" },
            active.len(),
            max_packet
        );
        if let Some(still) = &vs.still_image {
            let sizes: Vec<String> = still
                .patterns
                .iter()
                .map(|(w, h)| format!("{w}x{h}"))
                .collect();
            println!(
                "  still image sizes: {}; compression patterns {:?}",
                sizes.join(", "),
                still.compression_patterns
            );
        }
        for fmt in vs.formats() {
            println!(
                "  Format {}: {} ({} frames, default frame {})",
                fmt.format_index,
                fmt.kind,
                fmt.frames.len(),
                fmt.default_frame_index
            );
            for fr in &fmt.frames {
                let fps: Vec<String> = fr.fps().iter().map(|f| format!("{f:.1}")).collect();
                println!(
                    "    frame {}: {}x{}  max frame buffer {} B  bitrate {}..{} bps  default interval {} ({} fps)  intervals 100ns [{}] -> fps [{}]",
                    fr.frame_index,
                    fr.width,
                    fr.height,
                    fr.max_frame_buffer,
                    fr.min_bit_rate,
                    fr.max_bit_rate,
                    fr.default_interval,
                    fr.default_fps(),
                    fr.intervals
                        .raw()
                        .iter()
                        .map(|v| v.to_string())
                        .collect::<Vec<_>>()
                        .join(", "),
                    fps.join(", ")
                );
            }
        }
        for alt in active {
            if let Some(ep) = &alt.endpoint {
                println!(
                    "  alt {}: endpoint 0x{:02x}  max packet {} B  interval {}  format {}",
                    alt.alt_setting,
                    ep.address,
                    ep.max_packet_size,
                    ep.interval,
                    alt.format_index
                        .map(|f| f.to_string())
                        .unwrap_or_else(|| "-".to_string())
                );
            }
        }
    }
}
