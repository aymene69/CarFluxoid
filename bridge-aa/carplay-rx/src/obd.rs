//! OBD-II (ELM327 / Vgate iCar Pro BLE & Classic RFCOMM) telemetry, Diesel MultiJet
//! consumption estimator, French DTC decoder, and automatic GPS+OBD trip recorder.

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

fn settings_dir() -> PathBuf {
    std::env::var_os("AA_SETTINGS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/persist/aa-settings".into())
}

fn diag_dir() -> PathBuf {
    std::env::var_os("AA_DIAG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/var/lib/carfluxoid".into())
}

fn bridge_dir() -> PathBuf {
    std::env::var_os("AA_BRIDGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/run/carfluxoid".into())
}

fn trips_dir() -> PathBuf {
    diag_dir().join("trips")
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GpsFix {
    pub lat: f64,
    pub lon: f64,
    #[serde(default)]
    pub alt_m: Option<f64>,
    #[serde(default)]
    pub speed_kmh: Option<f64>,
    #[serde(default)]
    pub bearing: Option<f64>,
    #[serde(default)]
    pub ts: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DtcCode {
    pub code: String,
    pub pending: bool,
    pub description_fr: String,
    pub severity: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BtDeviceInfo {
    pub mac: String,
    pub name: String,
    pub rssi: Option<i16>,
    pub paired: bool,
    pub connected: bool,
    pub likely_obd: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TripSample {
    pub t: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lon: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<f64>,
    pub spd: f64,
    pub rpm: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boost: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coolant: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oil: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel_lvl: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub l100: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batt: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TripSummary {
    pub id: String,
    pub started_at: u64,
    pub ended_at: u64,
    pub duration_s: u64,
    pub distance_km: f64,
    pub avg_speed_kmh: f64,
    pub max_speed_kmh: f64,
    pub max_rpm: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_boost_bar: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_coolant_c: Option<f64>,
    pub fuel_used_l: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avg_l_per_100km: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel_start_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel_end_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub best_0_50_s: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub best_0_100_s: Option<f64>,
    pub eco_score: u8,
    pub sample_count: usize,
    pub has_gps: bool,
    pub has_obd: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TripRecord {
    pub summary: TripSummary,
    pub samples: Vec<TripSample>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UdsRawEntry {
    pub did: String,
    pub label: String,
    pub hex: String,
    pub decoded: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UdsScanResult {
    pub scanned_at: u64,
    pub can_addressing: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ecu_part_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ecu_hw_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ecu_sw_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ecu_odometer_km: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oil_degradation_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oil_service_km_remaining: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oil_temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dpf_soot_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dpf_temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dpf_diff_mbar: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dpf_last_regen_km: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dpf_avg_regen_km: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dpf_regen_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dpf_regen_progress_pct: Option<f64>,
    pub injectors_mm3: Vec<Option<f64>>,
    pub raw_dids: Vec<UdsRawEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ObdLiveSnapshot {
    pub connected: bool,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapter_mac: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapter_name: Option<String>,
    pub transport: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elm_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    pub supported_pids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rpm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_kmh: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coolant_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oil_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intake_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub throttle_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map_kpa: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baro_kpa: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boost_bar: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maf_gps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rail_bar: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel_level_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel_rate_lph: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel_l_per_100km: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery_v: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ambient_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub egr_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub egr_error_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lambda: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pedal_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dpf_temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dpf_soot_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dpf_diff_kpa: Option<f64>,
    pub dpf_regen_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gear: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_hp: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub torque_nm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub g_lon: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub g_lat: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_s: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dist_since_clear_km: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warmups_since_clear: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gps: Option<GpsFix>,
    pub dtcs: Vec<DtcCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uds: Option<UdsScanResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_trip: Option<TripSummary>,
    pub debug_log: Vec<String>,
    pub updated_at: u64,
}

#[derive(Clone, Debug)]
enum ObdCommand {
    Connect(String),
    Disconnect,
    ReadDtcs,
    ClearDtcs,
    FinishTrip,
    RunUdsScan,
}

struct ObdService {
    live: Mutex<ObdLiveSnapshot>,
    devices: Mutex<Vec<BtDeviceInfo>>,
    pending_cmd: Mutex<Option<ObdCommand>>,
    sim_until: Mutex<Option<Instant>>,
}

static SERVICE: OnceLock<Arc<ObdService>> = OnceLock::new();

fn service() -> Arc<ObdService> {
    SERVICE
        .get_or_init(|| {
            let saved_mac = load_saved_mac();
            Arc::new(ObdService {
                live: Mutex::new(ObdLiveSnapshot {
                    state: if saved_mac.is_some() {
                        "connecting".into()
                    } else {
                        "disconnected".into()
                    },
                    adapter_mac: saved_mac,
                    transport: "none".into(),
                    ..Default::default()
                }),
                devices: Mutex::new(Vec::new()),
                pending_cmd: Mutex::new(None),
                sim_until: Mutex::new(None),
            })
        })
        .clone()
}

fn is_sim_active(svc: &ObdService) -> bool {
    let mut guard = svc.sim_until.lock().unwrap();
    match *guard {
        Some(until) if Instant::now() < until => true,
        Some(_) => {
            *guard = None;
            false
        }
        None => false,
    }
}

fn push_log(svc: &Arc<ObdService>, msg: impl Into<String>) {
    let text = msg.into();
    eprintln!("OBD_LOG {text}");
    let mut live = svc.live.lock().unwrap();
    live.debug_log.push(text);
    if live.debug_log.len() > 24 {
        let drop_n = live.debug_log.len() - 24;
        live.debug_log.drain(0..drop_n);
    }
}

pub fn valid_mac(raw: &str) -> Option<String> {
    let mac = raw.trim();
    if mac.len() != 17 {
        return None;
    }
    for (i, b) in mac.bytes().enumerate() {
        if i % 3 == 2 {
            if b != b':' {
                return None;
            }
        } else if !b.is_ascii_hexdigit() {
            return None;
        }
    }
    Some(mac.to_ascii_uppercase())
}

fn load_saved_mac() -> Option<String> {
    fs::read_to_string(settings_dir().join("obd-mac.txt"))
        .ok()
        .and_then(|s| valid_mac(&s))
}

fn save_mac(mac: Option<&str>) {
    let dir = settings_dir();
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("obd-mac.txt");
    match mac {
        Some(m) => {
            let _ = fs::write(path, format!("{m}\n"));
        }
        None => {
            let _ = fs::remove_file(path);
        }
    }
}

pub fn is_likely_obd_name(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    [
        "V-LINK", "VLINK", "VGATE", "ICAR", "OBD", "ELM327", "VEEPEAK", "KONNWEI", "CARISTA",
    ]
    .iter()
    .any(|kw| up.contains(kw))
}

/// Parse an ELM327 hex response for a requested Mode 01 PID (e.g. pid=0x0C -> expects "41 0C ...").
pub fn parse_mode01_bytes(raw: &str, pid: u8) -> Option<Vec<u8>> {
    let mut hex = String::with_capacity(raw.len());
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("SEARCHING")
            || trimmed.starts_with("NO DATA")
            || trimmed.starts_with("STOPPED")
            || trimmed.starts_with("UNABLE")
            || trimmed.starts_with("ERROR")
            || trimmed.starts_with('?')
        {
            continue;
        }
        // Strip ISO-TP frame index prefix like "0:" / "1:" if present.
        let body = match trimmed.split_once(':') {
            Some((prefix, rest)) if prefix.len() <= 2 && prefix.chars().all(|c| c.is_ascii_hexdigit()) => {
                rest
            }
            _ => trimmed,
        };
        for c in body.chars() {
            if c.is_ascii_hexdigit() {
                hex.push(c.to_ascii_uppercase());
            }
        }
    }
    if hex.len() < 4 || !hex.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect();
    for i in 0..bytes.len().saturating_sub(1) {
        if bytes[i] == 0x41 && bytes[i + 1] == pid {
            return Some(bytes[i + 2..].to_vec());
        }
    }
    None
}

/// Standard ISO 15031-5 byte length for Mode 01 PIDs used in CAN multi-PID batching.
pub fn mode01_pid_len(pid: u8) -> Option<usize> {
    match pid {
        0x04 | 0x05 | 0x0B | 0x0D | 0x0F | 0x11 | 0x2C | 0x2D | 0x2F | 0x30 | 0x33 | 0x46
        | 0x49 | 0x5C => Some(1),
        0x0C | 0x10 | 0x1F | 0x23 | 0x31 | 0x3C | 0x42 | 0x5E => Some(2),
        0x00 | 0x20 | 0x34 | 0x40 | 0x60 | 0x80 => Some(4),
        _ => None,
    }
}

/// Parse an ISO 15765-4 CAN multi-PID Mode 01 response (e.g. `010C0D040B1049` -> `41 0C xx xx 0D xx ...`).
pub fn parse_mode01_multi(raw: &str, requested: &[u8]) -> HashMap<u8, Vec<u8>> {
    let mut out = HashMap::new();
    let mut hex = String::with_capacity(raw.len());
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("SEARCHING")
            || trimmed.starts_with("NO DATA")
            || trimmed.starts_with("STOPPED")
            || trimmed.starts_with("UNABLE")
            || trimmed.starts_with("ERROR")
            || trimmed.starts_with('?')
        {
            continue;
        }
        // Skip standalone ISO-TP multi-frame byte-count header lines like "010" or "00E"
        if !trimmed.contains(':') && trimmed.len() <= 3 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let body = match trimmed.split_once(':') {
            Some((prefix, rest)) if prefix.len() <= 2 && prefix.chars().all(|c| c.is_ascii_hexdigit()) => {
                rest
            }
            _ => trimmed,
        };
        for c in body.chars() {
            if c.is_ascii_hexdigit() {
                hex.push(c.to_ascii_uppercase());
            }
        }
    }
    if hex.len() < 6 || !hex.len().is_multiple_of(2) {
        return out;
    }
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect();
    let Some(start) = bytes.iter().position(|&b| b == 0x41) else {
        return out;
    };
    let mut i = start + 1;
    while i < bytes.len() {
        let pid = bytes[i];
        if !requested.contains(&pid) {
            break;
        }
        let Some(len) = mode01_pid_len(pid) else {
            break;
        };
        if i + 1 + len > bytes.len() {
            break;
        }
        out.insert(pid, bytes[i + 1..i + 1 + len].to_vec());
        i += 1 + len;
    }
    out
}

/// Decode supported PIDs from a 4-byte bitmap response to 0100/0120/0140/0160.
pub fn decode_supported_pids(base: u8, data: &[u8]) -> Vec<u8> {
    if data.len() < 4 {
        return Vec::new();
    }
    let mask = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    let mut out = Vec::new();
    for bit in 0..32u32 {
        if (mask & (1u32 << (31 - bit))) != 0 {
            out.push(base + (bit as u8) + 1);
        }
    }
    out
}

/// Parse ELM327 `AT RV` battery voltage string (e.g. "14.2V" -> 14.2).
pub fn parse_at_rv(raw: &str) -> Option<f64> {
    for token in raw.split(|c: char| !c.is_ascii_digit() && c != '.') {
        if token.contains('.') {
            if let Ok(v) = token.parse::<f64>() {
                if (6.0..=18.5).contains(&v) {
                    return Some((v * 100.0).round() / 100.0);
                }
            }
        }
    }
    None
}

/// Decode ISO 15031-6 DTCs from Mode 03 (reply 0x43) or Mode 07 (reply 0x47).
pub fn parse_dtcs(raw: &str, mode_reply: u8, pending: bool) -> Vec<DtcCode> {
    let mut hex = String::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with("NO DATA") || t.starts_with("SEARCHING") {
            continue;
        }
        // Skip standalone ISO-TP multi-frame byte-count header lines like "014" or "00B"
        if !t.contains(':') && t.len() <= 3 && t.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let body = match t.split_once(':') {
            Some((prefix, rest)) if prefix.len() <= 2 && prefix.chars().all(|c| c.is_ascii_hexdigit()) => {
                rest
            }
            _ => t,
        };
        for c in body.chars() {
            if c.is_ascii_hexdigit() {
                hex.push(c.to_ascii_uppercase());
            }
        }
    }
    if hex.len() < 4 || !hex.len().is_multiple_of(2) {
        return Vec::new();
    }
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect();
    let Some(pos) = bytes.iter().position(|&b| b == mode_reply) else {
        return Vec::new();
    };
    let mut payload = &bytes[pos + 1..];
    // CAN ISO 15765-4 includes a DTC count byte right after 0x43/0x47 when payload length is odd.
    if payload.len() % 2 == 1 {
        payload = &payload[1..];
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for pair in payload.chunks_exact(2) {
        if pair[0] == 0 && pair[1] == 0 {
            continue;
        }
        let prefix = match (pair[0] >> 6) & 0x03 {
            0 => 'P',
            1 => 'C',
            2 => 'B',
            _ => 'U',
        };
        let d1 = (pair[0] >> 4) & 0x03;
        let d2 = pair[0] & 0x0F;
        let d3 = (pair[1] >> 4) & 0x0F;
        let d4 = pair[1] & 0x0F;
        let code = format!("{prefix}{d1}{d2:X}{d3:X}{d4:X}");
        if seen.insert(code.clone()) {
            let (desc, sev) = describe_dtc_fr(&code);
            out.push(DtcCode {
                code,
                pending,
                description_fr: desc.to_string(),
                severity: sev.to_string(),
            });
        }
    }
    out
}

/// Decode ISO 14229 UDS Service 19 02 (reportDTCByStatusMask) reply (59 02 <avail> [hi mid lo status]*).
pub fn parse_uds_1902(raw: &str) -> Vec<DtcCode> {
    let mut hex = String::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty()
            || t.starts_with("NO DATA")
            || t.starts_with("SEARCHING")
            || t.starts_with("STOPPED")
            || t.starts_with("UNABLE")
            || t.starts_with("ERROR")
            || t.starts_with('?')
        {
            continue;
        }
        if !t.contains(':') && t.len() <= 3 && t.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let body = match t.split_once(':') {
            Some((prefix, rest)) if prefix.len() <= 2 && prefix.chars().all(|c| c.is_ascii_hexdigit()) => {
                rest
            }
            _ => t,
        };
        for c in body.chars() {
            if c.is_ascii_hexdigit() {
                hex.push(c.to_ascii_uppercase());
            }
        }
    }
    if hex.len() < 6 || !hex.len().is_multiple_of(2) {
        return Vec::new();
    }
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect();
    let Some(pos) = bytes.windows(2).position(|w| w[0] == 0x59 && w[1] == 0x02) else {
        return Vec::new();
    };
    if pos + 3 >= bytes.len() {
        return Vec::new();
    }
    let payload = &bytes[pos + 3..];
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for rec in payload.chunks_exact(4) {
        if rec[0] == 0 && rec[1] == 0 {
            continue;
        }
        let prefix = match (rec[0] >> 6) & 0x03 {
            0 => 'P',
            1 => 'C',
            2 => 'B',
            _ => 'U',
        };
        let d1 = (rec[0] >> 4) & 0x03;
        let d2 = rec[0] & 0x0F;
        let d3 = (rec[1] >> 4) & 0x0F;
        let d4 = rec[1] & 0x0F;
        let code = format!("{prefix}{d1}{d2:X}{d3:X}{d4:X}");
        let status = rec[3];
        let confirmed = (status & 0x08) != 0;
        if seen.insert(code.clone()) {
            let (desc, sev) = describe_dtc_fr(&code);
            out.push(DtcCode {
                code,
                pending: !confirmed,
                description_fr: desc.to_string(),
                severity: sev.to_string(),
            });
        }
    }
    out
}

pub fn describe_dtc_fr(code: &str) -> (&'static str, &'static str) {
    match code {
        "P0087" => ("Pression rampe carburant (rail) trop basse", "critical"),
        "P0088" => ("Pression rampe carburant (rail) trop élevée", "critical"),
        "P0089" => ("Régulateur de pression carburant — performance", "warning"),
        "P0090" | "P0091" | "P0092" => ("Circuit électrovanne régulateur pression carburant", "warning"),
        "P0093" => ("Fuite importante circuit carburant haute pression", "critical"),
        "P0100" | "P0101" | "P0102" | "P0103" => ("Débitmètre d'air massique (MAF) — signal hors plage", "warning"),
        "P0105" | "P0106" | "P0107" | "P0108" => ("Capteur pression admission / turbo (MAP)", "warning"),
        "P0110" | "P0111" | "P0112" | "P0113" => ("Capteur température air d'admission (IAT)", "info"),
        "P0115" | "P0116" | "P0117" | "P0118" => ("Capteur température liquide de refroidissement", "warning"),
        "P0128" => ("Thermostat — température moteur trop basse", "warning"),
        "P0190" | "P0191" | "P0192" | "P0193" => ("Capteur pression rampe commune (rail diesel)", "critical"),
        "P0201" => ("Injecteur cylindre 1 — défaut circuit", "critical"),
        "P0202" => ("Injecteur cylindre 2 — défaut circuit", "critical"),
        "P0203" => ("Injecteur cylindre 3 — défaut circuit", "critical"),
        "P0204" => ("Injecteur cylindre 4 — défaut circuit", "critical"),
        "P0234" => ("Suralimentation turbo — pression excessive (overboost)", "critical"),
        "P0235" | "P0236" | "P0237" | "P0238" => ("Capteur pression turbo (Boost A)", "warning"),
        "P0299" => ("Suralimentation turbo — pression insuffisante (underboost)", "warning"),
        "P0300" => ("Ratés d'allumage / combustion détectés (aléatoires)", "critical"),
        "P0301" | "P0302" | "P0303" | "P0304" => ("Ratés de combustion sur un cylindre", "critical"),
        "P0335" | "P0336" => ("Capteur position vilebrequin (PMH)", "critical"),
        "P0340" | "P0341" => ("Capteur position arbre à cames", "critical"),
        "P0380" | "P0381" => ("Circuit bougies de préchauffage diesel", "warning"),
        "P0400" | "P0401" => ("Vanne EGR — débit insuffisant (encrassement)", "warning"),
        "P0402" => ("Vanne EGR — débit excessif (bloquée ouverte)", "warning"),
        "P0403" | "P0404" | "P0405" | "P0406" | "P0409" => ("Vanne EGR — défaut commande / position", "warning"),
        "P0420" => ("Efficacité catalyseur sous le seuil", "warning"),
        "P0480" | "P0481" => ("Circuit ventilateur de refroidissement moteur", "warning"),
        "P0500" => ("Capteur vitesse véhicule (VSS)", "warning"),
        "P0560" | "P0562" | "P0563" => ("Tension d'alimentation système / batterie anormale", "warning"),
        "P0670" | "P0671" | "P0672" | "P0673" | "P0674" => ("Bougie de préchauffage défectueuse (cylindre 1–4)", "info"),
        "P0683" => ("Communication module de préchauffage diesel", "warning"),
        "P1206" => ("Filtre à particules (FAP/DPF) Fiat — colmatage / régénération", "warning"),
        "P2002" => ("Filtre à particules (FAP/DPF) — efficacité sous le seuil", "warning"),
        "P2009" | "P2015" => ("Volets turbulence admission (Swirl) — position", "warning"),
        "P2080" | "P2084" => ("Sonde température gaz d'échappement (EGT / FAP)", "warning"),
        "P2263" => ("Performance système de suralimentation turbo", "warning"),
        "P242F" => ("Filtre à particules (FAP/DPF) — accumulation de cendres", "warning"),
        "P2452" | "P2453" | "P2454" | "P2455" => ("Capteur pression différentielle FAP/DPF", "warning"),
        "P2458" | "P2459" => ("Durée ou fréquence régénération FAP/DPF anormale", "warning"),
        "P2463" => ("Filtre à particules (FAP/DPF) — accumulation de suie critique", "critical"),
        "U0001" | "U0100" | "U0121" | "U0140" => ("Perte communication bus CAN avec un calculateur", "warning"),
        _ => match code.chars().next() {
            Some('P') => ("Défaut groupe motopropulseur (OBD2)", "warning"),
            Some('C') => ("Défaut châssis (ABS / ESP / direction)", "warning"),
            Some('B') => ("Défaut carrosserie / habitacle (BCM)", "info"),
            Some('U') => ("Défaut réseau communication CAN", "warning"),
            _ => ("Code défaut OBD2 inconnu", "info"),
        },
    }
}

/// Max torque curve (Nm) for Fiat 1.6 MultiJet 120 ch (320 Nm @ 1750-2500 rpm, 88 kW @ 3750 rpm).
fn multijet_16_max_torque_nm(rpm: f64) -> f64 {
    const CURVE: [(f64, f64); 7] = [
        (800.0, 150.0),
        (1000.0, 190.0),
        (1400.0, 285.0),
        (1750.0, 320.0),
        (2500.0, 320.0),
        (3750.0, 224.0),
        (4500.0, 160.0),
    ];
    if rpm <= CURVE[0].0 {
        return CURVE[0].1;
    }
    for w in CURVE.windows(2) {
        if rpm <= w[1].0 {
            let t = (rpm - w[0].0) / (w[1].0 - w[0].0);
            return w[0].1 + t * (w[1].1 - w[0].1);
        }
    }
    CURVE[CURVE.len() - 1].1
}

/// Estimate Diesel MultiJet fuel rate (L/h) + source label matching Fiat Tipo 1.6 MultiJet trip computer:
/// 1) Direct ECU PID 0x5E (L/h) or Euro 6b PID 0x9D (g/s),
/// 2) Exact Bosch EDC17C69 UDS `22 18 D0` Total Injection (`mm³/stroke` x RPM x 0.00012 — identical to car cluster!),
/// 3) Euro 6b Standard OBD-II Torque PIDs (`01 62` Actual Engine % Torque x `01 63` Reference Torque Nm),
/// 4) Calibrated Bosch EDC17 fallback using auto-zeroed pedal + boost + load (NEVER using saturated PID 0x34 lambda=2.0!).
#[allow(clippy::too_many_arguments)]
pub fn estimate_diesel_fuel_lph_with_source(
    direct_fuel_rate_lph: Option<f64>,
    uds_inj_mm3_per_stroke: Option<f64>,
    actual_torque_pct: Option<f64>,
    ref_torque_nm: Option<f64>,
    maf_gps: Option<f64>,
    load_pct: Option<f64>,
    rpm: Option<f64>,
    speed_kmh: Option<f64>,
    pedal_norm_pct: Option<f64>,
    boost_bar: Option<f64>,
) -> (Option<f64>, &'static str) {
    // Tier 1: Direct ECU fuel flow (PID 015E / 019D)
    if let Some(rate) = direct_fuel_rate_lph {
        if (0.0..=35.0).contains(&rate) {
            return (Some((rate * 100.0).round() / 100.0), "ECU Direct");
        }
    }
    // Engine stopped / Start&Stop -> zero fuel.
    let r_val = rpm.unwrap_or(0.0);
    if rpm.is_some() && r_val < 350.0 {
        return (Some(0.0), "Arrêt");
    }

    // Tier 2: Exact Bosch EDC17C69 Total Injection (UDS 22 18 D0 / 22 18 CE) in mm³/stroke!
    // 4-cyl 4-stroke = 2 injections per crankshaft rev -> 120 * rpm injections/hour / 1,000,000 mm³/L.
    if let (Some(mm3), Some(r)) = (uds_inj_mm3_per_stroke, rpm) {
        if (0.0..=120.0).contains(&mm3) {
            let lph = (mm3 * r * 0.00012).clamp(0.0, 32.0);
            return (Some((lph * 100.0).round() / 100.0), "EDC17 2218D0");
        }
    }

    let spd = speed_kmh.unwrap_or(0.0);

    // Tier 3: Euro 6b Standard OBD-II Actual Engine % Torque (PID 01 62) + Reference Torque (01 63)
    // Calibrated for Fiat 1.6 MultiJet Bosch EDC17C69 (0162 reports gross torque including ~4% internal friction).
    if let (Some(tq_pct), Some(r)) = (actual_torque_pct, rpm) {
        // Negative/zero actual torque while rolling in gear = real engine braking overrun fuel-cut!
        if tq_pct <= 0.5 && spd >= 6.0 && r >= 1000.0 {
            return (Some(0.0), "Couple 0162");
        }
        if spd < 2.0 && pedal_norm_pct.unwrap_or(0.0) <= 2.5 {
            let idle = (0.45 * (r / 820.0).clamp(0.8, 1.5) * 100.0).round() / 100.0;
            return (Some(idle), "Couple 0162");
        }
        let ref_nm = ref_torque_nm.filter(|&v| (100.0..=1000.0).contains(&v)).unwrap_or(320.0);
        let eff_tq_pct = (tq_pct - 4.0).max(0.0);
        let tq_nm = (eff_tq_pct / 100.0) * ref_nm;
        let p_kw = tq_nm * r / 9549.3;
        let base_lph = 0.36 * (r / 820.0).clamp(0.75, 1.35);
        let lph = (base_lph + p_kw * 0.205).clamp(0.0, 28.0);
        return (Some((lph * 100.0).round() / 100.0), "Couple 0162");
    }

    // Bosch EDC17C69 overrun / deceleration fuel cut:
    // - Definite fuel cut when ECU load drops <= 15% while rolling in gear
    // - Foot off pedal (<= 2%) ONLY means fuel cut if the engine is NOT pulling under Cruise Control
    //   (under Cruise Control, pedal=0% while load > 24% and/or boost > 0.12 bar!).
    let pedal_off = pedal_norm_pct.is_some_and(|p| p <= 2.0);
    let load_cut = load_pct.is_some_and(|l| l <= 15.0);
    let no_load = load_pct.map_or(true, |l| l <= 24.0);
    let no_boost = boost_bar.map_or(true, |b| b <= 0.12);
    if spd >= 8.0 && r_val >= 1050.0 && (load_cut || (pedal_off && no_load && no_boost)) {
        return (Some(0.0), "Coupure décél.");
    }

    // Idle standstill check: real 1.6 MultiJet idle is ~0.45 L/h (never 1.7 L/h!)
    if rpm.is_some() && spd < 2.0 && pedal_norm_pct.unwrap_or(0.0) <= 2.5 {
        let idle = (0.45 * (r_val / 820.0).clamp(0.8, 1.5) * 100.0).round() / 100.0;
        return (Some(idle), "MultiJet Est");
    }

    const DIESEL_DENSITY_KG_L: f64 = 0.835;
    const MULTIJET_BSFC_L_PER_KWH: f64 = 0.210;

    // Tier 4: Bosch EDC17C69 calibrated fallback matching Fiat Tipo 1.6 MultiJet 120 cluster:
    // - Accounts for EDC17 ~32% idle/cruise air-load baseline & VGT pre-spool boost
    // - Detects Cruise Control (foot off pedal while load > 24% or boost > 0.12 bar) and estimates
    //   demand purely from ECU load + turbo boost so cruise never drops to 0 L/100!
    if let Some(r) = rpm {
        let cruise_active = spd >= 8.0 && pedal_off && (!no_load || !no_boost);
        let load_eff = load_pct
            .map(|l| ((l.clamp(0.0, 100.0) - 32.0) / 68.0).clamp(0.0, 1.0));
        let cruise_load_eff = load_pct
            .map(|l| ((l.clamp(0.0, 100.0) - 24.0) / 76.0).clamp(0.0, 1.0));
        let pedal_eff = if cruise_active {
            None
        } else {
            pedal_norm_pct.map(|p| (p.clamp(0.0, 100.0) / 100.0).powf(1.25))
        };
        let boost_eff = boost_bar.map(|b| ((b - 0.06).max(0.0) / 1.45).clamp(0.0, 1.0));

        // Load + boost demand independent of foot pedal (used directly under Cruise Control,
        // and as a floor if driver lightly rests foot on pedal while Cruise Control is pulling).
        let lb_demand = match (cruise_load_eff, boost_eff) {
            (Some(le), Some(be)) => Some((le * 0.55 + be * 0.45) * 0.72),
            (Some(le), None) => Some(le * 0.62),
            (None, Some(be)) => Some(be * 0.85),
            (None, None) => None,
        };

        let demand = match (pedal_eff, load_eff, boost_eff) {
            (Some(pe), Some(le), Some(be)) => {
                let blended = pe * 0.50 + le * 0.26 + be * 0.24;
                blended.max(lb_demand.unwrap_or(0.0) * 0.88)
            }
            (Some(pe), Some(le), None) => {
                let blended = pe * 0.58 + le * 0.42;
                blended.max(lb_demand.unwrap_or(0.0) * 0.88)
            }
            (Some(pe), None, Some(be)) => {
                let blended = pe * 0.65 + be * 0.35;
                blended.max(lb_demand.unwrap_or(0.0) * 0.88)
            }
            (None, _, _) => lb_demand.unwrap_or(0.06),
            (Some(pe), None, None) => pe,
        };
        let base_lph = 0.42 * (r / 820.0).clamp(0.75, 1.40);
        let p_kw = multijet_16_max_torque_nm(r) * demand * r / 9549.3;
        let mut lph = base_lph + p_kw * MULTIJET_BSFC_L_PER_KWH;
        // Physical diesel smoke-limit cap from real MAF
        if let Some(maf) = maf_gps.filter(|&m| m > 1.0) {
            let max_air_lph = (maf / 16.0) * 3.6 / DIESEL_DENSITY_KG_L;
            lph = lph.min(max_air_lph);
        }
        let src = if cruise_active { "Régulateur" } else { "MultiJet Est" };
        return (Some((lph.clamp(0.0, 28.0) * 100.0).round() / 100.0), src);
    }

    (None, "—")
}

#[allow(dead_code, clippy::too_many_arguments)]
pub fn estimate_diesel_fuel_lph(
    direct_fuel_rate_lph: Option<f64>,
    maf_gps: Option<f64>,
    _lambda: Option<f64>,
    load_pct: Option<f64>,
    _map_kpa: Option<f64>,
    rpm: Option<f64>,
    _intake_c: Option<f64>,
    speed_kmh: Option<f64>,
    pedal_pct: Option<f64>,
) -> Option<f64> {
    estimate_diesel_fuel_lph_with_source(
        direct_fuel_rate_lph,
        None,
        None,
        None,
        maf_gps,
        load_pct,
        rpm,
        speed_kmh,
        pedal_pct,
        None,
    )
    .0
}

fn estimate_gear(speed_kmh: f64, rpm: f64) -> String {
    if speed_kmh < 2.5 || rpm < 600.0 {
        return "N".into();
    }
    let ratio = speed_kmh / (rpm / 1000.0);
    if ratio < 11.5 {
        "1".into()
    } else if ratio < 19.5 {
        "2".into()
    } else if ratio < 28.5 {
        "3".into()
    } else if ratio < 38.5 {
        "4".into()
    } else if ratio < 49.5 {
        "5".into()
    } else {
        "6".into()
    }
}

fn estimate_diesel_power_torque(fuel_lph: Option<f64>, rpm: Option<f64>) -> (Option<f64>, Option<f64>) {
    let Some(lph) = fuel_lph else {
        return (None, None);
    };
    // Diesel LHV ~9.96 kWh/L * ~36% effective thermal efficiency -> ~3.58 kW per L/h.
    let kw = (lph * 3.58).clamp(0.0, 125.0);
    let hp = (kw * 1.3596).round();
    let torque = rpm
        .filter(|&r| r >= 700.0)
        .map(|r| ((kw * 9549.3) / r).clamp(0.0, 420.0).round());
    (Some(hp), torque)
}

pub fn parse_uds_22(raw: &str, hi: u8, lo: u8) -> Option<Vec<u8>> {
    let mut hex = String::with_capacity(raw.len());
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty()
            || t.starts_with("SEARCHING")
            || t.starts_with("NO DATA")
            || t.starts_with("STOPPED")
            || t.starts_with("UNABLE")
            || t.starts_with("ERROR")
            || t.starts_with('?')
        {
            continue;
        }
        // Skip standalone ISO-TP multi-frame byte-count header lines like "014" or "00B"
        if !t.contains(':') && t.len() <= 3 && t.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let body = match t.split_once(':') {
            Some((prefix, rest)) if prefix.len() <= 2 && prefix.chars().all(|c| c.is_ascii_hexdigit()) => {
                rest
            }
            _ => t,
        };
        for c in body.chars() {
            if c.is_ascii_hexdigit() {
                hex.push(c.to_ascii_uppercase());
            }
        }
    }
    if hex.len() < 6 || !hex.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for pair in hex.as_bytes().chunks_exact(2) {
        let s = std::str::from_utf8(pair).ok()?;
        bytes.push(u8::from_str_radix(s, 16).ok()?);
    }
    for i in 0..bytes.len().saturating_sub(2) {
        if bytes[i] == 0x62 && bytes[i + 1] == hi && bytes[i + 2] == lo {
            return Some(bytes[i + 3..].to_vec());
        }
    }
    None
}

pub fn parse_vin(raw: &str) -> Option<String> {
    let mut hex = String::with_capacity(raw.len());
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty()
            || t.starts_with("SEARCHING")
            || t.starts_with("NO DATA")
            || t.starts_with("ERROR")
            || t.starts_with('?')
        {
            continue;
        }
        // Skip ISO-TP length header line like "014"
        if t.len() <= 3 && t.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        // Skip standalone ISO-TP multi-frame byte-count header lines like "014" or "00B"
        if !t.contains(':') && t.len() <= 3 && t.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let body = match t.split_once(':') {
            Some((prefix, rest)) if prefix.len() <= 2 && prefix.chars().all(|c| c.is_ascii_hexdigit()) => {
                rest
            }
            _ => t,
        };
        for c in body.chars() {
            if c.is_ascii_hexdigit() {
                hex.push(c.to_ascii_uppercase());
            }
        }
    }
    if hex.len() < 12 || !hex.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for pair in hex.as_bytes().chunks_exact(2) {
        let s = std::str::from_utf8(pair).ok()?;
        bytes.push(u8::from_str_radix(s, 16).ok()?);
    }
    let start = (0..bytes.len().saturating_sub(2))
        .find(|&i| bytes[i] == 0x49 && bytes[i + 1] == 0x02)?;
    let mut payload = &bytes[start + 2..];
    if !payload.is_empty() && payload[0] <= 5 {
        payload = &payload[1..];
    }
    let vin: String = payload
        .iter()
        .copied()
        .filter(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        .map(char::from)
        .take(17)
        .collect();
    if vin.len() == 17 {
        Some(vin)
    } else {
        None
    }
}

fn haversine_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const R: f64 = 6371.0;
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlon / 2.0).sin().powi(2);
    2.0 * R * a.sqrt().atan2((1.0 - a).sqrt())
}

#[derive(Deserialize)]
struct CarGyro {
    x_e3: i32,
    y_e3: i32,
    z_e3: i32,
}

#[cfg(target_os = "linux")]
fn read_car_gyro() -> Option<CarGyro> {
    let path = bridge_dir().join("video.sock.gyro.json");
    let meta = fs::metadata(&path).ok()?;
    if let Ok(modified) = meta.modified() {
        if let Ok(age) = modified.elapsed() {
            if age > Duration::from_millis(1500) {
                return None;
            }
        }
    }
    let text = fs::read_to_string(&path).ok()?;
    let g: CarGyro = serde_json::from_str(&text).ok()?;
    if g.x_e3 == 0 && g.y_e3 == 0 && g.z_e3 == 0 {
        return None;
    }
    Some(g)
}

fn read_car_gps() -> Option<GpsFix> {
    let path = bridge_dir().join("video.sock.gps.json");
    let meta = fs::metadata(&path).ok()?;
    if let Ok(modified) = meta.modified() {
        if let Ok(age) = modified.elapsed() {
            if age > Duration::from_secs(12) {
                return None;
            }
        }
    }
    let text = fs::read_to_string(&path).ok()?;
    let fix: GpsFix = serde_json::from_str(&text).ok()?;
    if fix.lat == 0.0 && fix.lon == 0.0 {
        return None;
    }
    Some(fix)
}

fn write_dashboard_obd_snapshot(live: &ObdLiveSnapshot) {
    let dir = bridge_dir();
    if !dir.is_dir() {
        return;
    }
    let tmp = dir.join("obd.json.tmp");
    let dst = dir.join("obd.json");
    if let Ok(json) = serde_json::to_string(live) {
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, &dst);
        }
    }
}

struct ActiveTrip {
    id: String,
    started_at: u64,
    started_instant: Instant,
    last_active_at: Instant,
    last_sample_at: Instant,
    last_checkpoint_at: Instant,
    was_running: bool,
    samples: Vec<TripSample>,
    distance_km: f64,
    fuel_used_l: f64,
    max_speed_kmh: f64,
    max_rpm: f64,
    max_boost_bar: Option<f64>,
    max_coolant_c: Option<f64>,
    fuel_start_pct: Option<f64>,
    fuel_end_pct: Option<f64>,
    accel_armed: bool,
    accel_start: Option<Instant>,
    best_0_50_s: Option<f64>,
    best_0_100_s: Option<f64>,
    harsh_events: u32,
    last_speed_kmh: f64,
    last_gps: Option<(f64, f64)>,
    last_runtime_s: Option<u32>,
    has_gps: bool,
    has_obd: bool,
}

impl ActiveTrip {
    fn start(now: u64, live: &ObdLiveSnapshot) -> Self {
        let now_i = Instant::now();
        // Guarantee a unique trip ID even if clock hasn't synced yet after reboot.
        let dir = trips_dir();
        let mut ts = now;
        while dir.join(format!("trip-{ts}.json")).exists() {
            ts = ts.saturating_add(1);
        }
        Self {
            id: format!("trip-{ts}"),
            started_at: ts,
            started_instant: now_i,
            last_active_at: now_i,
            last_sample_at: now_i - Duration::from_secs(2),
            last_checkpoint_at: now_i,
            was_running: true,
            samples: Vec::with_capacity(512),
            distance_km: 0.0,
            fuel_used_l: 0.0,
            max_speed_kmh: 0.0,
            max_rpm: 0.0,
            max_boost_bar: None,
            max_coolant_c: None,
            fuel_start_pct: live.fuel_level_pct,
            fuel_end_pct: live.fuel_level_pct,
            accel_armed: true,
            accel_start: None,
            best_0_50_s: None,
            best_0_100_s: None,
            harsh_events: 0,
            last_speed_kmh: 0.0,
            last_gps: live.gps.as_ref().map(|g| (g.lat, g.lon)),
            last_runtime_s: live.runtime_s,
            has_gps: live.gps.is_some(),
            has_obd: live.connected,
        }
    }

    /// If the trip began before the Pi clock was synced (1970 epoch), rebase its start
    /// timestamp and file ID once real UTC time arrives from GPS or the iPhone app.
    fn rebase_clock_if_needed(&mut self) {
        let now = now_unix_secs();
        if self.started_at < 1_700_000_000 && now >= 1_700_000_000 {
            let old_path = trips_dir().join(format!("{}.json", self.id));
            let real_start = now.saturating_sub(self.started_instant.elapsed().as_secs());
            self.started_at = real_start;
            self.id = format!("trip-{real_start}");
            let _ = fs::remove_file(old_path);
            self.save();
        }
    }

    fn ingest(&mut self, live: &ObdLiveSnapshot) {
        let now_i = Instant::now();
        let dt_s = now_i
            .saturating_duration_since(self.last_sample_at)
            .as_secs_f64()
            .clamp(0.1, 5.0);
        let spd = if live.connected {
            live.speed_kmh
                .or_else(|| live.gps.as_ref().and_then(|g| g.speed_kmh))
        } else {
            live.gps.as_ref().and_then(|g| g.speed_kmh)
        }
        .unwrap_or(0.0)
        .max(0.0);
        let rpm = if live.connected {
            live.rpm.unwrap_or(0.0).max(0.0)
        } else {
            0.0
        };

        // 0-50 & 0-100 km/h automatic launch detector.
        if spd <= 2.0 {
            self.accel_armed = true;
            self.accel_start = None;
        } else if self.accel_armed && self.accel_start.is_none() && spd > 3.0 {
            self.accel_start = Some(now_i);
        } else if let Some(t0) = self.accel_start {
            let elapsed = now_i.saturating_duration_since(t0).as_secs_f64();
            if elapsed > 25.0 {
                self.accel_start = None;
                self.accel_armed = false;
            } else {
                if spd >= 50.0 && self.best_0_50_s.is_none_or(|b| elapsed < b) && elapsed >= 1.5 {
                    self.best_0_50_s = Some((elapsed * 100.0).round() / 100.0);
                }
                if spd >= 100.0 {
                    if self.best_0_100_s.is_none_or(|b| elapsed < b) && elapsed >= 4.0 {
                        self.best_0_100_s = Some((elapsed * 100.0).round() / 100.0);
                    }
                    self.accel_start = None;
                    self.accel_armed = false;
                }
            }
        }

        if dt_s < 0.95 {
            return;
        }
        self.last_sample_at = now_i;

        if spd >= 2.0 || rpm >= 450.0 {
            self.last_active_at = now_i;
        }
        if live.connected {
            self.has_obd = true;
        }
        // Integrate distance from OBD speed (or GPS Haversine fallback).
        if live.speed_kmh.is_some() {
            self.distance_km += spd * (dt_s / 3600.0);
        } else if let Some(g) = &live.gps {
            if let Some((plat, plon)) = self.last_gps {
                let d = haversine_km(plat, plon, g.lat, g.lon);
                if d < 0.5 {
                    self.distance_km += d;
                }
            }
            self.last_gps = Some((g.lat, g.lon));
        }
        if let Some(g) = &live.gps {
            self.has_gps = true;
            self.last_gps = Some((g.lat, g.lon));
        }
        if live.connected && rpm >= 350.0 {
            if let Some(lph) = live.fuel_rate_lph {
                self.fuel_used_l += lph.clamp(0.0, 30.0) * (dt_s / 3600.0);
            }
        }
        if spd > self.max_speed_kmh {
            self.max_speed_kmh = spd;
        }
        if rpm > self.max_rpm {
            self.max_rpm = rpm;
        }
        if let Some(b) = live.boost_bar {
            self.max_boost_bar = Some(self.max_boost_bar.map_or(b, |m| m.max(b)));
        }
        if let Some(c) = live.coolant_c {
            self.max_coolant_c = Some(self.max_coolant_c.map_or(c, |m| m.max(c)));
        }
        if let Some(fl) = live.fuel_level_pct {
            if self.fuel_start_pct.is_none() {
                self.fuel_start_pct = Some(fl);
            }
            self.fuel_end_pct = Some(fl);
        }
        // Track harsh acceleration/braking or high-RPM driving for eco score.
        let accel_kmh_s = (spd - self.last_speed_kmh).abs() / dt_s;
        if accel_kmh_s > 11.0 || rpm > 3600.0 {
            self.harsh_events = self.harsh_events.saturating_add(1);
        }
        self.last_speed_kmh = spd;

        let elapsed_s = self.started_instant.elapsed().as_secs();
        if self.samples.len() < 14_400 {
            self.samples.push(TripSample {
                t: elapsed_s,
                lat: live.gps.as_ref().map(|g| (g.lat * 1e6).round() / 1e6),
                lon: live.gps.as_ref().map(|g| (g.lon * 1e6).round() / 1e6),
                alt: live.gps.as_ref().and_then(|g| g.alt_m),
                spd: (spd * 10.0).round() / 10.0,
                rpm: rpm.round(),
                boost: live.boost_bar,
                load: live.load_pct,
                coolant: live.coolant_c,
                oil: live.oil_c,
                fuel_lvl: live.fuel_level_pct,
                l100: live.fuel_l_per_100km,
                batt: live.battery_v,
            });
        }
    }

    fn summary(&self) -> TripSummary {
        let duration_s = self
            .last_active_at
            .saturating_duration_since(self.started_instant)
            .as_secs()
            .max(1);
        let ended_at = self.started_at.saturating_add(duration_s);
        let avg_speed = if duration_s > 0 {
            self.distance_km / (duration_s as f64 / 3600.0)
        } else {
            0.0
        };
        let avg_l100 = if self.distance_km >= 0.30 && self.fuel_used_l > 0.0 {
            Some(((self.fuel_used_l / self.distance_km) * 100.0 * 10.0).round() / 10.0)
        } else {
            None
        };
        let penalty = (self.harsh_events as f64 * 2.5).min(60.0);
        let eco_score = (100.0 - penalty).clamp(20.0, 100.0).round() as u8;
        TripSummary {
            id: self.id.clone(),
            started_at: self.started_at,
            ended_at,
            duration_s,
            distance_km: (self.distance_km * 100.0).round() / 100.0,
            avg_speed_kmh: (avg_speed * 10.0).round() / 10.0,
            max_speed_kmh: (self.max_speed_kmh * 10.0).round() / 10.0,
            max_rpm: self.max_rpm.round(),
            max_boost_bar: self.max_boost_bar.map(|v| (v * 100.0).round() / 100.0),
            max_coolant_c: self.max_coolant_c,
            fuel_used_l: (self.fuel_used_l * 1000.0).round() / 1000.0,
            avg_l_per_100km: avg_l100,
            fuel_start_pct: self.fuel_start_pct,
            fuel_end_pct: self.fuel_end_pct,
            best_0_50_s: self.best_0_50_s,
            best_0_100_s: self.best_0_100_s,
            eco_score,
            sample_count: self.samples.len(),
            has_gps: self.has_gps,
            has_obd: self.has_obd,
        }
    }

    fn save(&self) {
        if self.samples.len() < 5 && self.distance_km < 0.02 {
            return;
        }
        let dir = trips_dir();
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        let record = TripRecord {
            summary: self.summary(),
            samples: self.samples.clone(),
        };
        let tmp = dir.join(format!("{}.json.tmp", self.id));
        let dst = dir.join(format!("{}.json", self.id));
        if let Ok(json) = serde_json::to_string(&record) {
            if let Ok(mut f) = fs::File::create(&tmp) {
                if f.write_all(json.as_bytes()).is_ok() && f.sync_all().is_ok() {
                    if fs::rename(&tmp, &dst).is_ok() {
                        if let Ok(d) = fs::File::open(&dir) {
                            let _ = d.sync_all();
                        }
                    }
                }
            }
        }
        prune_old_trips(&dir, 200);
    }
}

fn prune_old_trips(dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    if files.len() <= keep {
        return;
    }
    files.sort();
    for old in &files[..files.len() - keep] {
        let _ = fs::remove_file(old);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlackboxSample {
    pub t_ms: u64,
    pub spd: f64,
    pub rpm: f64,
    pub g_lon: f64,
    pub g_lat: f64,
    pub g_tot: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pedal: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lon: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlackboxSummary {
    pub id: String,
    pub captured_at: u64,
    pub kind: String, // "emergency_brake" | "impact" | "manual"
    pub label: String,
    pub peak_g: f64,
    pub speed_kmh: f64,
    pub sample_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lon: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlackboxRecord {
    pub summary: BlackboxSummary,
    pub samples: Vec<BlackboxSample>,
}

struct BlackboxState {
    ring: VecDeque<BlackboxSample>,
    last_push_at: Option<Instant>,
    last_auto_capture_at: Option<Instant>,
    start_instant: Instant,
}

impl Default for BlackboxState {
    fn default() -> Self {
        Self {
            ring: VecDeque::with_capacity(600),
            last_push_at: None,
            last_auto_capture_at: None,
            start_instant: Instant::now(),
        }
    }
}

fn incidents_dir() -> PathBuf {
    let base = std::env::var("CATPLAY_SETTINGS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/var/lib/carfluxoid/settings"));
    base.parent()
        .map(|p| p.join("incidents"))
        .unwrap_or_else(|| base.join("incidents"))
}

fn blackbox_mutex() -> &'static Mutex<BlackboxState> {
    static BB: OnceLock<Mutex<BlackboxState>> = OnceLock::new();
    BB.get_or_init(|| Mutex::new(BlackboxState::default()))
}

fn save_blackbox_record(kind: &str, label: &str, peak_g: f64, spd: f64, samples: Vec<BlackboxSample>) -> Option<BlackboxSummary> {
    let dir = incidents_dir();
    let _ = fs::create_dir_all(&dir);
    let mut ts = now_unix_secs();
    while dir.join(format!("inc-{ts}.json")).exists() {
        ts = ts.saturating_add(1);
    }
    let id = format!("inc-{ts}");
    let last_gps = samples
        .iter()
        .rev()
        .find_map(|s| match (s.lat, s.lon) {
            (Some(la), Some(lo)) if la != 0.0 || lo != 0.0 => Some((la, lo)),
            _ => None,
        });
    let summary = BlackboxSummary {
        id: id.clone(),
        captured_at: ts,
        kind: kind.into(),
        label: label.into(),
        peak_g: (peak_g * 100.0).round() / 100.0,
        speed_kmh: (spd * 10.0).round() / 10.0,
        sample_count: samples.len(),
        lat: last_gps.map(|g| g.0),
        lon: last_gps.map(|g| g.1),
    };
    let rec = BlackboxRecord {
        summary: summary.clone(),
        samples,
    };
    let tmp = dir.join(format!("{id}.json.tmp"));
    let dst = dir.join(format!("{id}.json"));
    if let Ok(json) = serde_json::to_string(&rec) {
        if let Ok(mut f) = fs::File::create(&tmp) {
            if f.write_all(json.as_bytes()).is_ok() && f.sync_all().is_ok() {
                let _ = fs::rename(&tmp, &dst);
            }
        }
    }
    prune_old_trips(&dir, 20);
    Some(summary)
}

/// Push a live telemetry point into the 60 s @ 10 Hz RAM ring buffer and auto-save on emergency brake / impact.
fn record_blackbox_sample(live: &ObdLiveSnapshot) {
    let now = Instant::now();
    let mut bb = blackbox_mutex().lock().unwrap();
    if let Some(prev) = bb.last_push_at {
        if now.saturating_duration_since(prev) < Duration::from_millis(90) {
            return;
        }
    }
    bb.last_push_at = Some(now);
    let spd = live
        .speed_kmh
        .or_else(|| live.gps.as_ref().and_then(|g| g.speed_kmh))
        .unwrap_or(0.0);
    let rpm = live.rpm.unwrap_or(0.0);
    let g_lon = live.g_lon.unwrap_or(0.0);
    let g_lat = live.g_lat.unwrap_or(0.0);
    let g_tot = (g_lon * g_lon + g_lat * g_lat).sqrt();
    let sample = BlackboxSample {
        t_ms: now.saturating_duration_since(bb.start_instant).as_millis() as u64,
        spd: (spd * 10.0).round() / 10.0,
        rpm: rpm.round(),
        g_lon: (g_lon * 100.0).round() / 100.0,
        g_lat: (g_lat * 100.0).round() / 100.0,
        g_tot: (g_tot * 100.0).round() / 100.0,
        pedal: live.pedal_pct,
        lat: live.gps.as_ref().map(|g| (g.lat * 1e6).round() / 1e6),
        lon: live.gps.as_ref().map(|g| (g.lon * 1e6).round() / 1e6),
    };
    if bb.ring.len() >= 600 {
        bb.ring.pop_front();
    }
    bb.ring.push_back(sample);

    // Automatic emergency-braking (-0.68 G) or impact (>= 0.85 G) incident freeze (30 s cooldown)
    let cooled = bb
        .last_auto_capture_at
        .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(30));
    if cooled && bb.ring.len() >= 5 {
        let trigger = if spd >= 15.0 && g_lon <= -0.68 {
            Some(("emergency_brake", format!("Freinage d'urgence ({g_lon:+.2} G)")))
        } else if spd >= 10.0 && g_tot >= 0.85 {
            Some(("impact", format!("Choc / manœuvre forte ({g_tot:.2} G)")))
        } else {
            None
        };
        if let Some((kind, label)) = trigger {
            bb.last_auto_capture_at = Some(now);
            let snapshot: Vec<BlackboxSample> = bb.ring.iter().cloned().collect();
            drop(bb);
            // Persist asynchronously so microSD fsync never stalls the live OBD loop or svc.live mutex!
            let peak = g_tot.max(g_lon.abs());
            let kind_s = kind.to_string();
            let _ = std::thread::spawn(move || {
                if save_blackbox_record(&kind_s, &label, peak, spd, snapshot).is_some() {
                    let alert = format!("warning|BOÎTE NOIRE ENREGISTRÉE|{label} · 60 s sauvegardées\n");
                    let _ = fs::write(bridge_dir().join("alert-test.txt"), alert);
                }
            });
        }
    }
}

pub fn capture_blackbox_manual() -> String {
    let (snapshot, peak_g, spd) = {
        let bb = blackbox_mutex().lock().unwrap();
        let snap: Vec<BlackboxSample> = bb.ring.iter().cloned().collect();
        let peak = snap.iter().map(|s| s.g_tot).fold(0.0f64, f64::max);
        let spd = snap.last().map(|s| s.spd).unwrap_or(0.0);
        (snap, peak, spd)
    };
    if let Some(summary) = save_blackbox_record("manual", "Capture manuelle (60 s)", peak_g, spd, snapshot) {
        let _ = fs::write(
            bridge_dir().join("alert-test.txt"),
            "info|BOÎTE NOIRE ENREGISTRÉE|60 dernières secondes sauvegardées\n",
        );
        serde_json::to_string(&summary).unwrap_or_else(|_| "{}".into())
    } else {
        r#"{"error":"save_failed"}"#.into()
    }
}

pub fn list_incidents_json() -> String {
    let dir = incidents_dir();
    let mut items = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&p) {
                if let Ok(rec) = serde_json::from_str::<BlackboxRecord>(&text) {
                    items.push(rec.summary);
                }
            }
        }
    }
    items.sort_by(|a, b| b.captured_at.cmp(&a.captured_at));
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".into())
}

pub fn get_incident_json(id: &str) -> Option<String> {
    if !valid_trip_id(id) {
        return None;
    }
    fs::read_to_string(incidents_dir().join(format!("{id}.json"))).ok()
}

pub fn delete_incident(id: &str) -> bool {
    if !valid_trip_id(id) {
        return false;
    }
    fs::remove_file(incidents_dir().join(format!("{id}.json"))).is_ok()
}

// MARK: - Mode Garagiste / Prêt (Audit de session persistant)

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ValetReport {
    pub active: bool,
    pub started_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_dist_0131: Option<u32>,
    pub dtc_cleared_detected: bool,
    pub distance_km: f64,
    pub max_speed_kmh: f64,
    pub max_rpm: f64,
    pub max_cold_rpm: f64,
    pub max_g: f64,
    pub max_boost_bar: f64,
    pub engine_starts: u32,
    pub route_points: Vec<[f64; 2]>,
}

struct ValetRuntime {
    report: ValetReport,
    was_running: bool,
    last_tick_at: Option<Instant>,
    last_point_at: Option<Instant>,
    last_save_at: Option<Instant>,
}

fn valet_file_path() -> PathBuf {
    let base = std::env::var("CATPLAY_SETTINGS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/var/lib/carfluxoid/settings"));
    base.parent()
        .map(|p| p.join("valet.json"))
        .unwrap_or_else(|| base.join("valet.json"))
}

fn write_valet_active_flag(active: bool) {
    let _ = fs::write(bridge_dir().join("valet-active.txt"), if active { "1\n" } else { "0\n" });
}

fn save_valet_report(rep: &ValetReport) {
    let dst = valet_file_path();
    if let Some(p) = dst.parent() {
        let _ = fs::create_dir_all(p);
    }
    let tmp = dst.with_extension("json.tmp");
    if let Ok(json) = serde_json::to_string(rep) {
        if let Ok(mut f) = fs::File::create(&tmp) {
            if f.write_all(json.as_bytes()).is_ok() && f.sync_all().is_ok() {
                let _ = fs::rename(&tmp, &dst);
            }
        }
    }
    write_valet_active_flag(rep.active);
}

fn valet_mutex() -> &'static Mutex<ValetRuntime> {
    static VALET: OnceLock<Mutex<ValetRuntime>> = OnceLock::new();
    VALET.get_or_init(|| {
        let loaded = fs::read_to_string(valet_file_path())
            .ok()
            .and_then(|s| serde_json::from_str::<ValetReport>(&s).ok())
            .unwrap_or_default();
        write_valet_active_flag(loaded.active);
        Mutex::new(ValetRuntime {
            report: loaded,
            was_running: false,
            last_tick_at: None,
            last_point_at: None,
            last_save_at: None,
        })
    })
}

pub fn valet_json() -> String {
    let v = valet_mutex().lock().unwrap();
    serde_json::to_string(&v.report).unwrap_or_else(|_| "{}".into())
}

pub fn start_valet() -> String {
    let start_0131 = service().live.lock().unwrap().dist_since_clear_km;
    let rep = {
        let mut v = valet_mutex().lock().unwrap();
        v.report = ValetReport {
            active: true,
            started_at: now_unix_secs(),
            ended_at: None,
            start_dist_0131: start_0131,
            dtc_cleared_detected: false,
            distance_km: 0.0,
            max_speed_kmh: 0.0,
            max_rpm: 0.0,
            max_cold_rpm: 0.0,
            max_g: 0.0,
            max_boost_bar: 0.0,
            engine_starts: 0,
            route_points: Vec::new(),
        };
        v.was_running = false;
        v.last_tick_at = Some(Instant::now());
        v.last_point_at = None;
        v.last_save_at = Some(Instant::now());
        v.report.clone()
    };
    save_valet_report(&rep);
    serde_json::to_string(&rep).unwrap_or_else(|_| "{}".into())
}

pub fn stop_valet() -> String {
    let rep = {
        let mut v = valet_mutex().lock().unwrap();
        if v.report.active {
            v.report.active = false;
            v.report.ended_at = Some(now_unix_secs());
        }
        v.report.clone()
    };
    save_valet_report(&rep);
    serde_json::to_string(&rep).unwrap_or_else(|_| "{}".into())
}

fn update_valet_state(live: &ObdLiveSnapshot) {
    let now = Instant::now();
    let mut to_save: Option<ValetReport> = None;
    {
        let mut v = valet_mutex().lock().unwrap();
        if !v.report.active {
            return;
        }
        let dt = v
            .last_tick_at
            .map(|t| now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(0.0)
            .clamp(0.0, 5.0);
        v.last_tick_at = Some(now);

        let spd = live
            .speed_kmh
            .or_else(|| live.gps.as_ref().and_then(|g| g.speed_kmh))
            .unwrap_or(0.0);
        let rpm = live.rpm.unwrap_or(0.0);
        let running = rpm >= 450.0;
        if running && !v.was_running {
            v.report.engine_starts = v.report.engine_starts.saturating_add(1);
        }
        v.was_running = running;

        if spd >= 1.5 && dt > 0.0 {
            v.report.distance_km = ((v.report.distance_km + spd * dt / 3600.0) * 1000.0).round() / 1000.0;
        }
        if spd > v.report.max_speed_kmh {
            v.report.max_speed_kmh = (spd * 10.0).round() / 10.0;
        }
        if rpm > v.report.max_rpm {
            v.report.max_rpm = rpm.round();
        }
        if let Some(c) = live.coolant_c {
            if c < 75.0 && rpm > v.report.max_cold_rpm {
                v.report.max_cold_rpm = rpm.round();
            }
        }
        if let Some(b) = live.boost_bar {
            if b > v.report.max_boost_bar {
                v.report.max_boost_bar = (b * 100.0).round() / 100.0;
            }
        }
        let g = (live.g_lon.unwrap_or(0.0).hypot(live.g_lat.unwrap_or(0.0)) * 100.0).round() / 100.0;
        if g > v.report.max_g {
            v.report.max_g = g;
        }
        if let Some(d) = live.dist_since_clear_km {
            match v.report.start_dist_0131 {
                None => v.report.start_dist_0131 = Some(d),
                Some(start_d) if start_d >= 5 && d + 2 < start_d => {
                    v.report.dtc_cleared_detected = true;
                }
                _ => {}
            }
        }
        if let Some(gps) = &live.gps {
            if (gps.lat != 0.0 || gps.lon != 0.0)
                && v.report.route_points.len() < 300
                && v.last_point_at.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(10))
            {
                let lat = (gps.lat * 1e5).round() / 1e5;
                let lon = (gps.lon * 1e5).round() / 1e5;
                let far = v.report.route_points.last().is_none_or(|p| {
                    (p[0] - lat).abs() > 0.00015 || (p[1] - lon).abs() > 0.00015
                });
                if far {
                    v.report.route_points.push([lat, lon]);
                    v.last_point_at = Some(now);
                }
            }
        }
        if v.last_save_at.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(30)) {
            v.last_save_at = Some(now);
            to_save = Some(v.report.clone());
        }
    }
    if let Some(rep) = to_save {
        let _ = std::thread::spawn(move || save_valet_report(&rep));
    }
}

pub fn list_trips_json() -> String {
    let dir = trips_dir();
    let mut summaries = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&p) {
                if let Ok(rec) = serde_json::from_str::<TripRecord>(&text) {
                    summaries.push(rec.summary);
                }
            }
        }
    }
    summaries.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    serde_json::to_string(&summaries).unwrap_or_else(|_| "[]".into())
}

fn valid_trip_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn get_trip_json(id: &str) -> Option<String> {
    if !valid_trip_id(id) {
        return None;
    }
    fs::read_to_string(trips_dir().join(format!("{id}.json"))).ok()
}

pub fn delete_trip(id: &str) -> bool {
    if !valid_trip_id(id) {
        return false;
    }
    fs::remove_file(trips_dir().join(format!("{id}.json"))).is_ok()
}

pub fn trip_to_gpx(id: &str) -> Option<String> {
    let text = get_trip_json(id)?;
    let rec: TripRecord = serde_json::from_str(&text).ok()?;
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <gpx version=\"1.1\" creator=\"CarFluxoid\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n\
         <trk><name>",
    );
    out.push_str(&rec.summary.id);
    out.push_str("</name><trkseg>\n");
    for s in &rec.samples {
        if let (Some(lat), Some(lon)) = (s.lat, s.lon) {
            out.push_str(&format!("<trkpt lat=\"{lat:.6}\" lon=\"{lon:.6}\">"));
            if let Some(alt) = s.alt {
                out.push_str(&format!("<ele>{alt:.1}</ele>"));
            }
            out.push_str("</trkpt>\n");
        }
    }
    out.push_str("</trkseg></trk></gpx>\n");
    Some(out)
}

pub fn live_json() -> String {
    let svc = service();
    let live = svc.live.lock().unwrap().clone();
    serde_json::to_string(&live).unwrap_or_else(|_| "{}".into())
}

pub fn devices_json() -> String {
    let svc = service();
    let devs = svc.devices.lock().unwrap().clone();
    serde_json::to_string(&devs).unwrap_or_else(|_| "[]".into())
}

pub fn request_connect(mac: &str) -> Result<(), String> {
    let norm = valid_mac(mac).ok_or_else(|| "Adresse MAC Bluetooth invalide.".to_string())?;
    save_mac(Some(&norm));
    let svc = service();
    {
        let mut live = svc.live.lock().unwrap();
        live.adapter_mac = Some(norm.clone());
        live.state = "connecting".into();
        live.error = None;
    }
    *svc.pending_cmd.lock().unwrap() = Some(ObdCommand::Connect(norm));
    Ok(())
}

pub fn request_disconnect() {
    save_mac(None);
    let svc = service();
    *svc.pending_cmd.lock().unwrap() = Some(ObdCommand::Disconnect);
    let mut live = svc.live.lock().unwrap();
    live.connected = false;
    live.state = "disconnected".into();
    live.adapter_mac = None;
    live.adapter_name = None;
    live.transport = "none".into();
    live.error = None;
}

pub fn request_read_dtcs() {
    let svc = service();
    *svc.pending_cmd.lock().unwrap() = Some(ObdCommand::ReadDtcs);
}

pub fn request_clear_dtcs() {
    let svc = service();
    *svc.pending_cmd.lock().unwrap() = Some(ObdCommand::ClearDtcs);
}

pub fn request_finish_trip() {
    let svc = service();
    *svc.pending_cmd.lock().unwrap() = Some(ObdCommand::FinishTrip);
}

pub fn request_uds_scan() -> String {
    let svc = service();
    if is_sim_active(&svc) {
        let mut live = svc.live.lock().unwrap();
        let sim_uds = UdsScanResult {
            scanned_at: now_unix_secs(),
            can_addressing: "29-bit FCA (18DA10F1 · SIM)".into(),
            ecu_part_number: Some("55275498".into()),
            ecu_hw_number: Some("BOSCH EDC17C69".into()),
            ecu_sw_version: Some("1037558214".into()),
            ecu_odometer_km: Some(85_420),
            oil_degradation_pct: Some(74.0),
            oil_service_km_remaining: Some(11_200),
            oil_temp_c: Some(91.0),
            dpf_soot_pct: live.dpf_soot_pct.or(Some(36.4)),
            dpf_temp_c: live.dpf_temp_c.or(Some(312.0)),
            dpf_diff_mbar: Some(28.0),
            dpf_last_regen_km: Some(412),
            dpf_avg_regen_km: Some(540),
            dpf_regen_count: Some(158),
            dpf_regen_progress_pct: Some(if live.dpf_regen_active { 62.0 } else { 0.0 }),
            injectors_mm3: vec![Some(-0.24), Some(0.18), Some(-0.11), Some(0.31)],
            raw_dids: vec![
                UdsRawEntry { did: "F187".into(), label: "Réf. pièce ECU".into(), hex: "3535323735343938".into(), decoded: "55275498".into() },
                UdsRawEntry { did: "18E4".into(), label: "Colmatage FAP".into(), hex: "094A".into(), decoded: "36.4 %".into() },
                UdsRawEntry { did: "2001".into(), label: "Odomètre ECU".into(), hex: "014DAC".into(), decoded: "85420 km".into() },
                UdsRawEntry { did: "3812".into(), label: "Qualité huile".into(), hex: "4A".into(), decoded: "74 %".into() },
            ],
        };
        live.uds = Some(sim_uds);
        live.oil_c = Some(91.0);
        return serde_json::to_string(&*live).unwrap_or_else(|_| "{}".into());
    }
    *svc.pending_cmd.lock().unwrap() = Some(ObdCommand::RunUdsScan);
    live_json()
}

#[derive(Deserialize)]
struct SimPayload {
    rpm: Option<f64>,
    speed_kmh: Option<f64>,
    coolant_c: Option<f64>,
    intake_c: Option<f64>,
    load_pct: Option<f64>,
    throttle_pct: Option<f64>,
    pedal_pct: Option<f64>,
    map_kpa: Option<f64>,
    baro_kpa: Option<f64>,
    boost_bar: Option<f64>,
    maf_gps: Option<f64>,
    rail_bar: Option<f64>,
    fuel_level_pct: Option<f64>,
    fuel_rate_lph: Option<f64>,
    fuel_l_per_100km: Option<f64>,
    battery_v: Option<f64>,
    egr_pct: Option<f64>,
    egr_error_pct: Option<f64>,
    lambda: Option<f64>,
    dpf_temp_c: Option<f64>,
    dpf_soot_pct: Option<f64>,
    dpf_diff_kpa: Option<f64>,
    dpf_regen_active: Option<bool>,
    gear: Option<String>,
    power_hp: Option<f64>,
    torque_nm: Option<f64>,
    g_lon: Option<f64>,
    g_lat: Option<f64>,
    dist_since_clear_km: Option<u32>,
    warmups_since_clear: Option<u16>,
}

pub fn apply_simulated_json(body: &[u8]) -> Result<String, String> {
    if body.len() > 16 * 1024 {
        return Err("Payload simulation trop grand.".into());
    }
    let sim: SimPayload = serde_json::from_slice(body).map_err(|e| format!("JSON invalide: {e}"))?;
    let svc = service();
    *svc.sim_until.lock().unwrap() = Some(Instant::now() + Duration::from_secs(15));
    let mut live = svc.live.lock().unwrap();
    live.connected = true;
    live.state = "simulated".into();
    live.error = None;
    live.adapter_name = Some("Simulateur OBD-II".into());
    live.transport = "sim".into();
    live.elm_version = Some("CarFluxoid Virtual ELM327".into());
    live.protocol = Some("AUTO, ISO 15765-4 (SIM)".into());
    if sim.rpm.is_some() { live.rpm = sim.rpm; }
    if sim.speed_kmh.is_some() { live.speed_kmh = sim.speed_kmh; }
    if sim.coolant_c.is_some() { live.coolant_c = sim.coolant_c; }
    if sim.intake_c.is_some() { live.intake_c = sim.intake_c; }
    if sim.load_pct.is_some() { live.load_pct = sim.load_pct; }
    if sim.throttle_pct.is_some() { live.throttle_pct = sim.throttle_pct; }
    if sim.pedal_pct.is_some() { live.pedal_pct = sim.pedal_pct; }
    if sim.map_kpa.is_some() { live.map_kpa = sim.map_kpa; }
    if sim.baro_kpa.is_some() { live.baro_kpa = sim.baro_kpa; }
    if sim.boost_bar.is_some() { live.boost_bar = sim.boost_bar; }
    if sim.maf_gps.is_some() { live.maf_gps = sim.maf_gps; }
    if sim.rail_bar.is_some() { live.rail_bar = sim.rail_bar; }
    if sim.fuel_level_pct.is_some() { live.fuel_level_pct = sim.fuel_level_pct; }
    if sim.fuel_rate_lph.is_some() { live.fuel_rate_lph = sim.fuel_rate_lph; }
    if sim.fuel_l_per_100km.is_some() { live.fuel_l_per_100km = sim.fuel_l_per_100km; }
    if sim.battery_v.is_some() { live.battery_v = sim.battery_v; }
    if sim.egr_pct.is_some() { live.egr_pct = sim.egr_pct; }
    if sim.egr_error_pct.is_some() { live.egr_error_pct = sim.egr_error_pct; }
    if sim.lambda.is_some() { live.lambda = sim.lambda; }
    if sim.dpf_temp_c.is_some() { live.dpf_temp_c = sim.dpf_temp_c; }
    if sim.dpf_soot_pct.is_some() { live.dpf_soot_pct = sim.dpf_soot_pct; }
    if sim.dpf_diff_kpa.is_some() { live.dpf_diff_kpa = sim.dpf_diff_kpa; }
    if let Some(regen) = sim.dpf_regen_active { live.dpf_regen_active = regen; }
    if sim.gear.is_some() { live.gear = sim.gear; }
    if sim.power_hp.is_some() { live.power_hp = sim.power_hp; }
    if sim.torque_nm.is_some() { live.torque_nm = sim.torque_nm; }
    if sim.g_lon.is_some() { live.g_lon = sim.g_lon; }
    if sim.g_lat.is_some() { live.g_lat = sim.g_lat; }
    if sim.dist_since_clear_km.is_some() { live.dist_since_clear_km = sim.dist_since_clear_km; }
    if sim.warmups_since_clear.is_some() { live.warmups_since_clear = sim.warmups_since_clear; }
    live.updated_at = now_unix_secs();
    write_dashboard_obd_snapshot(&live);
    serde_json::to_string(&*live).map_err(|e| e.to_string())
}

pub fn stop_simulation() -> String {
    let svc = service();
    *svc.sim_until.lock().unwrap() = None;
    let mut live = svc.live.lock().unwrap();
    let has_mac = live.adapter_mac.is_some();
    live.connected = false;
    live.state = if has_mac { "connecting".into() } else { "disconnected".into() };
    live.adapter_name = None;
    live.transport = "none".into();
    live.error = None;
    live.rpm = None;
    live.speed_kmh = None;
    live.gear = None;
    live.boost_bar = None;
    live.power_hp = None;
    live.torque_nm = None;
    live.dpf_regen_active = false;
    live.updated_at = now_unix_secs();
    write_dashboard_obd_snapshot(&live);
    serde_json::to_string(&*live).unwrap_or_else(|_| "{}".into())
}

pub fn sync_system_time(unix_secs: u64) -> Result<u64, String> {
    if !(1_700_000_000..=4_102_444_800).contains(&unix_secs) {
        return Err("Timestamp Unix hors plage.".into());
    }
    let cur = now_unix_secs();
    if cur.abs_diff(unix_secs) >= 2 {
        #[cfg(target_os = "linux")]
        {
            let ts = libc::timespec {
                tv_sec: unix_secs as libc::time_t,
                tv_nsec: 0,
            };
            let rc = unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &ts) };
            if rc == 0 {
                let svc = service();
                push_log(&svc, format!("Horloge Pi synchronisée ({unix_secs})"));
            }
        }
    }
    Ok(now_unix_secs())
}

pub fn scan_devices_sync() -> Result<String, String> {
    let svc = service();
    #[cfg(target_os = "linux")]
    {
        let list = bt_linux::scan_devices(Duration::from_secs(6))?;
        *svc.devices.lock().unwrap() = list.clone();
        serde_json::to_string(&list).map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = svc;
        Ok("[]".into())
    }
}

pub fn start_background() {
    let svc = service();
    std::thread::Builder::new()
        .name("carfluxoid-obd".into())
        .spawn(move || obd_worker_loop(svc))
        .ok();
}

trait ElmTransport {
    fn transport_name(&self) -> &'static str;
    fn send_command(&mut self, cmd: &str, timeout: Duration) -> Result<String, String>;
}

fn obd_worker_loop(svc: Arc<ObdService>) {
    let mut active_trip: Option<ActiveTrip> = None;
    let mut last_reconnect = Instant::now() - Duration::from_secs(60);

    loop {
        if is_sim_active(&svc) {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        // Always update GPS & trip logger even when no OBD adapter is paired/connected.
        let gps = read_car_gps();
        {
            let mut live = svc.live.lock().unwrap();
            live.gps = gps.clone();
            live.updated_at = now_unix_secs();
            update_trip_state(&mut active_trip, &mut live);
            write_dashboard_obd_snapshot(&live);
        }

        // Check pending disconnect/connect/finish command.
        if let Some(cmd) = svc.pending_cmd.lock().unwrap().take() {
            match cmd {
                ObdCommand::Disconnect => {
                    if let Some(trip) = active_trip.take() {
                        trip.save();
                        svc.live.lock().unwrap().active_trip = None;
                    }
                    continue;
                }
                ObdCommand::Connect(mac) => {
                    last_reconnect = Instant::now() - Duration::from_secs(60);
                    svc.live.lock().unwrap().adapter_mac = Some(mac);
                }
                ObdCommand::FinishTrip => {
                    if let Some(mut trip) = active_trip.take() {
                        trip.rebase_clock_if_needed();
                        trip.save();
                        svc.live.lock().unwrap().active_trip = None;
                        push_log(&svc, format!("Trajet terminé manuellement ({:.2} km)", trip.distance_km));
                    }
                }
                ObdCommand::ReadDtcs | ObdCommand::ClearDtcs | ObdCommand::RunUdsScan => {}
            }
        }

        let target_mac = svc.live.lock().unwrap().adapter_mac.clone();
        let Some(mac) = target_mac else {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        };

        if last_reconnect.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(250));
            continue;
        }
        last_reconnect = Instant::now();

        #[cfg(target_os = "linux")]
        {
            {
                let mut live = svc.live.lock().unwrap();
                live.state = "connecting".into();
                live.error = None;
                write_dashboard_obd_snapshot(&live);
            }
            match bt_linux::connect_elm(&svc, &mac) {
                Ok((mut transport, dev_name)) => {
                    push_log(
                        &svc,
                        format!("Connecté {dev_name} ({})", transport.transport_name()),
                    );
                    {
                        let mut live = svc.live.lock().unwrap();
                        live.state = "initializing".into();
                        live.adapter_name = Some(dev_name);
                        live.transport = transport.transport_name().into();
                    }
                    run_elm_session(&svc, transport.as_mut(), &mut active_trip);
                    {
                        let mut live = svc.live.lock().unwrap();
                        live.connected = false;
                        // Clear stale live driving metrics so parked cars never look "engine running".
                        live.rpm = None;
                        live.speed_kmh = None;
                        live.fuel_rate_lph = None;
                        live.fuel_l_per_100km = None;
                        live.boost_bar = None;
                        live.gear = None;
                        live.power_hp = None;
                        live.torque_nm = None;
                        live.runtime_s = None;
                        if live.adapter_mac.is_some() {
                            live.state = "reconnecting".into();
                        } else {
                            live.state = "disconnected".into();
                        }
                        write_dashboard_obd_snapshot(&live);
                    }
                }
                Err(err) => {
                    push_log(&svc, format!("Erreur BT: {err}"));
                    let mut live = svc.live.lock().unwrap();
                    live.connected = false;
                    live.state = "waiting".into();
                    live.error = Some(err);
                    write_dashboard_obd_snapshot(&live);
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = mac;
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

fn update_trip_state(active_trip: &mut Option<ActiveTrip>, live: &mut ObdLiveSnapshot) {
    // Only trust OBD RPM/speed while the ECU link is actually live; otherwise rely solely on fresh GPS (<12 s).
    let spd = if live.connected {
        live.speed_kmh
            .or_else(|| live.gps.as_ref().and_then(|g| g.speed_kmh))
            .unwrap_or(0.0)
    } else {
        live.gps.as_ref().and_then(|g| g.speed_kmh).unwrap_or(0.0)
    };
    let rpm = if live.connected {
        live.rpm.unwrap_or(0.0)
    } else {
        0.0
    };
    let moving_or_running = spd >= 2.0 || rpm >= 450.0;

    // Hardware engine-restart detection via PID 011F (runtime since engine start):
    // if runtime dropped significantly, the driver turned off the ignition and restarted for a new trip!
    if let (Some(trip), Some(cur_rt)) = (active_trip.as_ref(), live.runtime_s) {
        if let Some(prev_rt) = trip.last_runtime_s {
            if prev_rt >= 20 && cur_rt.saturating_add(15) < prev_rt {
                eprintln!(
                    "OBD_TRIP_SPLIT_RESTART id={} prev_rt={prev_rt}s cur_rt={cur_rt}s km={:.2}",
                    trip.id, trip.distance_km
                );
                trip.save();
                *active_trip = None;
                live.active_trip = None;
            }
        }
    }

    if active_trip.is_none() && moving_or_running {
        let trip = ActiveTrip::start(now_unix_secs(), live);
        eprintln!("OBD_TRIP_START id={}", trip.id);
        *active_trip = Some(trip);
    }

    if let Some(trip) = active_trip.as_mut() {
        trip.rebase_clock_if_needed();
        if let Some(rt) = live.runtime_s {
            trip.last_runtime_s = Some(rt);
        }
        trip.ingest(live);

        // Save immediately if engine just stopped (so power loss never loses the end of a trip)
        // or every 10 seconds during driving.
        let just_stopped = trip.was_running && !moving_or_running;
        trip.was_running = moving_or_running;
        if just_stopped || trip.last_checkpoint_at.elapsed() >= Duration::from_secs(10) {
            trip.save();
            trip.last_checkpoint_at = Instant::now();
        }
        let summary = trip.summary();
        live.active_trip = Some(summary);

        // Auto-finalize faster (20 s) when ECU/OBD link dropped (ignition OFF),
        // or after 60 s when still connected with engine off & vehicle stopped (tolerates Start&Stop).
        let idle_timeout = if live.connected {
            Duration::from_secs(60)
        } else {
            Duration::from_secs(20)
        };
        if trip.last_active_at.elapsed() >= idle_timeout {
            eprintln!("OBD_TRIP_END id={} km={:.2}", trip.id, trip.distance_km);
            trip.save();
            *active_trip = None;
            live.active_trip = None;
        }
    }
}

#[cfg(target_os = "linux")]
fn discover_supported_pids(
    svc: &Arc<ObdService>,
    transport: &mut dyn ElmTransport,
    supported: &mut BTreeSet<u8>,
    first_timeout: Duration,
) -> bool {
    let mut any_ok = false;
    for base in [0x00u8, 0x20, 0x40, 0x60, 0x80] {
        let cmd = format!("01{:02X}", base);
        let tmo = if base == 0x00 {
            first_timeout
        } else {
            Duration::from_millis(2500)
        };
        let resp = match transport.send_command(&cmd, tmo) {
            Ok(r) => r,
            Err(e) => {
                push_log(svc, format!("{cmd} -> {e}"));
                break;
            }
        };
        let summary: String = resp
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
        push_log(svc, format!("{cmd} -> {summary}"));
        let Some(data) = parse_mode01_bytes(&resp, base) else {
            break;
        };
        any_ok = true;
        let pids = decode_supported_pids(base, &data);
        let has_next = pids.contains(&(base + 0x20));
        supported.extend(pids);
        if !has_next {
            break;
        }
    }
    any_ok
}

#[cfg(target_os = "linux")]
fn uds_bytes_to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join("")
}

#[cfg(target_os = "linux")]
fn uds_bytes_to_ascii(bytes: &[u8]) -> Option<String> {
    let s: String = bytes
        .iter()
        .copied()
        .filter(|b| (0x20..=0x7E).contains(b))
        .map(|b| b as char)
        .collect::<String>()
        .trim()
        .to_string();
    if s.len() >= 3 { Some(s) } else { None }
}

#[cfg(target_os = "linux")]
fn uds_u16(b: &[u8]) -> Option<u16> {
    if b.len() >= 2 { Some(u16::from(b[0]) * 256 + u16::from(b[1])) } else { None }
}

#[cfg(target_os = "linux")]
fn uds_u24_or_u32(b: &[u8]) -> Option<u32> {
    if b.len() >= 4 {
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    } else if b.len() == 3 {
        Some((u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]))
    } else if b.len() == 2 {
        Some(u32::from(u16::from(b[0]) * 256 + u16::from(b[1])))
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn uds_i16(b: &[u8]) -> Option<i16> {
    if b.len() >= 2 { Some(i16::from_be_bytes([b[0], b[1]])) } else { None }
}

#[cfg(target_os = "linux")]
fn summarize_elm_raw(raw: &str) -> String {
    let s: String = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
    if s.len() > 96 {
        format!("{}…", &s[..96])
    } else if s.is_empty() {
        "(vide)".into()
    } else {
        s
    }
}

/// Parse a raw ELM327 line (with `ATH1` or `ATH0`) to detect a genuine UDS ECU response
/// (positive `7E` / `50` / `62` / `59` or negative `7F` — both prove an ECU is listening on that CAN ID).
/// Returns `(optional_can_header_hex, uds_payload_bytes)`.
pub fn extract_uds_can_reply(raw: &str, is_29bit: bool) -> Option<(Option<String>, Vec<u8>)> {
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty()
            || t.starts_with("SEARCHING")
            || t.starts_with("NO DATA")
            || t.starts_with("STOPPED")
            || t.starts_with("UNABLE")
            || t.starts_with("CAN ERROR")
            || t.starts_with("BUS ")
            || t.starts_with("ERROR")
            || t.starts_with("OK")
            || t.starts_with('?')
        {
            continue;
        }
        // Strip ISO-TP frame index prefix like "0:" if ATH0 multi-frame
        let body = match t.split_once(':') {
            Some((prefix, rest)) if prefix.len() <= 2 && prefix.chars().all(|c| c.is_ascii_hexdigit()) => rest,
            _ => t,
        };
        let hex: String = body
            .chars()
            .filter(|c| c.is_ascii_hexdigit())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        if hex.len() < 4 {
            continue;
        }
        let (header, data_hex) = if is_29bit && hex.len() >= 12 && hex.len().is_multiple_of(2) && hex.starts_with("18DA") {
            (Some(hex[..8].to_string()), &hex[8..])
        } else if !is_29bit && hex.len() >= 7 && !hex.len().is_multiple_of(2) {
            // 11-bit CAN ID (3 hex digits, e.g. "7E8") + even data bytes -> odd total length
            (Some(hex[..3].to_string()), &hex[3..])
        } else if hex.len().is_multiple_of(2) {
            (None, hex.as_str())
        } else {
            continue;
        };
        if data_hex.len() < 4 || !data_hex.len().is_multiple_of(2) {
            continue;
        }
        let bytes: Vec<u8> = (0..data_hex.len())
            .step_by(2)
            .filter_map(|i| u8::from_str_radix(&data_hex[i..i + 2], 16).ok())
            .collect();
        if bytes.len() < 2 {
            continue;
        }
        // With ATH1 on CAN, first byte is ISO-TP PCI:
        // - Single Frame: 0x01..=0x07 -> UDS SID starts at bytes[1]
        // - First Frame:  0x10..=0x1F -> 2-byte PCI, UDS SID starts at bytes[2]
        let payload = if header.is_some() {
            if (0x01..=0x07).contains(&bytes[0]) && bytes.len() >= 3 {
                &bytes[1..]
            } else if (0x10..=0x1F).contains(&bytes[0]) && bytes.len() >= 4 {
                &bytes[2..]
            } else {
                &bytes[..]
            }
        } else {
            &bytes[..]
        };
        if payload.len() >= 2 && matches!(payload[0], 0x7E | 0x50 | 0x62 | 0x59 | 0x7F) {
            return Some((header, payload.to_vec()));
        }
    }
    None
}

/// Derive physical TX header from an observed CAN response ID (e.g. `18DAF110` -> `DA10F1`, `7E8` -> `7E0`).
pub fn uds_tx_from_rx_header(rx_hdr: &str, is_29bit: bool) -> Option<String> {
    if is_29bit && rx_hdr.len() == 8 && rx_hdr.starts_with("18DAF1") {
        let ecu_node = &rx_hdr[6..8];
        if ecu_node != "F1" {
            return Some(format!("DA{ecu_node}F1"));
        }
    } else if !is_29bit && rx_hdr.len() == 3 {
        if let Ok(id) = u16::from_str_radix(rx_hdr, 16) {
            if (0x7E8..=0x7EF).contains(&id) {
                return Some(format!("{:03X}", id - 8));
            }
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UdsTarget {
    pub is_29bit: bool,
    pub use_8char_sh: bool,
    pub tx_header: String, // e.g. "DA10F1", "18DA10F1", or "7E0"
    pub rx_header: Option<String>,
    pub label: String,
}

#[cfg(target_os = "linux")]
fn apply_uds_target(t: &mut dyn ElmTransport, target: &UdsTarget, headers_on: bool) -> String {
    let _ = t.send_command("ATPC", Duration::from_millis(500));
    let _ = t.send_command("ATAT1", Duration::from_millis(400));
    let _ = t.send_command("ATST64", Duration::from_millis(400));
    let _ = t.send_command("ATCAF1", Duration::from_millis(400));
    let _ = t.send_command("ATAL", Duration::from_millis(400));
    let _ = t.send_command("ATCRA", Duration::from_millis(500));
    let _ = t.send_command("ATFCSM0", Duration::from_millis(400));
    let _ = t.send_command(if headers_on { "ATH1" } else { "ATH0" }, Duration::from_millis(400));
    let sp_cmd = if target.is_29bit { "ATSP7" } else { "ATSP6" };
    let sp = t.send_command(sp_cmd, Duration::from_millis(800));
    let sh = if target.is_29bit && !target.use_8char_sh {
        let _ = t.send_command("ATCP18", Duration::from_millis(400));
        t.send_command(&format!("ATSH{}", target.tx_header), Duration::from_millis(600))
    } else {
        t.send_command(&format!("ATSH{}", target.tx_header), Duration::from_millis(600))
    };
    format!(
        "{}={} SH={}",
        sp_cmd,
        sp.as_deref().map(summarize_elm_raw).unwrap_or_else(|e| e.clone()),
        sh.as_deref().map(summarize_elm_raw).unwrap_or_else(|e| e.clone())
    )
}

/// Auto-discover the live Engine ECU UDS CAN addressing without restrictive `ATCRA` or `ATFCSM1`
/// filters, temporarily enabling `ATH1` and relaxed `ATAT1`/`ATST64` timing so Bosch EDC17C69
/// (Fiat Tipo 1.6 MultiJet 120) and MJD 8F3/9DF replies are never dropped.
#[cfg(target_os = "linux")]
fn discover_uds_target(
    svc: &Arc<ObdService>,
    t: &mut dyn ElmTransport,
    verbose: bool,
) -> (Option<UdsTarget>, Vec<(String, String)>) {
    let candidates = [
        UdsTarget {
            is_29bit: true,
            use_8char_sh: false,
            tx_header: "DA10F1".into(),
            rx_header: None,
            label: "29b-DA10F1".into(),
        },
        UdsTarget {
            is_29bit: true,
            use_8char_sh: true,
            tx_header: "18DA10F1".into(),
            rx_header: None,
            label: "29b-18DA10F1".into(),
        },
        UdsTarget {
            is_29bit: false,
            use_8char_sh: false,
            tx_header: "7E0".into(),
            rx_header: None,
            label: "11b-7E0".into(),
        },
        UdsTarget {
            is_29bit: true,
            use_8char_sh: false,
            tx_header: "DB33F1".into(),
            rx_header: None,
            label: "29b-BCAST".into(),
        },
        UdsTarget {
            is_29bit: false,
            use_8char_sh: false,
            tx_header: "7DF".into(),
            rx_header: None,
            label: "11b-BCAST".into(),
        },
    ];

    let mut trace: Vec<(String, String)> = Vec::new();
    for cand in candidates {
        let setup = apply_uds_target(t, &cand, true);
        if setup.contains("SH=?") {
            trace.push((cand.label.clone(), format!("{setup} (ignoré)")));
            continue;
        }
        let mut found_reply: Option<(Option<String>, Vec<u8>)> = None;
        let mut probe_notes = Vec::new();
        // Probe lightweight single-frame UDS requests: TesterPresent (3E00), ExtendedSession (1003),
        // and universal ISO 14229 VIN (22F190) — any positive or 7F reply confirms live ECU!
        for probe in ["3E00", "1003", "22F190"] {
            match t.send_command(probe, Duration::from_millis(1000)) {
                Ok(raw) => {
                    let short = summarize_elm_raw(&raw);
                    probe_notes.push(format!("{probe}={short}"));
                    if let Some(hit) = extract_uds_can_reply(&raw, cand.is_29bit) {
                        found_reply = Some(hit);
                        break;
                    }
                }
                Err(e) => {
                    probe_notes.push(format!("{probe}=ERR:{e}"));
                }
            }
        }
        let line = format!("{setup} | {}", probe_notes.join(" · "));
        if verbose {
            push_log(svc, format!("UDS probe {}: {line}", cand.label));
        }
        trace.push((cand.label.clone(), line));

        if let Some((rx_hdr, _payload)) = found_reply {
            let mut locked = cand.clone();
            locked.rx_header = rx_hdr.clone();
            // If we discovered the ECU via functional broadcast, switch to its exact physical TX header!
            if cand.tx_header == "DB33F1" || cand.tx_header == "7DF" {
                if let Some(ref rx) = rx_hdr {
                    if let Some(phys_tx) = uds_tx_from_rx_header(rx, cand.is_29bit) {
                        locked.tx_header = phys_tx.clone();
                        locked.use_8char_sh = false;
                        locked.label = format!(
                            "{} ({phys_tx}<-{rx})",
                            if cand.is_29bit { "29-bit FCA" } else { "11-bit CAN" }
                        );
                    }
                }
            } else {
                locked.label = format!(
                    "{} ({}{})",
                    if cand.is_29bit { "29-bit FCA" } else { "11-bit CAN" },
                    locked.tx_header,
                    rx_hdr.as_deref().map(|r| format!("<-{r}")).unwrap_or_default()
                );
            }
            // Re-apply cleanly with ATH0 for standard ISO-TP reassembly and open extended session.
            let _ = apply_uds_target(t, &locked, false);
            let _ = t.send_command("1003", Duration::from_millis(800));
            return (Some(locked), trace);
        }
    }
    let _ = t.send_command("ATH0", Duration::from_millis(400));
    (None, trace)
}

#[cfg(target_os = "linux")]
fn restore_obd_standard(t: &mut dyn ElmTransport, default_29bit: bool) {
    let _ = t.send_command("ATPC", Duration::from_millis(500));
    let _ = t.send_command("ATH0", Duration::from_millis(400));
    let _ = t.send_command("ATCRA", Duration::from_millis(500));
    let _ = t.send_command("ATFCSM0", Duration::from_millis(400));
    if default_29bit {
        let _ = t.send_command("ATSP7", Duration::from_millis(600));
        let _ = t.send_command("ATCP18", Duration::from_millis(500));
        let _ = t.send_command("ATSHDB33F1", Duration::from_millis(600));
    } else {
        let _ = t.send_command("ATSP6", Duration::from_millis(600));
        let _ = t.send_command("ATSH7DF", Duration::from_millis(600));
    }
    let _ = t.send_command("ATST32", Duration::from_millis(400));
    let _ = t.send_command("ATAT2", Duration::from_millis(400));
}

#[cfg(target_os = "linux")]
fn run_uds_multijet_scan(
    svc: &Arc<ObdService>,
    transport: &mut dyn ElmTransport,
    default_29bit: bool,
    cached_target: &mut Option<UdsTarget>,
) -> (UdsScanResult, Vec<DtcCode>) {
    push_log(svc, "Scan UDS MultiJet Pro (auto-détection ECU + Service 22)…");

    let (target_opt, disc_trace) = if let Some(prev) = cached_target.clone() {
        let _ = apply_uds_target(transport, &prev, false);
        let sess = transport.send_command("1003", Duration::from_millis(800));
        if sess.as_deref().ok().and_then(|r| extract_uds_can_reply(r, prev.is_29bit)).is_some() {
            (Some(prev), Vec::new())
        } else {
            discover_uds_target(svc, transport, true)
        }
    } else {
        discover_uds_target(svc, transport, true)
    };

    if let Some(ref found) = target_opt {
        *cached_target = Some(found.clone());
    }

    let query_logged = |t: &mut dyn ElmTransport, hi: u8, lo: u8, log_raw: bool| -> Option<Vec<u8>> {
        let cmd = format!("22{hi:02X}{lo:02X}");
        let resp = match t.send_command(&cmd, Duration::from_millis(1200)) {
            Ok(r) => r,
            Err(e) => {
                if log_raw {
                    push_log(svc, format!("UDS {cmd} -> ERR {e}"));
                }
                return None;
            }
        };
        let parsed = parse_uds_22(&resp, hi, lo);
        if log_raw {
            push_log(svc, format!("UDS {cmd} -> {}", summarize_elm_raw(&resp)));
        }
        parsed
    };
    let query = |t: &mut dyn ElmTransport, hi: u8, lo: u8| -> Option<Vec<u8>> {
        query_logged(t, hi, lo, false)
    };

    let mut res = UdsScanResult {
        scanned_at: now_unix_secs(),
        can_addressing: target_opt
            .as_ref()
            .map(|t| t.label.clone())
            .unwrap_or_else(|| "Aucun ECU UDS détecté".into()),
        injectors_mm3: vec![None, None, None, None],
        ..Default::default()
    };

    let Some(_active_target) = target_opt else {
        for (lbl, info) in disc_trace {
            res.raw_dids.push(UdsRawEntry {
                did: "DIAG".into(),
                label: format!("Probe {lbl}"),
                hex: String::new(),
                decoded: info,
            });
        }
        restore_obd_standard(transport, default_29bit);
        push_log(svc, "Scan UDS terminé : aucun calculateur UDS n'a répondu");
        return (res, Vec::new());
    };

    let part_bytes = query_logged(transport, 0xF1, 0x87, true);
    let soot_probe = query_logged(transport, 0x18, 0xE4, true);
    let temp_probe = query_logged(transport, 0x18, 0xDE, true);

    let mut record = |did: &str, label: &str, bytes: &[u8], decoded: String| {
        res.raw_dids.push(UdsRawEntry {
            did: did.into(),
            label: label.into(),
            hex: uds_bytes_to_hex(bytes),
            decoded,
        });
    };

    // 1. ECU Identification (ISO 14229 standard DIDs)
    if let Some(ref b) = part_bytes {
        if let Some(s) = uds_bytes_to_ascii(b) {
            res.ecu_part_number = Some(s.clone());
            record("F187", "Réf. pièce ECU", b, s);
        }
    }
    for (hi, lo, label) in [(0xF1, 0x91, "Matériel ECU"), (0xF1, 0x8A, "Fournisseur ECU")] {
        if res.ecu_hw_number.is_none() {
            if let Some(b) = query(transport, hi, lo) {
                if let Some(s) = uds_bytes_to_ascii(&b) {
                    res.ecu_hw_number = Some(s.clone());
                    record(&format!("{hi:02X}{lo:02X}"), label, &b, s);
                }
            }
        }
    }
    for (hi, lo, label) in [(0xF1, 0x94, "Logiciel ECU"), (0xF1, 0x95, "Version SW ECU")] {
        if res.ecu_sw_version.is_none() {
            if let Some(b) = query(transport, hi, lo) {
                if let Some(s) = uds_bytes_to_ascii(&b) {
                    res.ecu_sw_version = Some(s.clone());
                    record(&format!("{hi:02X}{lo:02X}"), label, &b, s);
                }
            }
        }
    }

    // 2. ECU Odometer (FCA EDC17C69 / MJD 8F3/9DF)
    for (hi, lo) in [(0x20, 0x01), (0x29, 0x5A), (0x10, 0x02)] {
        if res.ecu_odometer_km.is_none() {
            if let Some(b) = query(transport, hi, lo) {
                if let Some(raw) = uds_u24_or_u32(&b) {
                    let km = if (500..=600_000).contains(&raw) {
                        Some(raw)
                    } else if (5_000..=6_000_000).contains(&raw) {
                        Some(raw / 10)
                    } else {
                        None
                    };
                    if let Some(k) = km {
                        res.ecu_odometer_km = Some(k);
                        record(&format!("{hi:02X}{lo:02X}"), "Odomètre ECU", &b, format!("{k} km"));
                    } else {
                        record(&format!("{hi:02X}{lo:02X}"), "Odomètre brut", &b, format!("{raw}"));
                    }
                }
            }
        }
    }

    // 3. FAP / DPF Health (soot, temp, diff pressure, regen counters & intervals)
    if let Some(ref b) = soot_probe {
        if let Some(raw) = uds_u16(b) {
            let pct = ((f64::from(raw) * 1000.0 / 65535.0) * 10.0).round() / 10.0;
            if (0.0..=150.0).contains(&pct) {
                res.dpf_soot_pct = Some(pct);
                record("18E4", "Colmatage FAP", b, format!("{pct:.1} %"));
            }
        } else if !b.is_empty() {
            let pct = f64::from(b[0]);
            if (0.0..=150.0).contains(&pct) {
                res.dpf_soot_pct = Some(pct);
                record("18E4", "Colmatage FAP", b, format!("{pct:.0} %"));
            }
        }
    }
    if res.dpf_soot_pct.is_none() {
        for (hi, lo) in [(0x18, 0xE3), (0x10, 0x0B)] {
            if let Some(b) = query(transport, hi, lo) {
                let pct = if let Some(raw) = uds_u16(&b) {
                    let v = ((f64::from(raw) * 1000.0 / 65535.0) * 10.0).round() / 10.0;
                    if (0.0..=150.0).contains(&v) { Some(v) } else { None }
                } else if !b.is_empty() {
                    let v = f64::from(b[0]);
                    if (0.0..=150.0).contains(&v) { Some(v) } else { None }
                } else { None };
                if let Some(p) = pct {
                    res.dpf_soot_pct = Some(p);
                    record(&format!("{hi:02X}{lo:02X}"), "Colmatage FAP", &b, format!("{p:.1} %"));
                    break;
                }
            }
        }
    }
    if let Some(b) = temp_probe.or_else(|| query(transport, 0x18, 0xDF)) {
        if let Some(raw) = uds_u16(&b) {
            let c = (f64::from(raw) * 0.02 - 40.0).round();
            if (-40.0..=1100.0).contains(&c) {
                res.dpf_temp_c = Some(c);
                record("18DE", "Température FAP", &b, format!("{c:.0} °C"));
            }
        }
    }
    if let Some(b) = query(transport, 0x18, 0xE0) {
        if let Some(raw) = uds_i16(&b) {
            let mbar = f64::from(raw);
            if (-50.0..=1200.0).contains(&mbar) {
                res.dpf_diff_mbar = Some(mbar);
                record("18E0", "Pression diff. FAP", &b, format!("{mbar:.0} mbar"));
            }
        }
    }
    if let Some(b) = query(transport, 0x18, 0xE5) {
        if let Some(raw) = uds_u24_or_u32(&b) {
            let km = if raw <= 20_000 { raw } else { raw / 10 };
            res.dpf_last_regen_km = Some(km);
            record("18E5", "Dist. depuis régén FAP", &b, format!("{km} km"));
        }
    }
    if let Some(b) = query(transport, 0x18, 0xE6) {
        if let Some(raw) = uds_u24_or_u32(&b) {
            let km = if raw <= 20_000 { raw } else { raw / 10 };
            res.dpf_avg_regen_km = Some(km);
            record("18E6", "Moyenne entre régén FAP", &b, format!("{km} km"));
        }
    }
    if let Some(b) = query(transport, 0x18, 0xE8) {
        if let Some(raw) = uds_u16(&b) {
            res.dpf_regen_count = Some(u32::from(raw));
            record("18E8", "Nb régénérations FAP", &b, format!("{raw}"));
        }
    }
    if let Some(b) = query(transport, 0x18, 0xA4) {
        if let Some(raw) = uds_u16(&b) {
            let pct = ((f64::from(raw) * 100.0 / 65535.0) * 10.0).round() / 10.0;
            res.dpf_regen_progress_pct = Some(pct);
            record("18A4", "Avancement régén FAP", &b, format!("{pct:.1} %"));
        } else if !b.is_empty() {
            let pct = f64::from(b[0]).min(100.0);
            res.dpf_regen_progress_pct = Some(pct);
            record("18A4", "Avancement régén FAP", &b, format!("{pct:.0} %"));
        }
    }
    // Bosch EDC17C69 FCA DPF regeneration stats (3807..380B)
    if let Some(b) = query(transport, 0x38, 0x0B) {
        if let Some(&state) = b.first() {
            let txt = if state == 0 { "Inactive (0)".to_string() } else { format!("Active ({state})") };
            record("380B", "État régén FAP", &b, txt);
        }
    }
    if let Some(b) = query(transport, 0x38, 0x07) {
        if let Some(raw) = uds_u24_or_u32(&b) {
            let label_val = if res.dpf_last_regen_km.is_none() && raw <= 20_000 {
                res.dpf_last_regen_km = Some(raw);
                format!("{raw} km")
            } else {
                let c = (f64::from(raw as u16) * 0.02 - 40.0).round();
                if (100.0..=900.0).contains(&c) { format!("{c:.0} °C") } else { format!("{raw}") }
            };
            record("3807", "FAP 3807 (régén)", &b, label_val);
        }
    }
    if let Some(b) = query(transport, 0x38, 0x08) {
        if let Some(raw) = uds_u24_or_u32(&b) {
            if res.dpf_avg_regen_km.is_none() && (50..=5_000).contains(&raw) {
                res.dpf_avg_regen_km = Some(raw);
            }
            record("3808", "Moy. 5 régéns FAP", &b, format!("{raw}"));
        }
    }
    if let Some(b) = query(transport, 0x38, 0x09) {
        if let Some(raw) = uds_u16(&b) {
            record("3809", "Durée moy. régén FAP", &b, format!("{raw} s"));
        }
    }
    if let Some(b) = query(transport, 0x38, 0x0A) {
        if let Some(raw) = uds_u24_or_u32(&b) {
            record("380A", "Dist. depuis rempl. FAP", &b, format!("{raw} km"));
        }
    }

    // 4. Oil Degradation, Oil Service km, & Oil Temp
    for (hi, lo) in [(0x38, 0x12), (0x18, 0xE9)] {
        if res.oil_degradation_pct.is_none() {
            if let Some(b) = query(transport, hi, lo) {
                let pct = if b.len() == 1 {
                    Some(f64::from(b[0]))
                } else if let Some(raw) = uds_u16(&b) {
                    if raw <= 100 { Some(f64::from(raw)) } else { Some(((f64::from(raw) * 100.0 / 65535.0) * 10.0).round() / 10.0) }
                } else { None };
                if let Some(p) = pct.filter(|p| (0.0..=100.0).contains(p)) {
                    res.oil_degradation_pct = Some(p);
                    record(&format!("{hi:02X}{lo:02X}"), "Dégradation huile", &b, format!("{p:.0} %"));
                }
            }
        }
    }
    for (hi, lo) in [(0x38, 0x13), (0x20, 0x04)] {
        if res.oil_service_km_remaining.is_none() {
            if let Some(b) = query(transport, hi, lo) {
                if let Some(raw) = uds_u24_or_u32(&b) {
                    if raw <= 60_000 {
                        res.oil_service_km_remaining = Some(raw);
                        record(&format!("{hi:02X}{lo:02X}"), "Km avant vidange", &b, format!("{raw} km"));
                    }
                }
            }
        }
    }
    for (hi, lo) in [(0x19, 0x4F), (0x10, 0x09)] {
        if res.oil_temp_c.is_none() {
            if let Some(b) = query(transport, hi, lo) {
                let c = if let Some(raw) = uds_u16(&b) {
                    let v1 = (f64::from(raw) * 0.02 - 40.0).round();
                    let v2 = (f64::from(raw) * 0.1 - 40.0).round();
                    if (-20.0..=155.0).contains(&v1) { Some(v1) } else if (-20.0..=155.0).contains(&v2) { Some(v2) } else { None }
                } else if b.len() == 1 {
                    let v = f64::from(b[0]) - 40.0;
                    if (-20.0..=155.0).contains(&v) { Some(v) } else { None }
                } else { None };
                if let Some(temp) = c {
                    res.oil_temp_c = Some(temp);
                    record(&format!("{hi:02X}{lo:02X}"), "Température huile", &b, format!("{temp:.0} °C"));
                }
            }
        }
    }

    // 5. Diesel MultiJet 4-Cylinder Injector Corrections (mm³/stroke)
    let mut got_inj = false;
    for (idx, lo) in [0x35u8, 0x36, 0x37, 0x38].iter().enumerate() {
        if let Some(b) = query(transport, 0x19, *lo) {
            if let Some(raw) = uds_i16(&b) {
                let val = ((f64::from(raw) * 0.01) * 100.0).round() / 100.0;
                if (-8.0..=8.0).contains(&val) {
                    res.injectors_mm3[idx] = Some(val);
                    got_inj = true;
                    record(&format!("19{lo:02X}"), &format!("Injecteur Cyl. {}", idx + 1), &b, format!("{val:+.2} mm³"));
                }
            }
        }
    }
    if !got_inj {
        for (idx, lo) in [0xB0u8, 0xB1, 0xB2, 0xB3].iter().enumerate() {
            if let Some(b) = query(transport, 0x18, *lo) {
                if let Some(raw) = uds_i16(&b) {
                    let val = ((f64::from(raw) * 0.01) * 100.0).round() / 100.0;
                    if (-8.0..=8.0).contains(&val) {
                        res.injectors_mm3[idx] = Some(val);
                        record(&format!("18{lo:02X}"), &format!("Injecteur Cyl. {}", idx + 1), &b, format!("{val:+.2} mm³"));
                    }
                }
            }
        }
    }

    // 6. Read UDS Manufacturer DTCs (Service 19 02 0F = active + pending + confirmed)
    let uds_dtcs = match transport.send_command("19020F", Duration::from_millis(2000)) {
        Ok(r) => {
            let parsed = parse_uds_1902(&r);
            push_log(
                svc,
                format!("UDS DTC 19020F -> {} ({} codes)", summarize_elm_raw(&r), parsed.len()),
            );
            parsed
        }
        Err(e) => {
            push_log(svc, format!("UDS DTC 19020F -> ERR {e}"));
            Vec::new()
        }
    };

    if res.raw_dids.is_empty() {
        for (lbl, info) in disc_trace {
            res.raw_dids.push(UdsRawEntry {
                did: "DIAG".into(),
                label: format!("ECU trouvé · {lbl}"),
                hex: String::new(),
                decoded: info,
            });
        }
    }

    restore_obd_standard(transport, default_29bit);
    push_log(
        svc,
        format!(
            "Scan UDS terminé : {} DIDs lus, {} DTC ({})",
            res.raw_dids.len(),
            uds_dtcs.len(),
            res.can_addressing
        ),
    );
    (res, uds_dtcs)
}

#[cfg(target_os = "linux")]
fn run_elm_session(
    svc: &Arc<ObdService>,
    transport: &mut dyn ElmTransport,
    active_trip: &mut Option<ActiveTrip>,
) {
    std::thread::sleep(Duration::from_millis(250));
    let init_cmds = ["ATZ", "ATE0", "ATL0", "ATS0", "ATH0", "ATAT2", "ATSP0"];
    let mut elm_ver = None;
    for cmd in init_cmds {
        let timeout = if cmd == "ATZ" {
            Duration::from_millis(3000)
        } else {
            Duration::from_millis(1500)
        };
        let mut res = transport.send_command(cmd, timeout);
        if res.is_err() && cmd == "ATZ" {
            std::thread::sleep(Duration::from_millis(400));
            res = transport.send_command(cmd, timeout);
        }
        match res {
            Ok(resp) => {
                let one: String = resp
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && *l != cmd)
                    .collect::<Vec<_>>()
                    .join(" ");
                push_log(
                    svc,
                    format!("{cmd} -> {}", if one.is_empty() { "OK" } else { &one }),
                );
                if cmd == "ATZ" {
                    elm_ver = if one.is_empty() {
                        Some("ELM327 / Vgate".into())
                    } else {
                        Some(one)
                    };
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
            Err(e) => {
                push_log(svc, format!("Init {cmd} ERR: {e}"));
                svc.live.lock().unwrap().error = Some(format!("Init {cmd}: {e}"));
                return;
            }
        }
    }

    // Discover supported Mode 01 PIDs (0100..0160). Allow up to 8s on ATSP0 SEARCHING...,
    // then explicitly try ATSP6 (CAN 11/500) and ATSP7 (CAN 29/500 Fiat/FCA) if needed.
    let mut supported: BTreeSet<u8> = BTreeSet::new();
    let mut ecu_ok = discover_supported_pids(svc, transport, &mut supported, Duration::from_secs(8));
    if !ecu_ok {
        for proto in ["ATSP6", "ATSP7"] {
            push_log(svc, format!("Essai protocole {proto}..."));
            let _ = transport.send_command(proto, Duration::from_millis(1500));
            ecu_ok =
                discover_supported_pids(svc, transport, &mut supported, Duration::from_secs(5));
            if ecu_ok {
                break;
            }
        }
    }

    let protocol = transport
        .send_command("ATDP", Duration::from_millis(1200))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let supported_labels: Vec<String> = supported.iter().map(|p| format!("01{p:02X}")).collect();
    push_log(
        svc,
        format!(
            "Prêt: {} ({} PIDs)",
            protocol.as_deref().unwrap_or("CAN"),
            supported_labels.len()
        ),
    );

    // Initial VIN (Mode 09 PID 02) & DTC read.
    let vin = transport
        .send_command("0902", Duration::from_millis(2500))
        .ok()
        .and_then(|r| parse_vin(&r));
    if let Some(ref v) = vin {
        push_log(svc, format!("VIN détecté: {}***{}", &v[..4], &v[13..]));
    }
    let is_29bit_can = protocol
        .as_deref()
        .map(|p| p.contains("29"))
        .unwrap_or(false);
    let mut cached_uds_target: Option<UdsTarget> = None;
    let mut dtcs = read_all_dtcs(svc, transport, is_29bit_can, &mut cached_uds_target);

    // Probe ELM327 fast-return digit (`010C1` = return immediately after 1 CAN frame instead of waiting ATST).
    let fast_suffix: &'static str = match transport.send_command("010C1", Duration::from_millis(800)) {
        Ok(r) if parse_mode01_bytes(&r, 0x0C).is_some_and(|d| d.len() >= 2) => {
            push_log(svc, "Mode rapide ELM327 activé (01xx1)");
            "1"
        }
        _ => "",
    };

    // Probe ISO 15765-4 CAN Multi-PID Fast Communication (up to 6 PIDs in ONE command!).
    let mut multi_fast_pids: Vec<u8> = Vec::new();
    let mut multi_fast_cmd = String::new();
    let mut multi_fast_fails: u8 = 0;
    {
        let mut full_batch: Vec<u8> = [0x0Cu8, 0x0D, 0x04, 0x0B, 0x10, 0x49]
            .into_iter()
            .filter(|p| supported.contains(p))
            .take(6)
            .collect();
        if !full_batch.contains(&0x0C) { full_batch.insert(0, 0x0C); }
        if !full_batch.contains(&0x0D) { full_batch.insert(1.min(full_batch.len()), 0x0D); }
        full_batch.truncate(6);

        let build_cmd = |pids: &[u8], single_frame_ok: bool| -> String {
            let mut s = String::from("01");
            for &p in pids {
                s.push_str(&format!("{p:02X}"));
            }
            if single_frame_ok && pids.len() == 2 && !fast_suffix.is_empty() {
                s.push_str(fast_suffix);
            }
            s
        };

        if full_batch.len() >= 3 {
            let cmd = build_cmd(&full_batch, false);
            if let Ok(r) = transport.send_command(&cmd, Duration::from_millis(1100)) {
                let parsed = parse_mode01_multi(&r, &full_batch);
                if parsed.contains_key(&0x0C) && parsed.contains_key(&0x0D) {
                    let ok_pids: Vec<u8> = full_batch.into_iter().filter(|p| parsed.contains_key(p)).collect();
                    multi_fast_cmd = build_cmd(&ok_pids, false);
                    push_log(
                        svc,
                        format!(
                            "Transmission rapide Multi-PID activée ({} -> {} PIDs/trame !)",
                            multi_fast_cmd,
                            ok_pids.len()
                        ),
                    );
                    multi_fast_pids = ok_pids;
                }
            }
        }
        if multi_fast_pids.is_empty() {
            let pair = vec![0x0Cu8, 0x0D];
            let cmd = build_cmd(&pair, true);
            if let Ok(r) = transport.send_command(&cmd, Duration::from_millis(900)) {
                let parsed = parse_mode01_multi(&r, &pair);
                if parsed.contains_key(&0x0C) && parsed.contains_key(&0x0D) {
                    multi_fast_cmd = cmd;
                    multi_fast_pids = pair;
                    push_log(
                        svc,
                        format!("Transmission rapide Dual-PID activée ({multi_fast_cmd} -> RPM+Vitesse 1 trame)"),
                    );
                }
            }
        }
    }

    {
        let mut live = svc.live.lock().unwrap();
        live.connected = true;
        live.state = "connected".into();
        live.error = if ecu_ok {
            None
        } else {
            Some("ELM327 OK, mais calculateur muet (contact mis ?)".into())
        };
        live.elm_version = elm_ver;
        live.protocol = protocol;
        live.vin = vin;
        live.supported_pids = supported_labels;
        live.dtcs = dtcs.clone();
    }

    let mut probed_failures: HashMap<u8, u8> = HashMap::new();
    let mut uds_dpf_failures: u8 = 0;
    let mut uds_probe_count: u32 = 0;
    let mut fast_rot_idx: usize = 0;
    let mut slow_rot_idx: usize = 0;
    let mut last_slow_step = Instant::now() - Duration::from_secs(5);
    let mut last_uds = Instant::now() - Duration::from_secs(60);
    let mut consec_errors = 0u32;
    let mut speed_history: VecDeque<(Instant, f64)> = VecDeque::with_capacity(24);
    let mut prev_gps_at: Option<Instant> = None;
    let mut prev_gps_ts: u64 = 0;
    let mut prev_g_bearing: Option<f64> = None;
    let mut smooth_g_lon: f64 = 0.0;
    let mut smooth_g_lat: f64 = 0.0;

    // Freshness-cached exact ECU fuel / torque sources (persist across rotated poll cycles!)
    let mut ref_torque_nm: Option<f64> = None;
    let mut last_direct_fuel_lph: Option<(f64, Instant)> = None;
    let mut last_actual_torque_pct: Option<(f64, Instant)> = None;
    let mut last_uds_inj_mm3: Option<(f64, Instant)> = None;
    let mut uds_inj_did: Option<(u8, u8)> = None; // Some((0x18, 0xD0)) or Some((0x18, 0xCE))
    let mut uds_inj_probed = false;
    let mut last_uds_inj_poll = Instant::now() - Duration::from_secs(2);
    let mut pedal_rest_min: Option<f64> = None; // Auto-zeroes Bosch EDC17 ~14-20% rest pedal offset!
    let mut pedal_max_seen: f64 = 84.0;
    let mut has_relative_pedal_5a = false;

    // Read Engine Reference Torque (PID 01 63) once at session start if supported.
    if supported.contains(&0x63) || !ecu_ok {
        if let Ok(r) = transport.send_command(&format!("0163{fast_suffix}"), Duration::from_millis(800)) {
            if let Some(d) = parse_mode01_bytes(&r, 0x63) {
                if d.len() >= 2 {
                    let nm = f64::from(u16::from(d[0]) * 256 + u16::from(d[1]));
                    if (100.0..=1000.0).contains(&nm) {
                        ref_torque_nm = Some(nm);
                        push_log(svc, format!("Couple réf. ECU (0163): {nm:.0} Nm"));
                    }
                }
            }
        }
    }

    // Secondary fast PIDs rotated 1 per cycle so RPM + Speed stay at ~8-10 Hz!
    // Includes 0x62 (Actual Engine % Torque), 0x5A (Relative Pedal 0..100%), and 0x9D (Euro 6b Fuel Rate g/s).
    const FAST_ROT_PIDS: [u8; 10] = [0x62, 0x04, 0x0B, 0x10, 0x5A, 0x49, 0x5E, 0x9D, 0x34, 0x11];
    // Slow PIDs spread 1 per ~350 ms so RPM/Speed NEVER freezes for 1.5 s! (0xFF = AT RV battery voltage)
    const SLOW_ROT_PIDS: [u8; 17] = [
        0x05, 0x2F, 0x23, 0x42, 0xFF, 0x0F, 0x5C, 0x33, 0x46, 0x2C, 0x2D, 0x30, 0x3C, 0x78, 0x7A,
        0x1F, 0x31,
    ];

    loop {
        if is_sim_active(svc) {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        if let Some(cmd) = svc.pending_cmd.lock().unwrap().take() {
            match cmd {
                ObdCommand::Disconnect => return,
                ObdCommand::Connect(new_mac) => {
                    svc.live.lock().unwrap().adapter_mac = Some(new_mac);
                    return;
                }
                ObdCommand::ReadDtcs => {
                    dtcs = read_all_dtcs(svc, transport, is_29bit_can, &mut cached_uds_target);
                    let mut live = svc.live.lock().unwrap();
                    live.dtcs = dtcs.clone();
                    write_dashboard_obd_snapshot(&live);
                }
                ObdCommand::ClearDtcs => {
                    push_log(svc, "Effacement DTC Mode 04 demandé…");
                    let _ = transport.send_command("04", Duration::from_millis(2000));
                    std::thread::sleep(Duration::from_millis(400));
                    dtcs = read_all_dtcs(svc, transport, is_29bit_can, &mut cached_uds_target);
                    let mut live = svc.live.lock().unwrap();
                    live.dtcs = dtcs.clone();
                    write_dashboard_obd_snapshot(&live);
                }
                ObdCommand::FinishTrip => {
                    if let Some(mut trip) = active_trip.take() {
                        trip.rebase_clock_if_needed();
                        trip.save();
                        svc.live.lock().unwrap().active_trip = None;
                        push_log(svc, format!("Trajet terminé manuellement ({:.2} km)", trip.distance_km));
                    }
                }
                ObdCommand::RunUdsScan => {
                    let (uds, uds_dtcs) = run_uds_multijet_scan(svc, transport, is_29bit_can, &mut cached_uds_target);
                    let mut live = svc.live.lock().unwrap();
                    if let Some(oil) = uds.oil_temp_c {
                        live.oil_c = Some(oil);
                    }
                    if let Some(soot) = uds.dpf_soot_pct {
                        live.dpf_soot_pct = Some(soot);
                    }
                    if let Some(temp) = uds.dpf_temp_c {
                        live.dpf_temp_c = Some(temp);
                    }
                    if let Some(mbar) = uds.dpf_diff_mbar {
                        live.dpf_diff_kpa = Some((mbar * 0.1 * 10.0).round() / 10.0);
                    }
                    for d in uds_dtcs {
                        if !live.dtcs.iter().any(|existing| existing.code == d.code) {
                            live.dtcs.push(d);
                        }
                    }
                    live.uds = Some(uds);
                    write_dashboard_obd_snapshot(&live);
                }
            }
        }

        let should_poll = |pid: u8, sup: &BTreeSet<u8>, fails: &HashMap<u8, u8>| -> bool {
            sup.contains(&pid) || fails.get(&pid).copied().unwrap_or(0) < 2
        };
        let mark_probe = |pid: u8, ok: bool, sup: &mut BTreeSet<u8>, fails: &mut HashMap<u8, u8>| {
            if ok {
                sup.insert(pid);
                fails.insert(pid, 0);
            } else if !sup.contains(&pid) {
                *fails.entry(pid).or_insert(0) += 1;
            }
        };

        let mut ok_this_cycle = false;
        let mut rpm = None;
        let mut speed = None;
        let mut load = None;
        let mut map = None;
        let mut throttle = None;
        let mut maf = None;
        let mut direct_fuel_lph = None;
        let mut coolant = None;
        let mut oil = None;
        let mut intake = None;
        let mut baro = None;
        let mut rail_bar = None;
        let mut fuel_lvl = None;
        let mut ambient = None;
        let mut batt_v = None;
        let mut egr_pct = None;
        let mut egr_error_pct = None;
        let mut lambda = None;
        let mut pedal_pct = None;
        let mut dpf_temp_c = None;
        let mut dpf_soot_pct = None;
        let mut dpf_diff_kpa = None;
        let mut runtime_s = None;
        let mut dist_since_clear_km = None;
        let mut warmups_since_clear = None;

        // Priority tier: ISO 15765-4 CAN Multi-PID Fast Communication (15-20 Hz!) when supported,
        // otherwise single-PID fast-return (`010C1` + `010D1` + 1 rotating secondary PID).
        let mut multi_ok = false;
        if !multi_fast_pids.is_empty() {
            if let Ok(r) = transport.send_command(&multi_fast_cmd, Duration::from_millis(800)) {
                let parsed = parse_mode01_multi(&r, &multi_fast_pids);
                if parsed.contains_key(&0x0C) || parsed.contains_key(&0x0D) {
                    multi_ok = true;
                    multi_fast_fails = 0;
                    ok_this_cycle = true;
                    if let Some(d) = parsed.get(&0x0C).filter(|d| d.len() >= 2) {
                        rpm = Some(((u16::from(d[0]) * 256 + u16::from(d[1])) as f64) / 4.0);
                    }
                    if let Some(d) = parsed.get(&0x0D).filter(|d| !d.is_empty()) {
                        speed = Some(f64::from(d[0]));
                    }
                    if let Some(d) = parsed.get(&0x04).filter(|d| !d.is_empty()) {
                        load = Some((f64::from(d[0]) * 100.0 / 255.0 * 10.0).round() / 10.0);
                    }
                    if let Some(d) = parsed.get(&0x0B).filter(|d| !d.is_empty()) {
                        map = Some(f64::from(d[0]));
                    }
                    if let Some(d) = parsed.get(&0x10).filter(|d| d.len() >= 2) {
                        maf = Some(((u16::from(d[0]) * 256 + u16::from(d[1])) as f64) / 100.0);
                    }
                    if let Some(d) = parsed.get(&0x49).filter(|d| !d.is_empty()) {
                        pedal_pct = Some((f64::from(d[0]) * 100.0 / 255.0 * 10.0).round() / 10.0);
                    }
                }
            }
            if !multi_ok {
                multi_fast_fails = multi_fast_fails.saturating_add(1);
                if multi_fast_fails >= 3 {
                    push_log(svc, "Multi-PID instable -> bascule auto sur mode simple 01xx1");
                    multi_fast_pids.clear();
                }
            }
        }

        if !multi_ok {
            if should_poll(0x0C, &supported, &probed_failures) {
                let mut got = false;
                let cmd = format!("010C{fast_suffix}");
                if let Ok(r) = transport.send_command(&cmd, Duration::from_millis(650)) {
                    if let Some(d) = parse_mode01_bytes(&r, 0x0C) {
                        if d.len() >= 2 {
                            rpm = Some(((u16::from(d[0]) * 256 + u16::from(d[1])) as f64) / 4.0);
                            ok_this_cycle = true;
                            got = true;
                        }
                    }
                }
                mark_probe(0x0C, got, &mut supported, &mut probed_failures);
            }
            if should_poll(0x0D, &supported, &probed_failures) {
                let mut got = false;
                let cmd = format!("010D{fast_suffix}");
                if let Ok(r) = transport.send_command(&cmd, Duration::from_millis(650)) {
                    if let Some(d) = parse_mode01_bytes(&r, 0x0D) {
                        if !d.is_empty() {
                            speed = Some(f64::from(d[0]));
                            ok_this_cycle = true;
                            got = true;
                        }
                    }
                }
                mark_probe(0x0D, got, &mut supported, &mut probed_failures);
            }
        }

        // Rotate ONE secondary fast PID not already covered by Multi-PID (e.g. Lambda 0x34, Throttle 0x11, FuelRate 0x5E).
        for _ in 0..FAST_ROT_PIDS.len() {
            let pid = FAST_ROT_PIDS[fast_rot_idx % FAST_ROT_PIDS.len()];
            fast_rot_idx = (fast_rot_idx + 1) % FAST_ROT_PIDS.len();
            if multi_ok && multi_fast_pids.contains(&pid) {
                continue;
            }
            if !should_poll(pid, &supported, &probed_failures) {
                continue;
            }
            let cmd = format!("01{pid:02X}{fast_suffix}");
            let mut got = false;
            if let Ok(r) = transport.send_command(&cmd, Duration::from_millis(650)) {
                if let Some(d) = parse_mode01_bytes(&r, pid) {
                    match pid {
                        0x04 if !d.is_empty() => {
                            load = Some((f64::from(d[0]) * 100.0 / 255.0 * 10.0).round() / 10.0);
                            ok_this_cycle = true;
                            got = true;
                        }
                        0x0B if !d.is_empty() => {
                            map = Some(f64::from(d[0]));
                            ok_this_cycle = true;
                            got = true;
                        }
                        0x10 if d.len() >= 2 => {
                            maf = Some(((u16::from(d[0]) * 256 + u16::from(d[1])) as f64) / 100.0);
                            ok_this_cycle = true;
                            got = true;
                        }
                        0x11 if !d.is_empty() => {
                            throttle = Some((f64::from(d[0]) * 100.0 / 255.0 * 10.0).round() / 10.0);
                            ok_this_cycle = true;
                            got = true;
                        }
                        0x34 if d.len() >= 2 => {
                            let raw = u16::from(d[0]) * 256 + u16::from(d[1]);
                            let lam = (2.0 / 65536.0) * f64::from(raw);
                            if (0.5..=16.0).contains(&lam) {
                                lambda = Some((lam * 100.0).round() / 100.0);
                                ok_this_cycle = true;
                                got = true;
                            }
                        }
                        0x49 if !d.is_empty() => {
                            if !has_relative_pedal_5a {
                                pedal_pct = Some((f64::from(d[0]) * 100.0 / 255.0 * 10.0).round() / 10.0);
                            }
                            ok_this_cycle = true;
                            got = true;
                        }
                        0x5A if !d.is_empty() => {
                            // SAE J1979 Relative Accelerator Pedal Position (already 0..100% calibrated by ECU)
                            has_relative_pedal_5a = true;
                            let rel = (f64::from(d[0]) * 100.0 / 255.0 * 10.0).round() / 10.0;
                            pedal_pct = Some(if rel <= 1.5 { 0.0 } else { rel });
                            ok_this_cycle = true;
                            got = true;
                        }
                        0x5E if d.len() >= 2 => {
                            let lph = ((u16::from(d[0]) * 256 + u16::from(d[1])) as f64) / 20.0;
                            direct_fuel_lph = Some(lph);
                            last_direct_fuel_lph = Some((lph, Instant::now()));
                            ok_this_cycle = true;
                            got = true;
                        }
                        0x62 if !d.is_empty() => {
                            let tq_pct = f64::from(d[0]) - 125.0;
                            last_actual_torque_pct = Some((tq_pct, Instant::now()));
                            ok_this_cycle = true;
                            got = true;
                        }
                        0x9D if d.len() >= 2 => {
                            // SAE J1979 Euro 6b Engine Fuel Rate: ((A*256)+B) * 0.02 g/s -> L/h (diesel 0.835 kg/L)
                            let g_s = f64::from(u16::from(d[0]) * 256 + u16::from(d[1])) * 0.02;
                            let lph = (g_s * 3.6) / 0.835;
                            if (0.0..=35.0).contains(&lph) {
                                direct_fuel_lph = Some(lph);
                                last_direct_fuel_lph = Some((lph, Instant::now()));
                                ok_this_cycle = true;
                                got = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            mark_probe(pid, got, &mut supported, &mut probed_failures);
            break;
        }

        // Spread slow tier: poll ONE slow PID every 350 ms (eliminates 1.5 s stutters on Perf!).
        if last_slow_step.elapsed() >= Duration::from_millis(350) {
            last_slow_step = Instant::now();
            for _ in 0..SLOW_ROT_PIDS.len() {
                let pid = SLOW_ROT_PIDS[slow_rot_idx % SLOW_ROT_PIDS.len()];
                slow_rot_idx = (slow_rot_idx + 1) % SLOW_ROT_PIDS.len();
                if pid == 0xFF {
                    // Fallback battery voltage via ELM327 AT RV if PID 0142 isn't supported.
                    if supported.contains(&0x42) {
                        continue;
                    }
                    if let Ok(r) = transport.send_command("AT RV", Duration::from_millis(800)) {
                        batt_v = parse_at_rv(&r);
                        if batt_v.is_some() {
                            ok_this_cycle = true;
                        }
                    }
                    break;
                }
                if !should_poll(pid, &supported, &probed_failures) {
                    continue;
                }
                let is_multi = pid == 0x78 || pid == 0x7A;
                let cmd = if is_multi {
                    format!("01{pid:02X}")
                } else {
                    format!("01{pid:02X}{fast_suffix}")
                };
                let mut got = false;
                if let Ok(r) = transport.send_command(&cmd, Duration::from_millis(900)) {
                    if let Some(d) = parse_mode01_bytes(&r, pid) {
                        match pid {
                            0x05 if !d.is_empty() => {
                                coolant = Some(f64::from(d[0]) - 40.0);
                                ok_this_cycle = true;
                                got = true;
                            }
                            0x0F if !d.is_empty() => {
                                intake = Some(f64::from(d[0]) - 40.0);
                                got = true;
                            }
                            0x5C if !d.is_empty() => {
                                oil = Some(f64::from(d[0]) - 40.0);
                                got = true;
                            }
                            0x33 if !d.is_empty() => {
                                baro = Some(f64::from(d[0]));
                                got = true;
                            }
                            0x23 if d.len() >= 2 => {
                                let raw = u16::from(d[0]) * 256 + u16::from(d[1]);
                                rail_bar = Some((f64::from(raw) / 10.0).round());
                                got = true;
                            }
                            0x2F if !d.is_empty() => {
                                fuel_lvl = Some((f64::from(d[0]) * 100.0 / 255.0 * 10.0).round() / 10.0);
                                got = true;
                            }
                            0x46 if !d.is_empty() => {
                                ambient = Some(f64::from(d[0]) - 40.0);
                                got = true;
                            }
                            0x42 if d.len() >= 2 => {
                                let mv = u16::from(d[0]) * 256 + u16::from(d[1]);
                                batt_v = Some((f64::from(mv) / 10.0).round() / 100.0);
                                got = true;
                            }
                            0x2C if !d.is_empty() => {
                                egr_pct = Some((f64::from(d[0]) * 100.0 / 255.0 * 10.0).round() / 10.0);
                                got = true;
                            }
                            0x2D if !d.is_empty() => {
                                let err = ((f64::from(d[0]) - 128.0) * 100.0 / 128.0 * 10.0).round() / 10.0;
                                egr_error_pct = Some(err);
                                got = true;
                            }
                            0x30 if !d.is_empty() => {
                                warmups_since_clear = Some(u16::from(d[0]));
                                got = true;
                            }
                            0x3C if d.len() >= 2 => {
                                let raw = u16::from(d[0]) * 256 + u16::from(d[1]);
                                let c = (f64::from(raw) / 10.0 - 40.0).round();
                                if (-40.0..=1100.0).contains(&c) {
                                    dpf_temp_c = Some(c);
                                    got = true;
                                }
                            }
                            0x78 if d.len() >= 3 => {
                                let raw = u16::from(d[1]) * 256 + u16::from(d[2]);
                                let c = (f64::from(raw) / 10.0 - 40.0).round();
                                if (-40.0..=1100.0).contains(&c) {
                                    dpf_temp_c = Some(c);
                                    got = true;
                                }
                            }
                            0x7A if d.len() >= 3 => {
                                let raw = u16::from(d[1]) * 256 + u16::from(d[2]);
                                dpf_diff_kpa = Some((f64::from(raw) * 0.01 * 10.0).round() / 10.0);
                                got = true;
                            }
                            0x1F if d.len() >= 2 => {
                                runtime_s = Some(u32::from(u16::from(d[0]) * 256 + u16::from(d[1])));
                                got = true;
                            }
                            0x31 if d.len() >= 2 => {
                                dist_since_clear_km = Some(u32::from(u16::from(d[0]) * 256 + u16::from(d[1])));
                                got = true;
                            }
                            _ => {}
                        }
                    }
                }
                mark_probe(pid, got, &mut supported, &mut probed_failures);
                if slow_rot_idx == 0 {
                    svc.live.lock().unwrap().supported_pids =
                        supported.iter().map(|p| format!("01{p:02X}")).collect();
                }
                break;
            }
        }

        // Fiat MultiJet UDS Mode 22 DPF & Oil probe (auto-discovered CAN addressing,
        // relaxed ATAT1/ATST64 timing, no restrictive ATCRA; every 30 s, stops after 3 misses).
        if uds_dpf_failures < 3 && last_uds.elapsed() >= Duration::from_secs(30) {
            last_uds = Instant::now();
            let verbose = uds_probe_count == 0;
            uds_probe_count = uds_probe_count.saturating_add(1);

            let active_target = if let Some(prev) = cached_uds_target.clone() {
                let _ = apply_uds_target(transport, &prev, false);
                let _ = transport.send_command("1003", Duration::from_millis(800));
                Some(prev)
            } else {
                let (found, _) = discover_uds_target(svc, transport, verbose);
                if let Some(ref f) = found {
                    cached_uds_target = Some(f.clone());
                }
                found
            };

            let mut uds_ok = false;
            if let Some(ref target) = active_target {
                // 1. DPF Soot % (18E4 primary, 18E3 / 100B fallback)
                for (hi, lo) in [(0x18u8, 0xE4u8), (0x18, 0xE3), (0x10, 0x0B)] {
                    if dpf_soot_pct.is_some() {
                        break;
                    }
                    let cmd = format!("22{hi:02X}{lo:02X}");
                    if let Ok(r) = transport.send_command(&cmd, Duration::from_millis(1100)) {
                        if verbose {
                            push_log(svc, format!("FAP {cmd} ({}) -> {}", target.label, summarize_elm_raw(&r)));
                        }
                        if let Some(d) = parse_uds_22(&r, hi, lo) {
                            if d.len() >= 2 {
                                let raw = u16::from(d[0]) * 256 + u16::from(d[1]);
                                let pct = ((f64::from(raw) * 1000.0 / 65535.0) * 10.0).round() / 10.0;
                                if (0.0..=150.0).contains(&pct) {
                                    dpf_soot_pct = Some(pct);
                                    uds_ok = true;
                                }
                            } else if !d.is_empty() {
                                let pct = f64::from(d[0]);
                                if (0.0..=150.0).contains(&pct) {
                                    dpf_soot_pct = Some(pct);
                                    uds_ok = true;
                                }
                            }
                        }
                    }
                }

                // 2. DPF Temperature °C (18DE primary, 18DF fallback)
                for (hi, lo) in [(0x18u8, 0xDEu8), (0x18, 0xDF)] {
                    if dpf_temp_c.is_some() {
                        break;
                    }
                    let cmd = format!("22{hi:02X}{lo:02X}");
                    if let Ok(r) = transport.send_command(&cmd, Duration::from_millis(1100)) {
                        if verbose {
                            push_log(svc, format!("FAP {cmd} ({}) -> {}", target.label, summarize_elm_raw(&r)));
                        }
                        if let Some(d) = parse_uds_22(&r, hi, lo) {
                            if d.len() >= 2 {
                                let raw = u16::from(d[0]) * 256 + u16::from(d[1]);
                                let c = (f64::from(raw) * 0.02 - 40.0).round();
                                if (-40.0..=1100.0).contains(&c) {
                                    dpf_temp_c = Some(c);
                                    uds_ok = true;
                                }
                            }
                        }
                    }
                }

                // 3. DPF Diff Pressure (18E0, mbar -> kPa) & Oil Temp (194F) when UDS link responded
                if uds_ok {
                    if let Ok(r) = transport.send_command("2218E0", Duration::from_millis(1000)) {
                        if let Some(d) = parse_uds_22(&r, 0x18, 0xE0) {
                            if let Some(raw) = uds_i16(&d) {
                                let mbar = f64::from(raw);
                                if (-50.0..=1200.0).contains(&mbar) {
                                    dpf_diff_kpa = Some((mbar * 0.1 * 10.0).round() / 10.0);
                                }
                            }
                        }
                    }
                    if !supported.contains(&0x5C) {
                        if let Ok(r) = transport.send_command("22194F", Duration::from_millis(1000)) {
                            if let Some(d) = parse_uds_22(&r, 0x19, 0x4F) {
                                if let Some(raw) = uds_u16(&d) {
                                    let v1 = (f64::from(raw) * 0.02 - 40.0).round();
                                    let v2 = (f64::from(raw) * 0.1 - 40.0).round();
                                    if (-20.0..=155.0).contains(&v1) {
                                        oil = Some(v1);
                                    } else if (-20.0..=155.0).contains(&v2) {
                                        oil = Some(v2);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            restore_obd_standard(transport, is_29bit_can);

            if uds_ok {
                uds_dpf_failures = 0;
                if verbose {
                    push_log(
                        svc,
                        format!(
                            "FAP UDS actif ({}): suie={:?}% temp={:?}°C",
                            cached_uds_target.as_ref().map(|t| t.label.as_str()).unwrap_or("UDS"),
                            dpf_soot_pct,
                            dpf_temp_c
                        ),
                    );
                }
            } else {
                uds_dpf_failures = uds_dpf_failures.saturating_add(1);
                push_log(svc, format!("FAP UDS sans réponse (essai {uds_dpf_failures}/3)"));
            }
        }

        if ok_this_cycle {
            consec_errors = 0;
        } else {
            consec_errors += 1;
            if consec_errors >= 3 {
                // ECU stopped answering (ignition cut): zero out stale RPM/speed right away
                // so the trip auto-finalizer starts counting down immediately instead of holding 820 rpm!
                let mut live = svc.live.lock().unwrap();
                live.rpm = Some(0.0);
                live.speed_kmh = Some(0.0);
                live.fuel_rate_lph = None;
                live.fuel_l_per_100km = None;
                live.gear = Some("N".into());
                live.power_hp = Some(0.0);
                live.torque_nm = Some(0.0);
            }
            if consec_errors >= 12 {
                eprintln!("OBD_LOST_LINK after {consec_errors} empty cycles");
                return;
            }
        }

        let gps = read_car_gps();
        {
            let mut live = svc.live.lock().unwrap();
            live.gps = gps;
            if rpm.is_some() {
                live.rpm = rpm;
            }
            if speed.is_some() {
                live.speed_kmh = speed;
            }
            if load.is_some() {
                live.load_pct = load;
            }
            if map.is_some() {
                live.map_kpa = map;
            }
            if throttle.is_some() {
                live.throttle_pct = throttle;
            }
            if maf.is_some() {
                live.maf_gps = maf;
            }
            if coolant.is_some() {
                live.coolant_c = coolant;
            }
            if oil.is_some() {
                live.oil_c = oil;
            }
            if intake.is_some() {
                live.intake_c = intake;
            }
            if baro.is_some() {
                live.baro_kpa = baro;
            }
            if rail_bar.is_some() {
                live.rail_bar = rail_bar;
            }
            if fuel_lvl.is_some() {
                live.fuel_level_pct = fuel_lvl;
            }
            if ambient.is_some() {
                live.ambient_c = ambient;
            }
            if batt_v.is_some() {
                live.battery_v = batt_v;
            }
            if egr_pct.is_some() {
                live.egr_pct = egr_pct;
            }
            if egr_error_pct.is_some() {
                live.egr_error_pct = egr_error_pct;
            }
            if lambda.is_some() {
                live.lambda = lambda;
            }
            // Auto-zero Bosch EDC17 pedal D rest offset (14-24% at rest -> clean 0.0%!)
            if let Some(raw_p) = pedal_pct {
                if has_relative_pedal_5a {
                    live.pedal_pct = Some(raw_p);
                } else {
                    if (0.0..=25.0).contains(&raw_p) {
                        pedal_rest_min = Some(pedal_rest_min.map_or(raw_p, |m| m.min(raw_p)));
                    }
                    if raw_p > pedal_max_seen && raw_p <= 100.0 {
                        pedal_max_seen = raw_p;
                    }
                    let norm = if let Some(rest) = pedal_rest_min.filter(|&r| r >= 4.0) {
                        if raw_p <= rest + 1.5 {
                            0.0
                        } else {
                            let span = (pedal_max_seen - rest).max(40.0);
                            (((raw_p - rest) / span) * 100.0).clamp(0.0, 100.0)
                        }
                    } else if raw_p <= 1.5 {
                        0.0
                    } else {
                        raw_p
                    };
                    live.pedal_pct = Some((norm * 10.0).round() / 10.0);
                }
            }
            if dpf_temp_c.is_some() {
                live.dpf_temp_c = dpf_temp_c;
            }
            if dpf_soot_pct.is_some() {
                live.dpf_soot_pct = dpf_soot_pct;
            }
            if dpf_diff_kpa.is_some() {
                live.dpf_diff_kpa = dpf_diff_kpa;
            }
            if let Some(t) = live.dpf_temp_c {
                if t >= 480.0 {
                    live.dpf_regen_active = true;
                } else if t < 420.0 {
                    live.dpf_regen_active = false;
                }
            }
            if runtime_s.is_some() {
                live.runtime_s = runtime_s;
            }
            if dist_since_clear_km.is_some() {
                live.dist_since_clear_km = dist_since_clear_km;
            }
            if warmups_since_clear.is_some() {
                live.warmups_since_clear = warmups_since_clear;
            }
            if let Some(m) = live.map_kpa {
                let b = live.baro_kpa.unwrap_or(101.3);
                live.boost_bar = Some(((m - b) / 100.0 * 100.0).round() / 100.0);
            }
            let spd_for_cons = live
                .speed_kmh
                .or_else(|| live.gps.as_ref().and_then(|g| g.speed_kmh))
                .unwrap_or(0.0);

            // Exact Bosch EDC17C69 Total Injection (UDS 22 18 D0 / 22 18 CE in mm³/stroke):
            // Probe once when direct Mode 01 fuel (0x5E/0x9D) isn't exposed, then poll cleanly every 400 ms!
            let has_fresh_direct = last_direct_fuel_lph
                .is_some_and(|(_, at)| at.elapsed() < Duration::from_secs(3));
            if !has_fresh_direct && cached_uds_target.is_some() && (!uds_inj_probed || (uds_inj_did.is_some() && last_uds_inj_poll.elapsed() >= Duration::from_millis(400))) {
                if let Some(ref target) = cached_uds_target {
                    last_uds_inj_poll = Instant::now();
                    let sh_uds = if target.is_29bit && !target.use_8char_sh {
                        let _ = transport.send_command("ATCP18", Duration::from_millis(250));
                        format!("ATSH{}", target.tx_header)
                    } else {
                        format!("ATSH{}", target.tx_header)
                    };
                    if transport.send_command(&sh_uds, Duration::from_millis(300)).is_ok() {
                        if !uds_inj_probed {
                            uds_inj_probed = true;
                            for (hi, lo) in [(0x18u8, 0xD0u8), (0x18u8, 0xCEu8)] {
                                let cmd = format!("22{hi:02X}{lo:02X}");
                                if let Ok(r) = transport.send_command(&cmd, Duration::from_millis(450)) {
                                    if let Some(b) = parse_uds_22(&r, hi, lo) {
                                        if let Some(raw) = uds_u16(&b) {
                                            let mm3 = f64::from(raw) / 327.67;
                                            if (0.0..=120.0).contains(&mm3) {
                                                uds_inj_did = Some((hi, lo));
                                                last_uds_inj_mm3 = Some((mm3, Instant::now()));
                                                push_log(svc, format!("Conso exacte EDC17 activée (22{hi:02X}{lo:02X} = {mm3:.1} mm³/inj)"));
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        } else if let Some((hi, lo)) = uds_inj_did {
                            let cmd = format!("22{hi:02X}{lo:02X}");
                            if let Ok(r) = transport.send_command(&cmd, Duration::from_millis(350)) {
                                if let Some(b) = parse_uds_22(&r, hi, lo) {
                                    if let Some(raw) = uds_u16(&b) {
                                        let mm3 = f64::from(raw) / 327.67;
                                        if (0.0..=120.0).contains(&mm3) {
                                            last_uds_inj_mm3 = Some((mm3, Instant::now()));
                                        }
                                    }
                                }
                            }
                        }
                        // Restore standard OBD-II functional header immediately
                        let restore_sh = if target.is_29bit { "ATSHDB33F1" } else { "ATSH7DF" };
                        let _ = transport.send_command(restore_sh, Duration::from_millis(250));
                    }
                }
            }

            let fresh_direct = direct_fuel_lph.or_else(|| {
                last_direct_fuel_lph
                    .filter(|(_, at)| at.elapsed() < Duration::from_secs(3))
                    .map(|(v, _)| v)
            });
            let fresh_uds_mm3 = last_uds_inj_mm3
                .filter(|(_, at)| at.elapsed() < Duration::from_secs(2))
                .map(|(v, _)| v);
            let fresh_tq_pct = last_actual_torque_pct
                .filter(|(_, at)| at.elapsed() < Duration::from_secs(2))
                .map(|(v, _)| v);

            let (lph, fuel_src) = estimate_diesel_fuel_lph_with_source(
                fresh_direct,
                fresh_uds_mm3,
                fresh_tq_pct,
                ref_torque_nm,
                live.maf_gps,
                live.load_pct,
                live.rpm,
                Some(spd_for_cons),
                live.pedal_pct,
                live.boost_bar,
            );
            live.fuel_rate_lph = lph;
            live.fuel_source = Some(fuel_src.into());
            // Use real ECU torque (PID 01 62 + 01 63) for HP/Nm when available!
            if let (Some(tq_pct), Some(r)) = (fresh_tq_pct, live.rpm.filter(|&r| r >= 600.0)) {
                let ref_nm = ref_torque_nm.unwrap_or(320.0);
                let nm = (tq_pct.max(0.0) / 100.0 * ref_nm).clamp(0.0, 420.0);
                let kw = nm * r / 9549.3;
                live.torque_nm = Some(nm.round());
                live.power_hp = Some((kw * 1.3596).round());
            } else {
                let (hp, nm) = estimate_diesel_power_torque(lph, live.rpm);
                live.power_hp = hp;
                live.torque_nm = nm;
            }
            if let Some(r) = live.rpm {
                live.gear = Some(estimate_gear(spd_for_cons, r));
            }
            live.fuel_l_per_100km = if spd_for_cons >= 5.0 {
                lph.map(|r| ((r / spd_for_cons * 100.0).min(45.0) * 10.0).round() / 10.0)
            } else {
                None
            };
            // Estimate 2D G-force:
            // - Longitudinal: 380 ms sliding velocity window (smooths 1 km/h OBD quantization at 15+ Hz)
            // - Lateral: Uconnect GPS bearing rate (only updates on fresh GPS fix so 1 Hz GPS isn't zeroed between ticks)
            let g_now = Instant::now();
            speed_history.push_back((g_now, spd_for_cons));
            while speed_history.len() > 20
                || speed_history
                    .front()
                    .is_some_and(|(t, _)| g_now.saturating_duration_since(*t) > Duration::from_millis(750))
            {
                speed_history.pop_front();
            }
            // Pick oldest sample >= 280 ms ago (or oldest available if >= 120 ms)
            let ref_sample = speed_history
                .iter()
                .rev()
                .find(|(t, _)| g_now.saturating_duration_since(*t) >= Duration::from_millis(280))
                .or_else(|| speed_history.front());
            if let Some(&(ref_t, ref_spd)) = ref_sample {
                let dt = g_now.saturating_duration_since(ref_t).as_secs_f64();
                if (0.12..=2.0).contains(&dt) {
                    let dv_ms = (spd_for_cons - ref_spd) / 3.6;
                    let inst_lon = (dv_ms / (dt * 9.81)).clamp(-1.3, 1.3);
                    smooth_g_lon = smooth_g_lon * 0.40 + inst_lon * 0.60;
                }
            }
            if spd_for_cons < 1.0 && smooth_g_lon.abs() < 0.08 {
                smooth_g_lon *= 0.5;
            }

            // Lateral G: prefer Uconnect VP2 hardware 3-axis gyroscope yaw rate (10 Hz, works in tunnels),
            // falling back seamlessly to Uconnect GPS bearing rate when gyro is silent/absent.
            if let Some(gyro) = read_car_gyro() {
                if spd_for_cons >= 5.0 {
                    let omega = f64::from(gyro.z_e3) / 1000.0; // rad/s (AA GyroscopeData rotation_speed_z_e3)
                    let v_ms = spd_for_cons / 3.6;
                    let inst_lat = ((v_ms * omega) / 9.81).clamp(-1.0, 1.0);
                    smooth_g_lat = smooth_g_lat * 0.30 + inst_lat * 0.70;
                } else {
                    smooth_g_lat *= 0.55;
                }
            } else if let Some(ref gfix) = live.gps {
                if let Some(cur_b) = gfix.bearing {
                    let fresh_fix = gfix.ts != prev_gps_ts
                        || prev_g_bearing.is_some_and(|pb| (cur_b - pb).abs() > 0.05);
                    if fresh_fix {
                        if let (Some(prev_t), Some(prev_b)) = (prev_gps_at, prev_g_bearing) {
                            let dt = g_now.saturating_duration_since(prev_t).as_secs_f64();
                            if (0.18..=2.5).contains(&dt) && spd_for_cons >= 8.0 {
                                let mut ddeg = cur_b - prev_b;
                                if ddeg > 180.0 { ddeg -= 360.0; }
                                if ddeg < -180.0 { ddeg += 360.0; }
                                let omega = ddeg.to_radians() / dt;
                                let v_ms = spd_for_cons / 3.6;
                                // Right turn (positive bearing delta) pushes G-ball left (negative g_lat)
                                let inst_lat = (-(v_ms * omega) / 9.81).clamp(-1.0, 1.0);
                                smooth_g_lat = smooth_g_lat * 0.35 + inst_lat * 0.65;
                            } else {
                                smooth_g_lat *= 0.55;
                            }
                        }
                        prev_gps_at = Some(g_now);
                        prev_gps_ts = gfix.ts;
                        prev_g_bearing = Some(cur_b);
                    } else if prev_gps_at.is_some_and(|t| g_now.saturating_duration_since(t) > Duration::from_millis(1600)) {
                        smooth_g_lat *= 0.7;
                    }
                } else {
                    smooth_g_lat *= 0.7;
                }
            } else {
                smooth_g_lat *= 0.7;
            }
            live.g_lon = Some((smooth_g_lon * 1000.0).round() / 1000.0);
            live.g_lat = Some((smooth_g_lat * 1000.0).round() / 1000.0);
            live.updated_at = now_unix_secs();
            record_blackbox_sample(&live);
            update_valet_state(&live);
            update_trip_state(active_trip, &mut live);
            write_dashboard_obd_snapshot(&live);
        }

        std::thread::sleep(Duration::from_millis(15));
    }
}

#[cfg(target_os = "linux")]
fn read_all_dtcs(
    svc: &Arc<ObdService>,
    transport: &mut dyn ElmTransport,
    default_29bit: bool,
    cached_target: &mut Option<UdsTarget>,
) -> Vec<DtcCode> {
    let mut all = Vec::new();
    match transport.send_command("03", Duration::from_millis(2000)) {
        Ok(r) => {
            let found = parse_dtcs(&r, 0x43, false);
            push_log(
                svc,
                format!("DTC Mode 03 -> {} ({} confirmés)", summarize_elm_raw(&r), found.len()),
            );
            all.extend(found);
        }
        Err(e) => push_log(svc, format!("DTC Mode 03 -> ERR {e}")),
    }
    match transport.send_command("07", Duration::from_millis(2000)) {
        Ok(r) => {
            let found = parse_dtcs(&r, 0x47, true);
            push_log(
                svc,
                format!("DTC Mode 07 -> {} ({} en attente)", summarize_elm_raw(&r), found.len()),
            );
            for dtc in found {
                if !all.iter().any(|existing| existing.code == dtc.code) {
                    all.push(dtc);
                }
            }
        }
        Err(e) => push_log(svc, format!("DTC Mode 07 -> ERR {e}")),
    }
    // Also read UDS Service 19 02 0F using auto-discovered ECU addressing (catches FCA manufacturer DTCs even if MIL is off)
    let uds_ready = if let Some(prev) = cached_target.clone() {
        let _ = apply_uds_target(transport, &prev, false);
        let _ = transport.send_command("1003", Duration::from_millis(800));
        true
    } else {
        let (found, _) = discover_uds_target(svc, transport, true);
        if let Some(f) = found {
            *cached_target = Some(f);
            true
        } else {
            false
        }
    };
    if uds_ready {
        if let Ok(r) = transport.send_command("19020F", Duration::from_millis(1800)) {
            let uds_found = parse_uds_1902(&r);
            push_log(
                svc,
                format!("DTC UDS 19020F -> {} ({} codes)", summarize_elm_raw(&r), uds_found.len()),
            );
            for dtc in uds_found {
                if !all.iter().any(|existing| existing.code == dtc.code) {
                    all.push(dtc);
                }
            }
        }
    }
    restore_obd_standard(transport, default_29bit);
    all
}

#[cfg(target_os = "linux")]
mod bt_linux {
    use super::*;
    use dbus::{
        arg::{PropMap, RefArg, Variant},
        blocking::{
            Connection,
            stdintf::org_freedesktop_dbus::{ObjectManager, Properties, PropertiesPropertiesChanged},
        },
        channel::Token,
        message::MatchRule,
    };
    use std::os::unix::io::{AsRawFd, FromRawFd};

    const BLE_PAIRS: &[(&str, &str)] = &[
        // Vgate iCar Pro BLE ("IOS-Vlink")
        (
            "00002af0-0000-1000-8000-00805f9b34fb",
            "00002af1-0000-1000-8000-00805f9b34fb",
        ),
        // Vgate / Veepeak / generic ELM327 BLE
        (
            "0000fff1-0000-1000-8000-00805f9b34fb",
            "0000fff2-0000-1000-8000-00805f9b34fb",
        ),
        // HM-10 / single-char UART ELM327 BLE
        (
            "0000ffe1-0000-1000-8000-00805f9b34fb",
            "0000ffe1-0000-1000-8000-00805f9b34fb",
        ),
        // Vgate vLinker / Nordic GATT
        (
            "bef8d6c9-9c21-4c9e-b632-bd58c1009f9f",
            "bef8d6c9-9c21-4c9e-b632-bd58c1009f9f",
        ),
    ];

    fn prop_str(props: &PropMap, key: &str) -> Option<String> {
        props.get(key)?.0.as_str().map(str::to_string)
    }

    fn prop_bool(props: &PropMap, key: &str) -> bool {
        props.get(key).and_then(|v| v.0.as_u64()).unwrap_or(0) != 0
    }

    fn prop_i16(props: &PropMap, key: &str) -> Option<i16> {
        props.get(key)?.0.as_i64().map(|v| v as i16)
    }

    fn run_discovery(conn: &Connection, transport: &str, duration: Duration) {
        let adapter = conn.with_proxy("org.bluez", "/org/bluez/hci0", Duration::from_secs(5));
        let _ = adapter.set("org.bluez.Adapter1", "Powered", true);
        let mut filter: HashMap<String, Variant<Box<dyn RefArg>>> = HashMap::new();
        filter.insert(
            "Transport".into(),
            Variant(Box::new(transport.to_string()) as Box<dyn RefArg>),
        );
        let _: Result<(), _> = adapter.method_call("org.bluez.Adapter1", "SetDiscoveryFilter", (filter,));
        let _: Result<(), _> = adapter.method_call("org.bluez.Adapter1", "StartDiscovery", ());
        std::thread::sleep(duration);
        let _: Result<(), _> = adapter.method_call("org.bluez.Adapter1", "StopDiscovery", ());
        // Allow Broadcom CYW43436 (Pi Zero 2 W) radio to exit scan mode cleanly before Connect().
        std::thread::sleep(Duration::from_millis(400));
    }

    pub fn scan_devices(duration: Duration) -> Result<Vec<BtDeviceInfo>, String> {
        let conn = Connection::new_system().map_err(|e| format!("D-Bus: {e}"))?;
        // LE scan catches Vgate iCar Pro ("IOS-Vlink") reliably even while Classic BT is active.
        run_discovery(&conn, "le", duration.min(Duration::from_secs(5)));

        let root = conn.with_proxy("org.bluez", "/", Duration::from_secs(5));
        let objs = root
            .get_managed_objects()
            .map_err(|e| format!("BlueZ objects: {e}"))?;
        let mut list = Vec::new();
        for (_path, ifaces) in objs {
            let Some(dev) = ifaces.get("org.bluez.Device1") else {
                continue;
            };
            let Some(mac) = prop_str(dev, "Address").and_then(|a| valid_mac(&a)) else {
                continue;
            };
            let name = prop_str(dev, "Name")
                .or_else(|| prop_str(dev, "Alias"))
                .unwrap_or_else(|| mac.clone());
            let likely_obd = is_likely_obd_name(&name);
            list.push(BtDeviceInfo {
                mac,
                name,
                rssi: prop_i16(dev, "RSSI"),
                paired: prop_bool(dev, "Paired"),
                connected: prop_bool(dev, "Connected"),
                likely_obd,
            });
        }
        list.sort_by(|a, b| {
            b.likely_obd
                .cmp(&a.likely_obd)
                .then_with(|| b.rssi.unwrap_or(-120).cmp(&a.rssi.unwrap_or(-120)))
        });
        Ok(list)
    }

    struct BleNotifyTransport {
        conn: Connection,
        notify_path: String,
        write_path: String,
        write_without_resp: bool,
        rx_buf: Arc<Mutex<Vec<u8>>>,
        _match_token: Token,
    }

    impl Drop for BleNotifyTransport {
        fn drop(&mut self) {
            let nproxy = self
                .conn
                .with_proxy("org.bluez", &self.notify_path, Duration::from_secs(2));
            let _: Result<(), _> = nproxy.method_call("org.bluez.GattCharacteristic1", "StopNotify", ());
        }
    }

    impl BleNotifyTransport {
        fn write_raw(&mut self, payload: Vec<u8>) -> Result<(), String> {
            let proxy = self
                .conn
                .with_proxy("org.bluez", &self.write_path, Duration::from_secs(3));
            let try_write = |without_resp: bool| -> Result<(), dbus::Error> {
                let mut opts: HashMap<String, Variant<Box<dyn RefArg>>> = HashMap::new();
                opts.insert(
                    "type".into(),
                    Variant(
                        Box::new(if without_resp { "command" } else { "request" }.to_string())
                            as Box<dyn RefArg>,
                    ),
                );
                proxy.method_call(
                    "org.bluez.GattCharacteristic1",
                    "WriteValue",
                    (payload.clone(), opts),
                )
            };
            match try_write(self.write_without_resp) {
                Ok(()) => Ok(()),
                Err(first_err) => {
                    // Retry with alternate write type (some Vgate chips only accept one).
                    if try_write(!self.write_without_resp).is_ok() {
                        self.write_without_resp = !self.write_without_resp;
                        Ok(())
                    } else {
                        Err(format!("BLE write: {first_err}"))
                    }
                }
            }
        }
    }

    impl ElmTransport for BleNotifyTransport {
        fn transport_name(&self) -> &'static str {
            "ble"
        }

        fn send_command(&mut self, cmd: &str, timeout: Duration) -> Result<String, String> {
            // Drain any stale notifications non-blockingly before writing.
            let _ = self.conn.process(Duration::from_millis(0));
            self.rx_buf.lock().unwrap().clear();

            self.write_raw(format!("{cmd}\r").into_bytes())?;

            let deadline = Instant::now() + timeout;
            loop {
                let _ = self.conn.process(Duration::from_millis(15));
                {
                    let guard = self.rx_buf.lock().unwrap();
                    if guard.contains(&b'>') || guard.len() > 4096 {
                        let text = String::from_utf8_lossy(&guard)
                            .replace('\r', "\n")
                            .replace('>', "");
                        return Ok(text);
                    }
                }
                if Instant::now() >= deadline {
                    let guard = self.rx_buf.lock().unwrap();
                    if !guard.is_empty() {
                        let text = String::from_utf8_lossy(&guard)
                            .replace('\r', "\n")
                            .replace('>', "");
                        let trimmed = text.trim();
                        if !trimmed.is_empty() && trimmed != "SEARCHING..." {
                            return Ok(text);
                        }
                    }
                    return Err(format!("Timeout réponse {cmd}"));
                }
            }
        }
    }

    struct RfcommTransport {
        file: fs::File,
    }

    impl ElmTransport for RfcommTransport {
        fn transport_name(&self) -> &'static str {
            "rfcomm"
        }

        fn send_command(&mut self, cmd: &str, timeout: Duration) -> Result<String, String> {
            drain_nonblocking(&mut self.file);
            let payload = format!("{cmd}\r");
            self.file
                .write_all(payload.as_bytes())
                .map_err(|e| format!("RFCOMM write: {e}"))?;
            read_until_prompt(&mut self.file, timeout)
        }
    }

    fn set_nonblocking(fd: i32) {
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
    }

    fn drain_nonblocking(file: &mut fs::File) {
        let mut junk = [0u8; 256];
        while matches!(file.read(&mut junk), Ok(n) if n > 0) {}
    }

    fn read_until_prompt(file: &mut fs::File, timeout: Duration) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        let mut buf = Vec::with_capacity(256);
        let mut chunk = [0u8; 256];
        let fd = file.as_raw_fd();
        loop {
            let now = Instant::now();
            if now >= deadline {
                if !buf.is_empty() {
                    let text = String::from_utf8_lossy(&buf)
                        .replace('\r', "\n")
                        .replace('>', "");
                    let trimmed = text.trim();
                    if !trimmed.is_empty() && trimmed != "SEARCHING..." {
                        return Ok(text);
                    }
                }
                return Err("Timeout réponse ELM327".into());
            }
            let rem_ms = deadline.saturating_duration_since(now).as_millis().min(200) as i32;
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, rem_ms) };
            if rc < 0 {
                continue;
            }
            if (pfd.revents & (libc::POLLERR | libc::POLLHUP)) != 0 && (pfd.revents & libc::POLLIN) == 0 {
                return Err("Connexion OBD fermée".into());
            }
            if rc > 0 {
                match file.read(&mut chunk) {
                    Ok(0) => return Err("Connexion OBD fermée (EOF)".into()),
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.contains(&b'>') || buf.len() > 4096 {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(format!("Lecture OBD: {e}")),
                }
            }
        }
        let text = String::from_utf8_lossy(&buf)
            .replace('\r', "\n")
            .replace('>', "");
        Ok(text)
    }

    fn find_ble_chars(
        conn: &Connection,
        dev_path: &str,
    ) -> Result<Option<(String, String, bool)>, String> {
        let root = conn.with_proxy("org.bluez", "/", Duration::from_secs(5));
        let objs = root
            .get_managed_objects()
            .map_err(|e| format!("BlueZ GATT scan: {e}"))?;
        let mut by_uuid: HashMap<String, (String, Vec<String>)> = HashMap::new();
        let mut fallback_notify: Option<String> = None;
        let mut fallback_write: Option<(String, bool)> = None;

        for (path, ifaces) in objs {
            let pstr = path.to_string();
            if !pstr.starts_with(dev_path) {
                continue;
            }
            if let Some(ch) = ifaces.get("org.bluez.GattCharacteristic1") {
                if let Some(uuid) = prop_str(ch, "UUID") {
                    let u = uuid.to_ascii_lowercase();
                    let mut flags = Vec::new();
                    if let Some(fvar) = ch.get("Flags") {
                        if let Some(iter) = fvar.0.as_iter() {
                            for item in iter {
                                if let Some(s) = item.as_str() {
                                    flags.push(s.to_string());
                                }
                            }
                        }
                    }
                    // Ignore standard GAP/GATT service changed char (2a05).
                    let is_std = u.starts_with("00002a0");
                    if !is_std {
                        if fallback_notify.is_none()
                            && flags.iter().any(|f| f == "notify" || f == "indicate")
                        {
                            fallback_notify = Some(pstr.clone());
                        }
                        if fallback_write.is_none()
                            && flags
                                .iter()
                                .any(|f| f == "write-without-response" || f == "write")
                        {
                            let no_resp = flags.iter().any(|f| f == "write-without-response");
                            fallback_write = Some((pstr.clone(), no_resp));
                        }
                    }
                    by_uuid.insert(u, (pstr, flags));
                }
            }
        }
        for &(notify_u, write_u) in BLE_PAIRS {
            if let (Some((np, _)), Some((wp, wflags))) = (by_uuid.get(notify_u), by_uuid.get(write_u)) {
                let no_resp = wflags.iter().any(|f| f == "write-without-response");
                return Ok(Some((np.clone(), wp.clone(), no_resp)));
            }
        }
        if let (Some(np), Some((wp, no_resp))) = (fallback_notify, fallback_write) {
            return Ok(Some((np, wp, no_resp)));
        }
        Ok(None)
    }

    fn connect_rfcomm(mac: &str) -> Result<Box<dyn ElmTransport>, String> {
        #[repr(C)]
        struct SockAddrRc {
            rc_family: u16,
            rc_bdaddr: [u8; 6],
            rc_channel: u8,
        }
        let parts: Vec<u8> = mac
            .split(':')
            .filter_map(|p| u8::from_str_radix(p, 16).ok())
            .collect();
        if parts.len() != 6 {
            return Err("MAC RFCOMM invalide".into());
        }
        let fd = unsafe { libc::socket(31, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 3) };
        if fd < 0 {
            return Err(format!("socket RFCOMM: {}", std::io::Error::last_os_error()));
        }
        let addr = SockAddrRc {
            rc_family: 31,
            rc_bdaddr: [parts[5], parts[4], parts[3], parts[2], parts[1], parts[0]],
            rc_channel: 1,
        };
        let rc = unsafe {
            libc::connect(
                fd,
                (&addr as *const SockAddrRc).cast::<libc::sockaddr>(),
                std::mem::size_of::<SockAddrRc>() as libc::socklen_t,
            )
        };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(format!("RFCOMM connect: {err}"));
        }
        set_nonblocking(fd);
        let file = unsafe { fs::File::from_raw_fd(fd) };
        Ok(Box::new(RfcommTransport { file }))
    }

    pub fn connect_elm(
        svc: &Arc<ObdService>,
        mac: &str,
    ) -> Result<(Box<dyn ElmTransport>, String), String> {
        let conn = Connection::new_system().map_err(|e| format!("D-Bus: {e}"))?;
        let dev_path = format!("/org/bluez/hci0/dev_{}", mac.replace(':', "_"));
        let dev = conn.with_proxy("org.bluez", &dev_path, Duration::from_secs(12));

        push_log(svc, format!("BT: connexion à {mac}..."));
        let _ = dev.set("org.bluez.Device1", "Trusted", true);

        let mut connect_res: Result<(), dbus::Error> =
            dev.method_call("org.bluez.Device1", "Connect", ());
        if let Err(ref e1) = connect_res {
            push_log(svc, format!("BT 1er essai: {e1} -> scan LE..."));
            run_discovery(&conn, "le", Duration::from_secs(4));
            let _ = dev.set("org.bluez.Device1", "Trusted", true);
            connect_res = dev.method_call("org.bluez.Device1", "Connect", ());
            if let Err(ref e2) = connect_res {
                push_log(svc, format!("BT 2e essai: {e2}"));
                std::thread::sleep(Duration::from_millis(600));
                connect_res = dev.method_call("org.bluez.Device1", "Connect", ());
            }
        }
        connect_res.map_err(|e| format!("Bluetooth connect ({mac}): {e}"))?;

        // Wait up to 8 s for GATT ServicesResolved (BLE).
        let mut dev_name = mac.to_string();
        let mut resolved = false;
        for _ in 0..40 {
            let root = conn.with_proxy("org.bluez", "/", Duration::from_secs(3));
            if let Ok(objs) = root.get_managed_objects() {
                if let Some(ifaces) = objs.get(&dbus::Path::new(&dev_path).unwrap()) {
                    if let Some(props) = ifaces.get("org.bluez.Device1") {
                        if let Some(n) = prop_str(props, "Name").or_else(|| prop_str(props, "Alias")) {
                            dev_name = n;
                        }
                        if prop_bool(props, "ServicesResolved") {
                            resolved = true;
                            break;
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        push_log(svc, format!("BT lié ({dev_name}), GATT resolved={resolved}"));

        if let Some((notify_path, write_path, write_without_resp)) = find_ble_chars(&conn, &dev_path)? {
            push_log(
                svc,
                format!("BLE GATT trouvé (cmd_no_resp={write_without_resp}) -> StartNotify"),
            );
            let rx_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
            let rx_cb = Arc::clone(&rx_buf);
            let rule = MatchRule::new_signal("org.freedesktop.DBus.Properties", "PropertiesChanged")
                .with_path(notify_path.clone());
            let token = conn
                .add_match(rule, move |sig: PropertiesPropertiesChanged, _, _| {
                    if sig.interface_name == "org.bluez.GattCharacteristic1" {
                        if let Some(val) = sig.changed_properties.get("Value") {
                            if let Some(iter) = val.0.as_iter() {
                                let mut guard = rx_cb.lock().unwrap();
                                for item in iter {
                                    if let Some(b) = item.as_u64() {
                                        guard.push(b as u8);
                                    }
                                }
                            }
                        }
                    }
                    true
                })
                .map_err(|e| format!("BLE match: {e}"))?;

            let nproxy = conn.with_proxy("org.bluez", &notify_path, Duration::from_secs(5));
            let start_res: Result<(), _> =
                nproxy.method_call("org.bluez.GattCharacteristic1", "StartNotify", ());
            start_res.map_err(|e| format!("BLE StartNotify: {e}"))?;

            return Ok((
                Box::new(BleNotifyTransport {
                    conn,
                    notify_path,
                    write_path,
                    write_without_resp,
                    rx_buf,
                    _match_token: token,
                }),
                dev_name,
            ));
        }

        // Fallback to Classic SPP RFCOMM (e.g., "Android-Vlink").
        push_log(svc, "Pas de GATT BLE -> tentative RFCOMM SPP...");
        let rfcomm = connect_rfcomm(mac)?;
        Ok((rfcomm, dev_name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_elm_mode01_and_supported_pid_bitmaps() {
        let rpm = parse_mode01_bytes("SEARCHING...\r\n41 0C 1A F8 \r\n>", 0x0C).unwrap();
        assert_eq!(rpm, vec![0x1A, 0xF8]);
        assert_eq!((u16::from(rpm[0]) * 256 + u16::from(rpm[1])) / 4, 1726);

        let bitmap = parse_mode01_bytes("4100BE3FA813\r\n", 0x00).unwrap();
        let pids = decode_supported_pids(0x00, &bitmap);
        assert!(pids.contains(&0x04));
        assert!(pids.contains(&0x05));
        assert!(pids.contains(&0x0C));
        assert!(pids.contains(&0x0D));
        assert!(pids.contains(&0x20));

        // ISO 15765-4 CAN Multi-PID (single-frame pair + multi-frame 6-PID batch)
        let dual = parse_mode01_multi("41 0C 1A F8 0D 50\r\n>", &[0x0C, 0x0D]);
        assert_eq!(dual.get(&0x0C), Some(&vec![0x1A, 0xF8]));
        assert_eq!(dual.get(&0x0D), Some(&vec![0x50]));

        let batch = parse_mode01_multi(
            "00E\r\n0: 41 0C 1A F8 0D 50\r\n1: 04 80 0B 9B 10 09 C4\r\n2: 49 64 00 00 00 00 00\r\n>",
            &[0x0C, 0x0D, 0x04, 0x0B, 0x10, 0x49],
        );
        assert_eq!(batch.len(), 6);
        assert_eq!(batch.get(&0x10), Some(&vec![0x09, 0xC4]));
        assert_eq!(batch.get(&0x49), Some(&vec![0x64]));
    }

    #[test]
    fn decodes_fiat_multijet_dtcs_and_voltage() {
        assert_eq!(parse_at_rv("14.2V\r\n>"), Some(14.2));
        let dtcs = parse_dtcs("0: 43 02 04 01 24 63\r\n>", 0x43, false);
        assert_eq!(dtcs.len(), 2);
        assert_eq!(dtcs[0].code, "P0401");
        assert!(dtcs[0].description_fr.contains("EGR"));
        assert_eq!(dtcs[1].code, "P2463");
        assert_eq!(dtcs[1].severity, "critical");
    }

    #[test]
    fn estimates_diesel_fuel_rate_accurately() {
        // Tier 1: Direct PID 0x5E / 0x9D takes precedence.
        assert_eq!(
            estimate_diesel_fuel_lph_with_source(Some(4.8), Some(20.0), Some(30.0), Some(320.0), Some(15.0), Some(30.0), Some(1800.0), Some(90.0), Some(25.0), Some(0.4)),
            (Some(4.8), "ECU Direct")
        );
        // Tier 2: Bosch EDC17C69 UDS 22 18 D0 Total Injection (mm3/stroke):
        // - Idle 820 rpm, 5.0 mm3/inj -> 0.49 L/h
        let (idle_uds, src_uds) = estimate_diesel_fuel_lph_with_source(None, Some(5.0), None, None, None, None, Some(820.0), Some(0.0), Some(0.0), None);
        assert_eq!(src_uds, "EDC17 2218D0");
        assert!((idle_uds.unwrap() - 0.49).abs() < 0.05, "UDS idle: {idle_uds:?}");
        // - 90 km/h 1650 rpm, 18.5 mm3/inj -> 3.66 L/h (4.1 L/100)
        let (c90_uds, _) = estimate_diesel_fuel_lph_with_source(None, Some(18.5), None, None, None, None, Some(1650.0), Some(90.0), Some(20.0), None);
        assert!((c90_uds.unwrap() - 3.66).abs() < 0.05, "UDS 90: {c90_uds:?}");
        // - Decel 0.0 mm3/inj -> 0.0 L/h
        assert_eq!(
            estimate_diesel_fuel_lph_with_source(None, Some(0.0), None, None, None, None, Some(2000.0), Some(70.0), Some(0.0), None).0,
            Some(0.0)
        );
        // Tier 3: Euro 6b Actual Engine % Torque (01 62) + Reference Torque (01 63):
        // - Negative torque (-12%) rolling -> 0.0 L/h fuel cut
        assert_eq!(
            estimate_diesel_fuel_lph_with_source(None, None, Some(-12.0), Some(320.0), None, None, Some(2000.0), Some(70.0), None, None),
            (Some(0.0), "Couple 0162")
        );
        // - 90 km/h (1700 rpm, +34% gross torque of 320 Nm -> ~4.0 L/h = ~4.45 L/100 matching Fiat Tipo cluster!)
        let (c90_tq, src_tq) = estimate_diesel_fuel_lph_with_source(None, None, Some(34.0), Some(320.0), None, None, Some(1700.0), Some(90.0), None, None);
        assert_eq!(src_tq, "Couple 0162");
        let l100_tq = c90_tq.unwrap() / 90.0 * 100.0;
        assert!(l100_tq > 4.0 && l100_tq < 4.9, "0162 90 km/h L/100: {l100_tq}");

        // Tier 4: Calibrated Bosch EDC17 fallback (matching 4.3-4.7 L/100 @ 90 km/h cruise!)
        let idle = estimate_diesel_fuel_lph(None, Some(11.0), Some(2.0), Some(30.0), None, Some(820.0), None, Some(0.0), Some(0.0)).unwrap();
        assert!(idle > 0.38 && idle < 0.55, "unexpected idle diesel rate: {idle}");
        let cruise90 = estimate_diesel_fuel_lph_with_source(None, None, None, None, Some(28.0), Some(62.0), Some(1700.0), Some(90.0), Some(25.0), Some(0.48)).0.unwrap();
        let l100_90 = cruise90 / 90.0 * 100.0;
        assert!(l100_90 > 4.0 && l100_90 < 4.9, "unexpected 90 km/h cruise L/100: {l100_90}");
        let city50 = estimate_diesel_fuel_lph_with_source(None, None, None, None, Some(22.0), Some(56.0), Some(1500.0), Some(50.0), Some(18.0), Some(0.22)).0.unwrap();
        let l100_50 = city50 / 50.0 * 100.0;
        assert!(l100_50 > 3.8 && l100_50 < 5.5, "unexpected 50 km/h city L/100: {l100_50}");
        // Cruise Control active (pedal = 0%, rolling, load & boost pulling!):
        // - 90 km/h cruise -> ~4.4-4.6 L/100 (NEVER 0.0!)
        let (cc90, src_cc90) = estimate_diesel_fuel_lph_with_source(None, None, None, None, Some(28.0), Some(62.0), Some(1700.0), Some(90.0), Some(0.0), Some(0.48));
        assert_eq!(src_cc90, "Régulateur");
        let l100_cc90 = cc90.unwrap() / 90.0 * 100.0;
        assert!(l100_cc90 > 4.0 && l100_cc90 < 4.9, "unexpected 90 km/h cruise-control L/100: {l100_cc90}");
        // - 130 km/h motorway cruise -> ~5.5-6.5 L/100
        let (cc130, src_cc130) = estimate_diesel_fuel_lph_with_source(None, None, None, None, Some(45.0), Some(74.0), Some(2350.0), Some(130.0), Some(0.0), Some(0.85));
        assert_eq!(src_cc130, "Régulateur");
        let l100_cc130 = cc130.unwrap() / 130.0 * 100.0;
        assert!(l100_cc130 > 5.4 && l100_cc130 < 6.6, "unexpected 130 km/h cruise-control L/100: {l100_cc130}");
        // - Overrun fuel cut (pedal = 0% AND low load <= 24% AND low boost <= 0.12 bar) -> 0.0 L/h!
        assert_eq!(
            estimate_diesel_fuel_lph_with_source(None, None, None, None, Some(24.0), Some(18.0), Some(2000.0), Some(70.0), Some(0.0), Some(0.04)),
            (Some(0.0), "Coupure décél.")
        );
        assert_eq!(
            estimate_diesel_fuel_lph(None, Some(24.0), Some(2.0), Some(18.0), None, Some(2000.0), None, Some(70.0), Some(0.0)),
            Some(0.0)
        );
        // Engine stopped (rpm 0) -> 0.0 L/h!
        assert_eq!(
            estimate_diesel_fuel_lph(None, Some(5.0), Some(2.0), Some(20.0), None, Some(0.0), None, Some(0.0), Some(0.0)),
            Some(0.0)
        );
    }

    #[test]
    fn recognizes_vgate_obd_names() {
        assert!(is_likely_obd_name("IOS-Vlink"));
        assert!(is_likely_obd_name("Android-Vlink"));
        assert!(is_likely_obd_name("Vgate iCar Pro"));
        assert!(!is_likely_obd_name("iPhone de Aymene"));
    }

    #[test]
    fn decodes_gear_power_vin_and_fiat_uds_dpf() {
        assert_eq!(estimate_gear(0.0, 820.0), "N");
        assert_eq!(estimate_gear(30.0, 2000.0), "2");
        assert_eq!(estimate_gear(90.0, 2000.0), "5");
        assert_eq!(estimate_gear(130.0, 2400.0), "6");

        let (hp, nm) = estimate_diesel_power_torque(Some(10.0), Some(2000.0));
        assert!(hp.unwrap() > 40.0 && hp.unwrap() < 60.0);
        assert!(nm.unwrap() > 140.0 && nm.unwrap() < 200.0);

        let uds = parse_uds_22("62 18 E4 0F A0\r\n>", 0x18, 0xE4).unwrap();
        assert_eq!(uds, vec![0x0F, 0xA0]);

        let vin = parse_vin("014\r\n0: 49 02 01 5A 46 41\r\n1: 33 35 36 30 30 30 30\r\n2: 31 32 33 34 35 36 37\r\n>").unwrap();
        assert_eq!(vin, "ZFA35600001234567");

        // UDS Service 19 02 (59 02 FF <P1206 FTB=00 status=09 confirmed> <P0401 FTB=11 status=04 pending>)
        let uds_dtcs = parse_uds_1902("00B\r\n0: 59 02 FF 12 06 00\r\n1: 09 04 01 11 04 00 00\r\n>");
        assert_eq!(uds_dtcs.len(), 2);
        assert_eq!(uds_dtcs[0].code, "P1206");
        assert!(!uds_dtcs[0].pending);
        assert_eq!(uds_dtcs[1].code, "P0401");
        assert!(uds_dtcs[1].pending);

        // UDS ATH1 CAN header auto-discovery (29-bit FCA + 11-bit standard + negative response)
        let (hdr29, pay29) = extract_uds_can_reply("18DAF110027E00\r\n>", true).unwrap();
        assert_eq!(hdr29.as_deref(), Some("18DAF110"));
        assert_eq!(pay29, vec![0x7E, 0x00]);
        assert_eq!(uds_tx_from_rx_header("18DAF110", true).as_deref(), Some("DA10F1"));

        let (hdr11, pay11) = extract_uds_can_reply("7E8037F2231\r\n>", false).unwrap();
        assert_eq!(hdr11.as_deref(), Some("7E8"));
        assert_eq!(pay11, vec![0x7F, 0x22, 0x31]);
        assert_eq!(uds_tx_from_rx_header("7E8", false).as_deref(), Some("7E0"));

        assert!(extract_uds_can_reply("NO DATA\r\n>", true).is_none());
        assert!(extract_uds_can_reply("?\r\n>", false).is_none());
    }

    #[test]
    fn blackbox_ring_buffer_caps_at_600_and_roundtrips_json() {
        let mut bb = BlackboxState::default();
        for i in 0..650u64 {
            if bb.ring.len() >= 600 {
                bb.ring.pop_front();
            }
            bb.ring.push_back(BlackboxSample {
                t_ms: i * 100,
                spd: 72.5,
                rpm: 2100.0,
                g_lon: -0.74,
                g_lat: 0.08,
                g_tot: 0.74,
                pedal: Some(0.0),
                lat: Some(45.764),
                lon: Some(4.835),
            });
        }
        assert_eq!(bb.ring.len(), 600);
        assert_eq!(bb.ring.front().unwrap().t_ms, 5000);
        let rec = BlackboxRecord {
            summary: BlackboxSummary {
                id: "inc-1795900000".into(),
                captured_at: 1795900000,
                kind: "emergency_brake".into(),
                label: "Freinage d'urgence (-0.74 G)".into(),
                peak_g: 0.74,
                speed_kmh: 72.5,
                sample_count: bb.ring.len(),
                lat: Some(45.764),
                lon: Some(4.835),
            },
            samples: bb.ring.into_iter().collect(),
        };
        let encoded = serde_json::to_string(&rec).unwrap();
        let decoded: BlackboxRecord = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.summary.id, "inc-1795900000");
        assert_eq!(decoded.samples.len(), 600);
    }
}
