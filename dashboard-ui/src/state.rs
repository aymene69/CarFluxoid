//! Dashboard settings persistence, live vehicle/Pi telemetry, and CarPlay lifecycle control.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    net::TcpStream,
    os::unix::{fs::MetadataExt, net::UnixDatagram},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const VALID_SIZES: [(u32, u32); 3] = [(800, 480), (1280, 720), (1920, 1080)];
const BUNDLED_SPEEDCAM: &str = include_str!("../../assets/radars/speedcam.txt");

#[derive(Clone, Debug)]
pub struct Paths {
    pub settings: PathBuf,
    pub assets: PathBuf,
    pub runtime: PathBuf,
    pub bridge: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            settings: PathBuf::from("/var/lib/carfluxoid/settings"),
            assets: PathBuf::from("/opt/carfluxoid/assets"),
            runtime: PathBuf::from("/run/carfluxoid-ui"),
            bridge: PathBuf::from("/run/carfluxoid"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Telemetry {
    pub version: String,
    pub build: String,
    pub cpu_temp: String,
    pub gps_status: String,
    pub night_status: String,
    pub night_is_dark: bool,
    pub display_status: String,
}

#[derive(Clone, Debug)]
pub struct ObdHud {
    pub connected: bool,
    pub dpf_regen: bool,
    pub status: String,
    pub rpm: String,
    pub rpm_ratio: f32,
    pub speed: String,
    pub gear: String,
    pub shift_hint: String, // "up" | "down" | ""
    pub power_torque: String,
    pub boost: String,
    pub boost_ratio: f32,
    pub coolant: String,
    pub fuel: String,
    pub fuel_ratio: f32,
    pub battery: String,
    pub consumption: String,
    pub rail_egr: String,
    pub dtc_summary: String,
}

#[derive(Clone, Debug)]
pub struct PerfHud {
    pub fuel_type: String,     // "diesel" | "petrol"
    pub rpm_num: String,
    pub rpm_ratio: f32,        // 0..1 against 5000 (diesel) or 7000 (petrol)
    pub shift_urgent: bool,    // true when near redline or over cold-engine limit
    pub shift_reason: String,  // "FROID" | "ÉCO" | "SPORT" | "BAS RÉGIME" | ""
    pub speed_num: String,
    pub power_hp: String,
    pub torque_nm: String,
    pub pedal_pct: String,
    pub pedal_ratio: f32,
    pub coolant_state: String, // "cold" | "ready" | "hot" | ""
    pub coolant_label: String,
    pub g_lon: f32,
    pub g_lat: f32,
    pub g_total: f32,
    pub g_total_text: String,
    pub g_peak_text: String,
    pub g_axes_text: String,
    pub t_0_50: String,
    pub t_0_100: String,
    pub t_80_120: String,
    pub t_0_50_live: bool,
    pub t_0_100_live: bool,
    pub t_80_120_live: bool,
    pub vmax: String,
    // Voyage / Eco & Sante / Diag telemetry
    pub instant_l100: String,
    pub avg_l100: String,
    pub range_km: String,
    pub eco_score: String,
    pub trip_active: bool,
    pub trip_dist: String,
    pub trip_dur: String,
    pub dpf_soot: String,
    pub dpf_temp: String,
    pub rail_bar: String,
    pub egr_pct: String,
    pub lambda_val: String,
    pub oil_temp: String,
    pub intake_temp: String,
    pub dtc_count: i32,
    pub dtc_list: String,
    // Turbo Cool-Down timer, 12V Battery Cranking Health & Persistent Records
    pub turbo_cooldown_state: String, // "" | "hot" | "cool"
    pub turbo_cooldown_text: String,
    pub turbo_heat_ratio: f32,
    pub batt_health_state: String,    // "" | "good" | "warn" | "bad"
    pub batt_health_label: String,
    pub batt_crank_min: String,
    pub records_saved: bool,
    // F1 12-LED Shift Light + Cold Engine Guard + Live Trip Cost
    pub shift_led_level: i32,         // 0..=12 LEDs lit
    pub cold_engine: bool,            // true when coolant < 75 °C
    pub trip_cost_eur: String,        // e.g. "1,42 €"
}

#[derive(Clone, Debug, Default)]
pub struct StationHud {
    pub available: bool,
    pub name: String,
    pub price: String,
    pub dist: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Clone, Debug, Default)]
pub struct InfotainmentHud {
    pub cockpit_theme: String,        // "corsa" | "quadrifoglio" | "minimal"
    pub media_title: String,
    pub media_artist: String,
    pub media_app: String,
    pub media_playing: bool,
    pub media_active: bool,
    pub weather_temp: String,         // e.g. "14 °C"
    pub weather_icon: String,         // e.g. "☀️" | "⛅" | "🌧️"
    pub weather_detail: String,       // e.g. "Pluie 10 % · Lyon"
    pub weather_available: bool,
    pub fuel_price_label: String,     // e.g. "1,69 €/L"
    pub home_action_visible: bool,    // true when Portail/Garage webhook is configured & in range
    pub home_action_label: String,    // e.g. "Portail"
    pub phone_app_connected: bool,    // false -> remind user to open CarFluxoid on iPhone
    pub valet_active: bool,           // Mode Garagiste / Prêt actif sur le Pi
    pub stations: [StationHud; 3],    // Top 3 cheapest nearby Gazole stations synced from iPhone
}

#[derive(Clone, Debug, Default)]
pub struct AlertFlash {
    pub active: bool,
    pub severity: String, // "critical" | "warning" | "info"
    pub title: String,
    pub subtitle: String,
}

#[derive(Clone, Debug, Default)]
pub struct TripSummaryCard {
    pub active: bool,
    pub distance: String,     // e.g. "18,4 km"
    pub duration: String,     // e.g. "19 min"
    pub avg_l100: String,     // e.g. "5,2 L/100"
    pub cost_eur: String,     // e.g. "1,62 €"
    pub eco_score: i32,       // 0..=100
    pub g_peak: String,       // e.g. "0,36 G"
    pub vmax: String,         // e.g. "118 km/h"
    pub status_ok: bool,      // true => emerald "Turbo & FAP OK", false => amber warning
    pub status_label: String, // e.g. "Turbo & FAP OK"
}

#[derive(Clone, Debug, Default)]
pub struct RadarAlertHud {
    pub active: bool,
    pub overspeed: bool,
    pub kind: String,          // "fixe" | "section" | "redlight"
    pub kind_label: String,    // e.g. "RADAR FIXE · DOUBLE SENS"
    pub limit_text: String,    // e.g. "90" | "130" | "FEU" | "TR."
    pub distance_text: String, // e.g. "450 m"
    pub speed_text: String,    // e.g. "88 km/h"
    pub progress: f32,         // 0.0 -> 1.0 as car closes in
    pub db_count: i32,
}

#[derive(Clone, Debug, Default)]
pub struct SectionRadarHud {
    pub active: bool,
    pub overspeed: bool,
    pub avg_speed_text: String,  // e.g. "108 km/h"
    pub limit_text: String,      // e.g. "110"
    pub inst_speed_text: String, // e.g. "104 km/h"
    pub remaining_text: String,  // e.g. "SORTIE 2,1 km"
    pub progress: f32,           // 0.0 -> 1.0 across section
}

#[derive(Clone, Debug)]
struct RadarCam {
    id: i64,
    lat: f64,
    lon: f64,
    max_speed: Option<i32>,
    dir_type: u8,            // 0 = 360°, 1 = single direction (driving bearing), 2 = bidirectional axis
    azimut: Option<i32>,
    kind_code: &'static str, // "fixe" | "section" | "redlight"
    kind_label: String,
    dir_label: &'static str, // "" | "SENS UNIQUE" | "DOUBLE SENS"
}

#[derive(Clone, Debug)]
struct ActiveRadarState {
    cam_id: i64,
    hud: RadarAlertHud,
    entry_radius_m: f64,
    min_dist_m: f64,
    passing_until: Option<Instant>,
    last_seen: Instant,
}

#[derive(Clone, Debug)]
struct ActiveSectionState {
    #[allow(dead_code)]
    entry_cam_id: i64,
    exit_cam_id: Option<i64>,
    exit_lat: f64,
    exit_lon: f64,
    started_at: Instant,
    last_tick_at: Instant,
    last_lat: f64,
    last_lon: f64,
    distance_m: f64,
    target_limit_kmh: i32,
    last_overspeed_voice_at: Option<Instant>,
    hud: SectionRadarHud,
}

#[derive(Debug, Default)]
struct AlertMonitor {
    active: Option<(AlertFlash, Instant)>,
    active_radar: Option<ActiveRadarState>,
    active_section: Option<ActiveSectionState>,
    active_summary: Option<(TripSummaryCard, Instant)>,
    was_dpf_regen: bool,
    warm_armed: bool,
    warm_announced: bool,
    last_overheat_at: Option<Instant>,
    low_batt_since: Option<Instant>,
    last_low_batt_at: Option<Instant>,
    known_dtcs: BTreeSet<String>,
    dtc_ready: bool,
    clock_cache: Option<(String, Instant)>,
    // Automatic End-of-Trip Summary tracker (with Start&Stop guard)
    was_engine_running: bool,
    engine_off_since: Option<Instant>,
    had_active_trip: bool,
    trip_summary_shown_for_run: bool,
    snap_dist_km: f64,
    snap_dur_s: f64,
    snap_avg_l100: f64,
    snap_fuel_l: f64,
    snap_eco_score: i32,
    snap_vmax_kmh: f64,
    snap_g_peak: f64,
    snap_dpf_regen: bool,
    snap_turbo_hot: bool,
    // mtime-keyed cache for obd.json inside poll_alert_flash (avoids redundant disk reads)
    last_poll_mtime: Option<std::time::SystemTime>,
    last_poll_raw: String,
    // Autonomous Pi-side Lufop radar alerts (embedded speedcam.txt + live update override)
    radars: Vec<RadarCam>,
    radars_loaded: bool,
    radars_mtime: Option<std::time::SystemTime>,
    radars_checked_at: Option<Instant>,
    radar_last_dist: BTreeMap<i64, f64>,
    radar_last_alert: BTreeMap<i64, Instant>,
    last_radar_flash_at: Option<Instant>,
    last_prox_tick_at: Option<Instant>,
    last_overspeed_voice_at: Option<Instant>,
    last_gps_mtime: Option<std::time::SystemTime>,
    last_gps_raw: String,
    gps_heading_anchor: Option<(f64, f64, Instant)>,
    gps_derived_bearing: Option<(f64, Instant)>,
}

#[derive(Debug)]
struct PerfTracker {
    last_sample_at: Option<Instant>,
    last_speed_kmh: f64,
    smooth_g_lon: f64,
    smooth_g_lat: f64,
    g_peak: f64,
    vmax_kmh: f64,
    launch_armed: bool,
    launch_start: Option<Instant>,
    run_0_50_done: bool,
    best_0_50: Option<f64>,
    best_0_100: Option<f64>,
    reprise_armed: bool,
    reprise_start: Option<Instant>,
    best_80_120: Option<f64>,
    // Turbo Cool-Down tracker (runs continuously at 4 Hz even while CarPlay/Waze is on screen!)
    turbo_heat: f64,
    cooldown_remaining_s: f64,
    cooldown_done_until: Option<Instant>,
    cooldown_flash_pending: Option<AlertFlash>,
    last_turbo_tick: Option<Instant>,
    standstill_since: Option<Instant>,
    last_fallback_cooldown_at: Option<Instant>,
    // 12V Battery cranking & alternator health tracker
    batt_min_v: Option<f64>,
}

impl Default for PerfTracker {
    fn default() -> Self {
        Self {
            last_sample_at: None,
            last_speed_kmh: 0.0,
            smooth_g_lon: 0.0,
            smooth_g_lat: 0.0,
            g_peak: 0.0,
            vmax_kmh: 0.0,
            launch_armed: true,
            launch_start: None,
            run_0_50_done: false,
            best_0_50: None,
            best_0_100: None,
            reprise_armed: true,
            reprise_start: None,
            best_80_120: None,
            turbo_heat: 0.0,
            cooldown_remaining_s: 0.0,
            cooldown_done_until: None,
            cooldown_flash_pending: None,
            last_turbo_tick: None,
            standstill_since: None,
            last_fallback_cooldown_at: None,
            batt_min_v: None,
        }
    }
}

fn format_thousands(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::with_capacity(s.len() + 2);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

/// Zero-allocation lookup of `"key":` value slice inside a JSON string.
fn find_json_val<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let bytes = text.as_bytes();
    let klen = key.len();
    for (idx, _) in text.match_indices(key) {
        if idx == 0 || bytes[idx - 1] != b'"' {
            continue;
        }
        let after = idx + klen;
        if after + 1 >= bytes.len() || bytes[after] != b'"' {
            continue;
        }
        let mut p = after + 1;
        while p < bytes.len() && bytes[p].is_ascii_whitespace() {
            p += 1;
        }
        if p < bytes.len() && bytes[p] == b':' {
            return Some(text[p + 1..].trim_start());
        }
    }
    None
}

fn json_num(text: &str, key: &str) -> Option<f64> {
    let rest = find_json_val(text, key)?;
    if rest.starts_with("null") {
        return None;
    }
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-')
        .unwrap_or(rest.len());
    rest[..end].parse::<f64>().ok()
}

fn json_str<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let rest = find_json_val(text, key)?.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(&rest[..end])
}

fn json_bool(text: &str, key: &str) -> bool {
    find_json_val(text, key).is_some_and(|rest| rest.starts_with("true"))
}

fn extract_trip_num(text: &str, key: &str) -> Option<f64> {
    let start = text.find("\"active_trip\":")?;
    let sub = &text[start..];
    let end = sub.find('}')?;
    json_num(&sub[..=end], key)
}

fn extract_dtc_codes(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(pos) = text.find("\"dtcs\":") else {
        return out;
    };
    let rest = &text[pos + 7..];
    let Some(lb) = rest.find('[') else { return out; };
    let after = &rest[lb + 1..];
    let Some(rb) = after.find(']') else { return out; };
    let mut slice = &after[..rb];
    while let Some(cpos) = slice.find("\"code\":") {
        let after_code = slice[cpos + 7..].trim_start();
        if let Some(stripped) = after_code.strip_prefix('"') {
            if let Some(q) = stripped.find('"') {
                let code = stripped[..q].trim().to_ascii_uppercase();
                if !code.is_empty() && !out.contains(&code) {
                    out.push(code);
                }
                slice = &stripped[q + 1..];
                continue;
            }
        }
        break;
    }
    out
}

fn describe_dtc_fr(code: &str) -> &'static str {
    match code {
        "P0087" => "Pression rail carburant trop basse",
        "P0088" => "Pression rail carburant trop élevée",
        "P0101" => "Débitmètre d'air (MAF) incohérent",
        "P0115" | "P0116" => "Capteur température eau moteur",
        "P0201" => "Injecteur cylindre 1",
        "P0202" => "Injecteur cylindre 2",
        "P0203" => "Injecteur cylindre 3",
        "P0204" => "Injecteur cylindre 4",
        "P0234" => "Surpression turbo détectée",
        "P0299" => "Pression turbo insuffisante",
        "P0380" | "P0670" => "Circuit bougies de préchauffage",
        "P0401" => "Débit EGR insuffisant (vanne encrassée)",
        "P0402" => "Débit EGR excessif",
        "P0403" | "P0404" => "Commande / blocage vanne EGR",
        "P0562" => "Tension batterie trop basse",
        "P2002" => "Efficacité FAP sous le seuil",
        "P242F" => "Filtre à particules (FAP) colmaté",
        "P2452" | "P2453" | "P2454" | "P2455" => "Capteur pression différentielle FAP",
        "P2463" => "Accumulation suie FAP excessive",
        "P2563" => "Capteur position turbo VGT",
        _ if code.starts_with("U0") || code.starts_with("U1") => "Défaut communication bus CAN",
        _ if code.starts_with("P040") => "Système EGR",
        _ if code.starts_with("P24") => "Système FAP / échappement",
        _ => "Code défaut calculateur moteur",
    }
}

pub struct DashboardController {
    pub paths: Paths,
    pub active_page: String,
    pub perf_tab: String, // "corsa" | "voyage" | "sante"
    pub dtc_clear_armed: bool,
    pub diag_feedback: String,
    pub edit_target: String,
    pub draft: String,
    pub shift: bool,
    pub notice: String,
    pub size: (u32, u32),
    pub waiting_key: Option<((u32, u32), String)>,
    carplay_job: Option<Child>,
    auto_started_key: Option<(u64, i64, i64)>,
    auto_start_pending: Option<((u64, i64, i64), Instant)>,
    control_sock: Option<UnixDatagram>,
    perf: RefCell<PerfTracker>,
    alerts: RefCell<AlertMonitor>,
    options_cache: RefCell<(Option<std::time::SystemTime>, BTreeMap<String, String>)>,
    pub dry_run: bool,
}

impl DashboardController {
    pub fn new(paths: Paths, dry_run: bool) -> Self {
        let control_sock = if dry_run {
            None
        } else {
            UnixDatagram::unbound().ok()
        };
        let mut perf = PerfTracker::default();
        Self::load_perf_records(&paths.settings, &mut perf);
        Self {
            paths,
            active_page: "home".into(),
            perf_tab: "corsa".into(),
            dtc_clear_armed: false,
            diag_feedback: String::new(),
            edit_target: "wifi".into(),
            draft: String::new(),
            shift: false,
            notice: String::new(),
            size: (800, 480),
            waiting_key: None,
            carplay_job: None,
            auto_started_key: None,
            auto_start_pending: None,
            control_sock,
            perf: RefCell::new(perf),
            alerts: RefCell::new(AlertMonitor::default()),
            options_cache: RefCell::new((None, BTreeMap::new())),
            dry_run,
        }
    }

    fn load_perf_records(settings_dir: &Path, perf: &mut PerfTracker) {
        let Ok(text) = fs::read_to_string(settings_dir.join("perf-records.txt")) else {
            return;
        };
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let Ok(val) = v.trim().parse::<f64>() else { continue };
                match k.trim() {
                    "best_0_50" if (1.0..=30.0).contains(&val) => perf.best_0_50 = Some(val),
                    "best_0_100" if (2.5..=40.0).contains(&val) => perf.best_0_100 = Some(val),
                    "best_80_120" if (1.5..=40.0).contains(&val) => perf.best_80_120 = Some(val),
                    "vmax_kmh" if (1.0..=350.0).contains(&val) => perf.vmax_kmh = val,
                    "g_peak" if (0.01..=3.0).contains(&val) => perf.g_peak = val,
                    _ => {}
                }
            }
        }
    }

    fn save_perf_records(&self, perf: &PerfTracker) {
        let mut lines = Vec::new();
        if let Some(v) = perf.best_0_50 { lines.push(format!("best_0_50={v:.2}")); }
        if let Some(v) = perf.best_0_100 { lines.push(format!("best_0_100={v:.2}")); }
        if let Some(v) = perf.best_80_120 { lines.push(format!("best_80_120={v:.2}")); }
        if perf.vmax_kmh >= 1.0 { lines.push(format!("vmax_kmh={:.1}", perf.vmax_kmh)); }
        if perf.g_peak >= 0.05 { lines.push(format!("g_peak={:.3}", perf.g_peak)); }
        let body = format!("{}\n", lines.join("\n"));
        let _ = atomic_write(&self.paths.settings.join("perf-records.txt"), body.as_bytes(), false);
    }

    pub fn reset_perf(&self) {
        let mut p = self.perf.borrow_mut();
        let batt_min = p.batt_min_v;
        *p = PerfTracker::default();
        p.batt_min_v = batt_min;
        let _ = fs::remove_file(self.paths.settings.join("perf-records.txt"));
    }

    pub fn fuel_type(&self) -> String {
        match Self::read_trimmed(&self.paths.settings.join("fuel-type.txt")).as_deref() {
            Some("petrol") => "petrol".into(),
            _ => "diesel".into(),
        }
    }

    pub fn toggle_fuel_type(&self) {
        let next = if self.fuel_type() == "diesel" { "petrol" } else { "diesel" };
        let _ = atomic_write(&self.paths.settings.join("fuel-type.txt"), format!("{next}\n").as_bytes(), false);
    }

    fn compute_shift(
        fuel_type: &str,
        gear_num: Option<u8>,
        rpm_val: Option<f64>,
        speed_val: Option<f64>,
        pedal_val: Option<f64>,
        coolant_val: Option<f64>,
    ) -> (String, bool, String) {
        let (Some(g), Some(rpm)) = (gear_num, rpm_val) else {
            return (String::new(), false, String::new());
        };
        let spd = speed_val.unwrap_or(0.0);
        let pedal = pedal_val.unwrap_or(20.0);
        let cold = coolant_val.is_some_and(|c| c < 75.0);
        let is_diesel = fuel_type != "petrol";

        let (cold_up, eco_up, sport_up, urgent_up, down_rpm) = if is_diesel {
            // Fiat MultiJet Diesel: couple maxi dès 1750 tr, protège moteur froid & bi-masse
            (2000.0, 2150.0, 3200.0, 3800.0, 1300.0)
        } else {
            // Essence: plage plus large, zone rouge ~6500 tr
            (2500.0, 2800.0, 5500.0, 6100.0, 1500.0)
        };

        if (1..=5).contains(&g) {
            if cold && rpm >= cold_up {
                return ("up".into(), rpm >= cold_up + 300.0, "MOTEUR FROID".into());
            }
            let target_up = if pedal >= 65.0 { sport_up } else { eco_up };
            if rpm >= target_up {
                let urgent = rpm >= urgent_up;
                let reason = if urgent {
                    "ZONE ROUGE"
                } else if pedal >= 65.0 {
                    "SPORT"
                } else {
                    "ÉCO"
                };
                return ("up".into(), urgent, reason.into());
            }
        }
        if (2..=6).contains(&g) && spd >= 12.0 && rpm <= down_rpm {
            return ("down".into(), false, "SOUS-RÉGIME".into());
        }
        (String::new(), false, String::new())
    }

    pub fn read_trimmed(path: &Path) -> Option<String> {
        fs::read_to_string(path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub fn dimensions(&self) -> (u32, u32) {
        if let Some(raw) = Self::read_trimmed(&self.paths.bridge.join("video.sock.display")) {
            let mut parts = raw.split_whitespace();
            if let (Some(w), Some(h)) = (parts.next(), parts.next()) {
                if let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>()) {
                    if VALID_SIZES.contains(&(w, h)) {
                        return (w, h);
                    }
                }
            }
        }
        (800, 480)
    }

    /// Safe-area insets (per side, in logical 800x480 px) matching CarPlay's CP_VIEW_AREA margins.
    /// Reads columns 3 & 4 (margin_w, margin_h) from video.sock.display (e.g. "800 480 0 32" -> (0, 16)).
    pub fn safe_insets(&self) -> (f32, f32) {
        if let Some(raw) = Self::read_trimmed(&self.paths.bridge.join("video.sock.display")) {
            let parts: Vec<&str> = raw.split_whitespace().collect();
            if parts.len() >= 4 {
                if let (Ok(w), Ok(h), Ok(mw), Ok(mh)) = (
                    parts[0].parse::<f32>(),
                    parts[1].parse::<f32>(),
                    parts[2].parse::<f32>(),
                    parts[3].parse::<f32>(),
                ) {
                    if w > 0.0 && h > 0.0 {
                        let ix = ((mw * 0.5) * (800.0 / w)).clamp(0.0, 100.0);
                        let iy = ((mh * 0.5) * (480.0 / h)).clamp(0.0, 80.0);
                        return (ix, iy);
                    }
                }
            }
        }
        (0.0, 0.0)
    }

    pub fn read_obd_raw(&self) -> String {
        Self::read_trimmed(&self.paths.bridge.join("obd.json")).unwrap_or_default()
    }

    pub fn obd_hud(&self) -> ObdHud {
        let raw = self.read_obd_raw();
        self.obd_hud_from(&raw)
    }

    pub fn obd_hud_from(&self, raw: &str) -> ObdHud {
        if raw.is_empty() {
            return ObdHud {
                connected: false,
                dpf_regen: false,
                status: "Appairez via l'app CarFluxoid".into(),
                rpm: "—".into(),
                rpm_ratio: 0.0,
                speed: "—".into(),
                gear: "—".into(),
                shift_hint: String::new(),
                power_torque: "—".into(),
                boost: "—".into(),
                boost_ratio: 0.0,
                coolant: "—".into(),
                fuel: "—".into(),
                fuel_ratio: 0.0,
                battery: "—".into(),
                consumption: "—".into(),
                rail_egr: "—".into(),
                dtc_summary: "Aucun défaut".into(),
            };
        }
        let connected = json_bool(&raw, "connected");
        let dpf_regen = json_bool(&raw, "dpf_regen_active");
        let state = json_str(&raw, "state").unwrap_or("disconnected");
        let status = if dpf_regen {
            "REGEN FAP EN COURS — ne coupez pas".into()
        } else if connected {
            json_str(&raw, "adapter_name")
                .unwrap_or("Vgate connecté")
                .to_string()
        } else if state == "connecting" || state == "reconnecting" {
            "Connexion au boîtier…".into()
        } else {
            "Appairez via l'app CarFluxoid".into()
        };
        let rpm_val = json_num(&raw, "rpm");
        let speed_val = json_num(&raw, "speed_kmh");
        let boost_val = json_num(&raw, "boost_bar");
        let fuel_val = json_num(&raw, "fuel_level_pct");
        let hp_val = json_num(&raw, "power_hp");
        let nm_val = json_num(&raw, "torque_nm");
        let rail_val = json_num(&raw, "rail_bar");
        let egr_val = json_num(&raw, "egr_pct");
        let lam_val = json_num(&raw, "lambda");
        let dpf_temp = json_num(&raw, "dpf_temp_c");
        let gear_str = json_str(&raw, "gear").unwrap_or("—").to_string();
        let gear_num = gear_str.parse::<u8>().ok();
        let pedal_val = json_num(&raw, "pedal_pct").or_else(|| json_num(&raw, "throttle_pct"));
        let coolant_val = json_num(&raw, "coolant_c");
        let ft = self.fuel_type();
        let max_rpm = if ft == "petrol" { 7000.0 } else { 5000.0 };
        let (shift_hint, _, _) = Self::compute_shift(&ft, gear_num, rpm_val, speed_val, pedal_val, coolant_val);

        let power_torque = match (hp_val, nm_val) {
            (Some(hp), Some(nm)) => format!("{:.0} ch · {:.0} Nm", hp, nm),
            (Some(hp), None) => format!("{:.0} ch", hp),
            _ => "—".into(),
        };
        let rail_egr = match (rail_val, egr_val) {
            (Some(r), Some(e)) => format!("Rail {:.0} bar · EGR {:.0}%", r, e),
            (Some(r), None) => format!("Rail {:.0} bar", r),
            (None, Some(e)) => format!("EGR {:.0} %", e),
            (None, None) => "MultiJet OBD-II".into(),
        };
        let dtc_count = raw
            .find("\"dtcs\":[")
            .map(|i| {
                let slice = &raw[i + 8..];
                let end = slice.find(']').unwrap_or(0);
                slice[..end].matches("\"code\"").count()
            })
            .unwrap_or(0);
        ObdHud {
            connected,
            dpf_regen,
            status,
            rpm: rpm_val
                .map(|v| format!("{:.0} tr/min", v))
                .unwrap_or_else(|| "—".into()),
            rpm_ratio: rpm_val
                .map(|v| (v as f32 / max_rpm as f32).clamp(0.0, 1.0))
                .unwrap_or(0.0),
            speed: speed_val
                .map(|v| format!("{:.0} km/h", v))
                .unwrap_or_else(|| "—".into()),
            gear: gear_str,
            shift_hint,
            power_torque,
            boost: boost_val
                .map(|v| format!("{:+.2} bar", v))
                .unwrap_or_else(|| "—".into()),
            boost_ratio: boost_val
                .map(|v| ((v as f32 + 0.2) / 1.8).clamp(0.0, 1.0))
                .unwrap_or(0.0),
            coolant: json_num(&raw, "coolant_c")
                .map(|v| format!("{:.0} °C", v))
                .unwrap_or_else(|| "—".into()),
            fuel: fuel_val
                .map(|v| format!("{:.0} %", v))
                .unwrap_or_else(|| "—".into()),
            fuel_ratio: fuel_val
                .map(|v| (v as f32 / 100.0).clamp(0.0, 1.0))
                .unwrap_or(0.0),
            battery: json_num(&raw, "battery_v")
                .map(|v| format!("{:.1} V", v))
                .unwrap_or_else(|| "—".into()),
            consumption: json_num(&raw, "fuel_l_per_100km")
                .map(|v| format!("{:.1} L/100", v))
                .or_else(|| json_num(&raw, "fuel_rate_lph").map(|v| format!("{:.1} L/h", v)))
                .unwrap_or_else(|| "—".into()),
            rail_egr,
            dtc_summary: if dtc_count == 0 {
                match (dpf_temp, lam_val) {
                    (Some(t), Some(l)) => format!("FAP {:.0}°C · λ {:.2}", t, l),
                    (Some(t), None) => format!("FAP {:.0}°C · 0 défaut", t),
                    (None, Some(l)) => format!("λ {:.2} · 0 défaut", l),
                    (None, None) => "Aucun défaut".into(),
                }
            } else {
                format!("{dtc_count} défaut(s)")
            },
        }
    }

    pub fn perf_hud(&self) -> PerfHud {
        let raw = self.read_obd_raw();
        let fuel_price = self.fuel_price_eur();
        self.perf_hud_from(&raw, fuel_price)
    }

    pub fn perf_hud_from(&self, raw: &str, fuel_price: f64) -> PerfHud {
        let connected = json_bool(raw, "connected");
        let rpm_val = if connected { json_num(&raw, "rpm") } else { None };
        let speed_val = if connected { json_num(&raw, "speed_kmh") } else { None };
        let hp_val = if connected { json_num(&raw, "power_hp") } else { None };
        let nm_val = if connected { json_num(&raw, "torque_nm") } else { None };
        let pedal_val = if connected {
            json_num(&raw, "pedal_pct").or_else(|| json_num(&raw, "throttle_pct"))
        } else {
            None
        };
        let coolant_val = if connected { json_num(&raw, "coolant_c") } else { None };
        let json_g_lon = if connected { json_num(&raw, "g_lon") } else { None };
        let json_g_lat = if connected { json_num(&raw, "g_lat") } else { None };

        let mut p = self.perf.borrow_mut();
        let now = Instant::now();
        let spd = speed_val.unwrap_or(0.0).max(0.0);

        // Longitudinal & lateral G-force (direct from OBD/sim JSON, or derived from speed delta)
        if let Some(gl) = json_g_lon {
            p.smooth_g_lon = p.smooth_g_lon * 0.25 + gl.clamp(-1.5, 1.5) * 0.75;
        } else if let Some(prev_t) = p.last_sample_at {
            let dt = now.saturating_duration_since(prev_t).as_secs_f64();
            if dt >= 0.06 && dt <= 2.5 {
                let dv_ms = (spd - p.last_speed_kmh) / 3.6;
                let inst_g = (dv_ms / (dt * 9.81)).clamp(-1.3, 1.3);
                p.smooth_g_lon = p.smooth_g_lon * 0.45 + inst_g * 0.55;
            } else if dt > 2.5 {
                p.smooth_g_lon *= 0.5;
            }
        }
        if let Some(gt) = json_g_lat {
            p.smooth_g_lat = p.smooth_g_lat * 0.25 + gt.clamp(-1.5, 1.5) * 0.75;
        } else {
            p.smooth_g_lat *= 0.85;
        }
        if !connected || (spd < 0.5 && json_g_lon.is_none()) {
            p.smooth_g_lon *= 0.6;
            p.smooth_g_lat *= 0.6;
        }
        if p.smooth_g_lon.abs() < 0.015 { p.smooth_g_lon = 0.0; }
        if p.smooth_g_lat.abs() < 0.015 { p.smooth_g_lat = 0.0; }

        p.last_sample_at = Some(now);
        p.last_speed_kmh = spd;

        let mut records_dirty = false;
        let g_total = (p.smooth_g_lon * p.smooth_g_lon + p.smooth_g_lat * p.smooth_g_lat).sqrt();
        if g_total > p.g_peak + 0.02 {
            p.g_peak = g_total;
            records_dirty = true;
        }
        if spd > p.vmax_kmh + 0.5 {
            p.vmax_kmh = spd;
            records_dirty = true;
        }

        // 12V Battery cranking dip & alternator health monitor
        let batt_val = if connected { json_num(&raw, "battery_v") } else { None };
        if let Some(v) = batt_val {
            if (6.5..=16.5).contains(&v) {
                if p.batt_min_v.is_none_or(|m| v < m) {
                    p.batt_min_v = Some(v);
                }
            }
        }
        let (batt_health_state, batt_health_label) = match (batt_val, rpm_val.unwrap_or(0.0) >= 450.0, p.batt_min_v) {
            (Some(v), true, _) if v > 15.0 => ("bad".into(), format!("{v:.1} V · Surtension")),
            (Some(v), true, _) if v < 13.2 => ("warn".into(), format!("{v:.1} V · Alternateur faible")),
            (Some(v), _, Some(min_v)) if min_v < 9.5 => ("bad".into(), format!("{v:.1} V · Batt fatiguée")),
            (Some(v), _, Some(min_v)) if min_v < 10.3 => ("warn".into(), format!("{v:.1} V · Batt moyenne")),
            (Some(v), true, _) => ("good".into(), format!("{v:.1} V · Saine")),
            (Some(v), false, _) if v < 11.9 => ("bad".into(), format!("{v:.1} V · Batt déchargée")),
            (Some(v), false, _) => ("good".into(), format!("{v:.1} V · Repos OK")),
            _ => (String::new(), "—".into()),
        };
        let batt_crank_min = p
            .batt_min_v
            .map(|m| format!("Min {:.1} V", m))
            .unwrap_or_else(|| "Min —".into());

        // Update Turbo Cool-Down thermal tracker (also driven continuously from poll_alert_flash during CarPlay!)
        drop(p);
        self.update_turbo_cooldown(raw);
        let mut p = self.perf.borrow_mut();

        let (turbo_cooldown_state, turbo_cooldown_text) = if p.cooldown_remaining_s > 0.0 {
            (
                "hot".into(),
                format!(
                    "REFROIDISSEMENT TURBO · Patientez {:.0} s avant de couper",
                    p.cooldown_remaining_s.ceil()
                ),
            )
        } else if p.cooldown_done_until.is_some_and(|until| now < until) {
            (
                "cool".into(),
                "TURBO REFROIDI · Vous pouvez couper le moteur".into(),
            )
        } else {
            (String::new(), String::new())
        };

        // Launch timers: 0-50 & 0-100 km/h
        if spd <= 1.5 {
            p.launch_armed = true;
            p.launch_start = None;
            p.run_0_50_done = false;
        } else if p.launch_armed && p.launch_start.is_none() && spd >= 3.0 {
            p.launch_start = Some(now);
            p.run_0_50_done = false;
        } else if let Some(t0) = p.launch_start {
            let el = now.saturating_duration_since(t0).as_secs_f64();
            if el > 30.0 {
                p.launch_start = None;
                p.launch_armed = false;
            } else {
                if !p.run_0_50_done && spd >= 50.0 {
                    p.run_0_50_done = true;
                    if el >= 1.2 && p.best_0_50.is_none_or(|b| el < b) {
                        p.best_0_50 = Some(el);
                        records_dirty = true;
                    }
                }
                if spd >= 100.0 {
                    if el >= 3.5 && p.best_0_100.is_none_or(|b| el < b) {
                        p.best_0_100 = Some(el);
                        records_dirty = true;
                    }
                    p.launch_start = None;
                    p.launch_armed = false;
                }
            }
        }

        // Reprise timer: 80-120 km/h
        if spd <= 78.0 {
            p.reprise_armed = true;
            p.reprise_start = None;
        } else if p.reprise_armed && p.reprise_start.is_none() && spd >= 80.0 && spd < 88.0 {
            p.reprise_start = Some(now);
        } else if let Some(t0) = p.reprise_start {
            let el = now.saturating_duration_since(t0).as_secs_f64();
            if el > 30.0 {
                p.reprise_start = None;
                p.reprise_armed = false;
            } else if spd >= 120.0 {
                if el >= 2.0 && p.best_80_120.is_none_or(|b| el < b) {
                    p.best_80_120 = Some(el);
                    records_dirty = true;
                }
                p.reprise_start = None;
                p.reprise_armed = false;
            }
        }

        if records_dirty {
            self.save_perf_records(&p);
        }
        let records_saved = p.best_0_50.is_some()
            || p.best_0_100.is_some()
            || p.best_80_120.is_some()
            || p.vmax_kmh >= 5.0;

        let launch_el = p.launch_start.map(|t0| now.saturating_duration_since(t0).as_secs_f64());
        let reprise_el = p.reprise_start.map(|t0| now.saturating_duration_since(t0).as_secs_f64());

        let t_0_50_live = launch_el.is_some() && !p.run_0_50_done;
        let t_0_100_live = launch_el.is_some();
        let t_80_120_live = reprise_el.is_some();

        let t_0_50 = if t_0_50_live {
            format!("{:.1} s", launch_el.unwrap_or(0.0))
        } else if let Some(b) = p.best_0_50 {
            format!("{:.1} s", b)
        } else if p.launch_armed && spd <= 1.5 {
            "Prêt".into()
        } else {
            "—".into()
        };

        let t_0_100 = if t_0_100_live {
            format!("{:.1} s", launch_el.unwrap_or(0.0))
        } else if let Some(b) = p.best_0_100 {
            format!("{:.1} s", b)
        } else if p.launch_armed && spd <= 1.5 {
            "Prêt".into()
        } else {
            "—".into()
        };

        let t_80_120 = if let Some(el) = reprise_el {
            format!("{:.1} s", el)
        } else if let Some(b) = p.best_80_120 {
            format!("{:.1} s", b)
        } else {
            "Auto".into()
        };

        let (coolant_state, coolant_label) = match coolant_val {
            Some(c) if c >= 100.0 => ("hot".into(), format!("{:.0} °C · CHAUD", c)),
            Some(c) if c >= 75.0 => ("ready".into(), format!("{:.0} °C · PRÊT", c)),
            Some(c) => ("cold".into(), format!("{:.0} °C · FROID", c)),
            None => (String::new(), "Eau —".into()),
        };

        let ft = self.fuel_type();
        let max_rpm = if ft == "petrol" { 7000.0 } else { 5000.0 };
        let gear_num = json_str(&raw, "gear").and_then(|g| g.parse::<u8>().ok());
        let (_, shift_urgent, shift_reason) = Self::compute_shift(
            &ft,
            gear_num,
            rpm_val,
            speed_val,
            pedal_val,
            coolant_val,
        );
        let cold_engine = coolant_val.is_some_and(|c| c < 75.0);
        let shift_led_level: i32 = match rpm_val {
            Some(r) if cold_engine => {
                // Cold-engine protection scale: LEDs light gently from 1300 to 2500 rpm (turbo guard @ 2200)
                if r <= 1300.0 {
                    0
                } else {
                    (((r - 1300.0) / 1200.0) * 12.0).round().clamp(1.0, 12.0) as i32
                }
            }
            Some(r) => {
                // Warm F1 Shift Light scale: 1.6 MultiJet Diesel 2000..4200 rpm (or Petrol 3200..6500)
                let (lo, hi) = if ft == "petrol" {
                    (3200.0, 6500.0)
                } else {
                    (2000.0, 4200.0)
                };
                if r <= lo {
                    0
                } else {
                    (((r - lo) / (hi - lo)) * 12.0).round().clamp(1.0, 12.0) as i32
                }
            }
            None => 0,
        };
        let trip_cost_eur = extract_trip_num(raw, "fuel_used_l")
            .filter(|&l| l >= 0.01)
            .or_else(|| {
                let d = extract_trip_num(raw, "distance_km")?;
                let avg = extract_trip_num(raw, "avg_l_per_100km").unwrap_or(5.4);
                if d >= 0.1 { Some(d * avg / 100.0) } else { None }
            })
            .map(|l| format!("{:.2} €", l * fuel_price).replace('.', ","))
            .unwrap_or_else(|| "0,00 €".into());

        PerfHud {
            fuel_type: ft,
            rpm_num: rpm_val
                .map(|v| format_thousands(v.round() as i64))
                .unwrap_or_else(|| "—".into()),
            rpm_ratio: rpm_val
                .map(|v| (v as f32 / max_rpm as f32).clamp(0.0, 1.0))
                .unwrap_or(0.0),
            shift_urgent,
            shift_reason,
            speed_num: speed_val
                .map(|v| format!("{:.0}", v))
                .unwrap_or_else(|| "—".into()),
            power_hp: hp_val
                .map(|v| format!("{:.0} ch", v))
                .unwrap_or_else(|| "— ch".into()),
            torque_nm: nm_val
                .map(|v| format!("{:.0} Nm", v))
                .unwrap_or_else(|| "— Nm".into()),
            pedal_pct: pedal_val
                .map(|v| format!("{:.0} %", v))
                .unwrap_or_else(|| "—".into()),
            pedal_ratio: pedal_val
                .map(|v| (v as f32 / 100.0).clamp(0.0, 1.0))
                .unwrap_or(0.0),
            coolant_state,
            coolant_label,
            g_lon: p.smooth_g_lon as f32,
            g_lat: p.smooth_g_lat as f32,
            g_total: g_total as f32,
            g_total_text: format!("{:.2} G", g_total),
            g_peak_text: format!("{:.2} G", p.g_peak),
            g_axes_text: format!("Lon {:+.2} · Lat {:+.2}", p.smooth_g_lon, p.smooth_g_lat),
            t_0_50,
            t_0_100,
            t_80_120,
            t_0_50_live,
            t_0_100_live,
            t_80_120_live,
            vmax: if p.vmax_kmh >= 1.0 {
                format!("{:.0} km/h", p.vmax_kmh)
            } else {
                "—".into()
            },
            instant_l100: if connected {
                json_num(&raw, "fuel_l_per_100km")
                    .map(|v| format!("{:.1}", v))
                    .or_else(|| json_num(&raw, "fuel_rate_lph").map(|v| format!("{:.1}", v)))
                    .unwrap_or_else(|| "—".into())
            } else {
                "—".into()
            },
            avg_l100: extract_trip_num(&raw, "avg_l_per_100km")
                .map(|v| format!("{:.1} L/100", v))
                .unwrap_or_else(|| "—".into()),
            range_km: if connected {
                json_num(&raw, "fuel_level_pct")
                    .filter(|v| *v > 0.5)
                    .map(|pct| {
                        let avg = extract_trip_num(&raw, "avg_l_per_100km").unwrap_or(5.4).max(3.5);
                        let liters = 50.0 * (pct / 100.0);
                        format!("~{:.0} km", (liters / avg) * 100.0)
                    })
                    .unwrap_or_else(|| "—".into())
            } else {
                "—".into()
            },
            eco_score: extract_trip_num(&raw, "eco_score")
                .map(|v| format!("{:.0} / 100", v))
                .unwrap_or_else(|| "—".into()),
            trip_active: raw.contains("\"active_trip\":{") || raw.contains("\"active_trip\": {"),
            trip_dist: extract_trip_num(&raw, "distance_km")
                .map(|v| format!("{:.1} km", v))
                .unwrap_or_else(|| "0.0 km".into()),
            trip_dur: extract_trip_num(&raw, "duration_s")
                .map(|s| {
                    let mins = (s as u64) / 60;
                    if mins >= 60 {
                        format!("{}h{:02}", mins / 60, mins % 60)
                    } else {
                        format!("{mins} min")
                    }
                })
                .unwrap_or_else(|| "0 min".into()),
            dpf_soot: if connected {
                json_num(&raw, "dpf_soot_pct")
                    .map(|v| format!("{:.0} %", v))
                    .unwrap_or_else(|| "—".into())
            } else {
                "—".into()
            },
            dpf_temp: if connected {
                json_num(&raw, "dpf_temp_c")
                    .map(|v| format!("{:.0} °C", v))
                    .unwrap_or_else(|| "—".into())
            } else {
                "—".into()
            },
            rail_bar: if connected {
                json_num(&raw, "rail_bar")
                    .map(|v| format!("{:.0} bar", v))
                    .unwrap_or_else(|| "—".into())
            } else {
                "—".into()
            },
            egr_pct: if connected {
                json_num(&raw, "egr_pct")
                    .map(|v| format!("{:.0} %", v))
                    .unwrap_or_else(|| "—".into())
            } else {
                "—".into()
            },
            lambda_val: if connected {
                json_num(&raw, "lambda")
                    .map(|v| format!("{:.2}", v))
                    .unwrap_or_else(|| "—".into())
            } else {
                "—".into()
            },
            oil_temp: if connected {
                json_num(&raw, "oil_c")
                    .map(|v| format!("{:.0} °C", v))
                    .unwrap_or_else(|| "—".into())
            } else {
                "—".into()
            },
            intake_temp: if connected {
                json_num(&raw, "intake_c")
                    .map(|v| format!("{:.0} °C", v))
                    .unwrap_or_else(|| "—".into())
            } else {
                "—".into()
            },
            dtc_count: {
                let n = extract_dtc_codes(raw).len();
                n as i32
            },
            dtc_list: {
                let codes = extract_dtc_codes(raw);
                if codes.is_empty() {
                    "Aucun code défaut enregistré · Moteur sain".into()
                } else {
                    codes
                        .into_iter()
                        .take(3)
                        .map(|c| format!("{c} · {}", describe_dtc_fr(&c)))
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            },
            turbo_cooldown_state,
            turbo_cooldown_text,
            turbo_heat_ratio: (p.turbo_heat as f32 / 100.0).clamp(0.0, 1.0),
            batt_health_state,
            batt_health_label,
            batt_crank_min,
            records_saved,
            shift_led_level,
            cold_engine,
            trip_cost_eur,
        }
    }

    pub fn cockpit_theme(&self) -> String {
        match Self::read_trimmed(&self.paths.settings.join("cockpit-theme.txt")).as_deref() {
            Some("quadrifoglio") => "quadrifoglio".into(),
            Some("minimal") => "minimal".into(),
            _ => "corsa".into(),
        }
    }

    pub fn set_cockpit_theme(&mut self, theme: &str) {
        let norm = match theme {
            "quadrifoglio" => "quadrifoglio",
            "minimal" => "minimal",
            _ => "corsa",
        };
        let _ = atomic_write(&self.paths.settings.join("cockpit-theme.txt"), format!("{norm}\n").as_bytes(), true);
        self.notice = match norm {
            "quadrifoglio" => "Ambiance Alfa Quadrifoglio activée.".into(),
            "minimal" => "Mode Autoroute Nuit (Minimaliste) activé.".into(),
            _ => "Ambiance Corsa / Abarth activée.".into(),
        };
    }

    pub fn cycle_cockpit_theme(&mut self) {
        let next = match self.cockpit_theme().as_str() {
            "corsa" => "quadrifoglio",
            "quadrifoglio" => "minimal",
            _ => "corsa",
        };
        self.set_cockpit_theme(next);
    }

    pub fn fuel_price_eur(&self) -> f64 {
        let raw = Self::read_trimmed(&self.paths.bridge.join("infotainment.json"))
            .or_else(|| Self::read_trimmed(&self.paths.settings.join("infotainment.json")))
            .unwrap_or_default();
        json_num(&raw, "fuel_price_eur")
            .filter(|&p| (0.8..=4.0).contains(&p))
            .unwrap_or(1.69)
    }

    pub fn infotainment_hud(&self) -> InfotainmentHud {
        let theme = self.cockpit_theme();
        let media_raw = Self::read_trimmed(&self.paths.bridge.join("media.json")).unwrap_or_default();
        let (media_title, media_artist, media_app, media_playing, media_active) = if !media_raw.is_empty() {
            let title = json_str(&media_raw, "title").unwrap_or("").trim().to_string();
            let artist = json_str(&media_raw, "artist").unwrap_or("").trim().to_string();
            let app = json_str(&media_raw, "app").unwrap_or("CarPlay").trim().to_string();
            let playing = json_bool(&media_raw, "playing") || json_num(&media_raw, "state") == Some(2.0);
            let active = !title.is_empty();
            (
                if active { title } else { "Aucune lecture".into() },
                if !artist.is_empty() { artist } else { "Connectez votre iPhone".into() },
                if app.is_empty() { "CarPlay".into() } else { app },
                playing,
                active,
            )
        } else if self.dry_run {
            (
                "Midnight City".into(),
                "M83 · Hurry Up, We're Dreaming".into(),
                "Spotify".into(),
                true,
                true,
            )
        } else {
            (
                "En attente de lecture".into(),
                "Lancez Spotify ou Apple Music".into(),
                "CarPlay".into(),
                false,
                false,
            )
        };

        let info_raw = Self::read_trimmed(&self.paths.bridge.join("infotainment.json"))
            .or_else(|| Self::read_trimmed(&self.paths.settings.join("infotainment.json")))
            .unwrap_or_default();
        let price = json_num(&info_raw, "fuel_price_eur")
            .filter(|&p| (0.8..=4.0).contains(&p))
            .unwrap_or(1.69);
        let fuel_price_label = format!("{:.2} €/L", price).replace('.', ",");

        let (weather_temp, weather_icon, weather_detail, weather_available) = if let Some(temp) = json_num(&info_raw, "weather_temp_c") {
            let icon = json_str(&info_raw, "weather_icon").unwrap_or("⛅").to_string();
            let desc = json_str(&info_raw, "weather_desc").unwrap_or("").trim().to_string();
            let rain = json_num(&info_raw, "rain_prob_pct").map(|r| r.round() as i32);
            let city = json_str(&info_raw, "city").unwrap_or("").trim().to_string();
            let detail = match (rain, city.is_empty(), desc.is_empty()) {
                (Some(r), false, _) => format!("Pluie {r} % · {city}"),
                (Some(r), true, false) => format!("{desc} · Pluie {r} %"),
                (Some(r), true, true) => format!("Risque pluie {r} %"),
                (None, false, false) => format!("{desc} · {city}"),
                (None, true, false) => desc,
                _ => "Météo locale".into(),
            };
            (format!("{:.0} °C", temp.round()), icon, detail, true)
        } else if self.dry_run {
            ("14 °C".into(), "⛅".into(), "Pluie 15 % · Lyon".into(), true)
        } else {
            ("— °C".into(), "☁️".into(), "Synchro météo iPhone".into(), false)
        };

        let home_enabled = json_bool(&info_raw, "home_action_enabled");
        let home_geo_only = json_bool(&info_raw, "home_geofence_only");
        let home_near = json_bool(&info_raw, "home_near");
        let home_action_visible = if home_enabled {
            !home_geo_only || home_near
        } else {
            self.dry_run
        };
        let home_action_label = json_str(&info_raw, "home_action_label")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("Portail")
            .to_string();
        // Phone app heartbeat: present in /run/carfluxoid/infotainment.json (tmpfs, reset on Pi boot)
        // once the iPhone app opens and posts /api/infotainment during this drive.
        let bridge_info_present = self.paths.bridge.join("infotainment.json").is_file();
        let phone_ts = json_num(&info_raw, "phone_app_online_ts");
        let phone_app_connected = if self.dry_run && phone_ts.is_none() {
            true
        } else {
            bridge_info_present && phone_ts.is_some_and(|t| t > 1_700_000_000.0)
        };

        let valet_active = Self::read_trimmed(&self.paths.bridge.join("valet-active.txt"))
            .map(|s| s == "1" || s == "true")
            .unwrap_or(false);

        let parse_station = |idx: usize| -> StationHud {
            let k_name = format!("st{idx}_name");
            let k_price = format!("st{idx}_price");
            let k_dist = format!("st{idx}_dist");
            let k_lat = format!("st{idx}_lat");
            let k_lon = format!("st{idx}_lon");
            if let (Some(name), Some(price)) = (json_str(&info_raw, &k_name), json_num(&info_raw, &k_price)) {
                let dist = json_num(&info_raw, &k_dist).unwrap_or(0.0);
                StationHud {
                    available: !name.trim().is_empty() && price > 0.5,
                    name: name.trim().to_string(),
                    price: format!("{:.3} €/L", price).replace('.', ","),
                    dist: format!("{:.1} km", dist).replace('.', ","),
                    lat: json_num(&info_raw, &k_lat).unwrap_or(0.0),
                    lon: json_num(&info_raw, &k_lon).unwrap_or(0.0),
                }
            } else {
                StationHud::default()
            }
        };
        let mut stations = [parse_station(0), parse_station(1), parse_station(2)];
        if self.dry_run && !stations[0].available {
            stations = [
                StationHud { available: true, name: "TotalEnergies Access · Lyon 7e".into(), price: "1,589 €/L".into(), dist: "1,4 km".into(), lat: 45.745, lon: 4.835 },
                StationHud { available: true, name: "E.Leclerc · Villeurbanne".into(), price: "1,615 €/L".into(), dist: "2,8 km".into(), lat: 45.768, lon: 4.882 },
                StationHud { available: true, name: "Intermarché · Vénissieux".into(), price: "1,629 €/L".into(), dist: "3,9 km".into(), lat: 45.712, lon: 4.865 },
            ];
        }

        InfotainmentHud {
            cockpit_theme: theme,
            media_title,
            media_artist,
            media_app,
            media_playing,
            media_active,
            weather_temp,
            weather_icon,
            weather_detail,
            weather_available,
            fuel_price_label,
            home_action_visible,
            home_action_label,
            phone_app_connected,
            valet_active,
            stations,
        }
    }

    pub fn navigate_station(&mut self, idx: i32) {
        let info = self.infotainment_hud();
        let i = idx as usize;
        if i >= 3 || !info.stations[i].available {
            self.notice = "Aucune station sélectionnée.".into();
            return;
        }
        let st = &info.stations[i];
        if self.dry_run {
            self.notice = format!("Guidage Waze envoyé : {} (aperçu).", st.name);
            return;
        }
        let safe_label = st.name.replace('"', "").replace('\\', "");
        let body = format!(r#"{{"lat":{:.6},"lon":{:.6},"label":"{}"}}"#, st.lat, st.lon, safe_label);
        self.request_obd_post_json(
            "/api/nav/trigger",
            &body,
            &format!("Guidage Waze envoyé à l'iPhone : {}", st.name),
        );
        self.notice = self.diag_feedback.clone();
    }

    pub fn toggle_valet_mode(&mut self) {
        let active = self.infotainment_hud().valet_active;
        if self.dry_run {
            let next = !active;
            let _ = fs::write(self.paths.bridge.join("valet-active.txt"), if next { "1\n" } else { "0\n" });
            self.notice = if next {
                "Mode Garagiste activé (aperçu).".into()
            } else {
                "Mode Garagiste arrêté (aperçu).".into()
            };
            return;
        }
        if active {
            self.request_obd_post("/api/valet/stop", "Mode Garagiste arrêté · rapport prêt sur iPhone.");
        } else {
            self.request_obd_post("/api/valet/start", "Mode Garagiste activé · audit trajets & moteur froid actif.");
        }
        self.notice = self.diag_feedback.clone();
    }

    pub fn request_obd_post_json(&mut self, endpoint: &str, json_body: &str, ok_msg: &str) {
        if self.dry_run {
            self.diag_feedback = format!("{ok_msg} (aperçu)");
            return;
        }
        let req = format!(
            "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            json_body.len(),
            json_body
        );
        match TcpStream::connect_timeout(
            &"127.0.0.1:80".parse().unwrap(),
            Duration::from_millis(600),
        ) {
            Ok(mut stream) => {
                let _ = stream.set_write_timeout(Some(Duration::from_millis(600)));
                if stream.write_all(req.as_bytes()).is_ok() {
                    self.diag_feedback = ok_msg.into();
                } else {
                    self.diag_feedback = "Erreur envoi requête Pi.".into();
                }
            }
            Err(_) => {
                self.diag_feedback = "Service Pi indisponible.".into();
            }
        }
    }

    pub fn trigger_home_action(&mut self) {
        let label = self.infotainment_hud().home_action_label;
        if self.dry_run {
            self.notice = format!("Domotique « {label} » déclenchée (aperçu).");
            return;
        }
        self.request_obd_post("/api/home/trigger", &format!("Commande « {label} » envoyée à l'iPhone…"));
        self.notice = self.diag_feedback.clone();
    }

    pub fn capture_blackbox(&mut self) {
        if self.dry_run {
            self.notice = "Boîte Noire : 60 dernières secondes sauvegardées (aperçu).".into();
            self.diag_feedback = "Boîte Noire : 60 s sauvegardées (aperçu).".into();
            return;
        }
        self.request_obd_post("/api/blackbox/capture", "Boîte Noire : 60 dernières secondes sauvegardées.");
        self.notice = self.diag_feedback.clone();
    }

    pub fn media_control(&mut self, action: &str) {
        let code: u8 = match action {
            "prev" => 5,
            "next" => 4,
            _ => 3, // play/pause toggle
        };
        if self.dry_run {
            self.notice = match action {
                "prev" => "⏮ Piste précédente (aperçu).".into(),
                "next" => "⏭ Piste suivante (aperçu).".into(),
                _ => "⏯ Lecture / Pause (aperçu).".into(),
            };
            return;
        }
        let target = self.paths.bridge.join("video.sock.touch");
        if let Some(sock) = &self.control_sock {
            let _ = sock.send_to(&[0x20, code], &target);
        }
    }

    pub fn clock_time(&self) -> String {
        let mut am = self.alerts.borrow_mut();
        if let Some((ref cached, at)) = am.clock_cache {
            if at.elapsed() < Duration::from_secs(10) {
                return cached.clone();
            }
        }
        let formatted = format_local_hhmm().unwrap_or_else(|| "--:--".into());
        am.clock_cache = Some((formatted.clone(), Instant::now()));
        formatted
    }

    /// Reads real live Wi-Fi AP SSID & WPA2 passphrase (from /run/hostapd.conf or /data/radio.env)
    /// to build a standard scannable iPhone/Android Wi-Fi QR code payload.
    pub fn wifi_qr_payload(&self) -> String {
        let mut ssid = self.radio_name("wifi");
        let mut pass = String::new();
        if let Ok(conf) = fs::read_to_string("/run/hostapd.conf") {
            for line in conf.lines() {
                if let Some(v) = line.strip_prefix("ssid=") {
                    let s = v.trim();
                    if !s.is_empty() { ssid = s.to_string(); }
                } else if let Some(v) = line.strip_prefix("wpa_passphrase=") {
                    pass = v.trim().to_string();
                }
            }
        }
        if pass.is_empty() {
            if let Ok(env) = fs::read_to_string("/data/radio.env") {
                for line in env.lines() {
                    if let Some(v) = line.strip_prefix("AA_WIFI_PASSWORD=") {
                        pass = v.trim().to_string();
                    }
                }
            }
        }
        if pass.is_empty() {
            pass = "c@rfluxoid".into();
        }
        let esc = |s: &str| s.replace('\\', "\\\\").replace(';', "\\;").replace(':', "\\:");
        format!("WIFI:T:WPA;S:{};P:{};;", esc(&ssid), esc(&pass))
    }

    /// Continuous Turbo Cool-Down thermal tracker (called at 4 Hz from poll_alert_flash even when CarPlay/Waze is active!).
    /// Triggers immediately on Uconnect handbrake (`video.sock.parked == 1`) when `turbo_heat >= 35%`,
    /// OR automatically after 4 s stationary in Neutral (`gear == "N"`) when `turbo_heat >= 42%` (if the head unit
    /// doesn't forward handbrake state), with an 8-minute anti-spam guard so normal red lights never annoy the driver.
    fn update_turbo_cooldown(&self, raw: &str) {
        let now = Instant::now();
        let mut p = self.perf.borrow_mut();
        let dt_step = p
            .last_turbo_tick
            .map(|t| now.saturating_duration_since(t).as_secs_f64().clamp(0.0, 2.0))
            .unwrap_or(0.0);
        p.last_turbo_tick = Some(now);
        if dt_step <= 0.0 {
            return;
        }

        let connected = json_bool(raw, "connected");
        let rpm_now = if connected { json_num(raw, "rpm").unwrap_or(0.0) } else { 0.0 };
        let spd = if connected { json_num(raw, "speed_kmh").unwrap_or(0.0) } else { 0.0 };
        let boost_val = if connected { json_num(raw, "boost_bar").unwrap_or(0.0) } else { 0.0 };
        let gear_is_neutral = json_str(raw, "gear").is_none_or(|g| g == "N" || g.is_empty());

        let parked_flag = Self::read_trimmed(&self.paths.bridge.join("video.sock.parked"));
        let handbrake_engaged = parked_flag.as_deref() == Some("1");

        if connected && rpm_now >= 450.0 {
            let hard_driving = boost_val >= 0.70 || rpm_now >= 2700.0;
            if hard_driving && spd >= 18.0 {
                let gain = ((boost_val.max(0.0) * 2.1) + if rpm_now >= 3000.0 { 1.5 } else { 0.6 }) * dt_step;
                p.turbo_heat = (p.turbo_heat + gain).min(100.0);
                p.cooldown_remaining_s = 0.0;
                p.cooldown_done_until = None;
                p.standstill_since = None;
            } else if spd <= 1.5 {
                let since = *p.standstill_since.get_or_insert(now);
                let neutral_parked = !handbrake_engaged
                    && gear_is_neutral
                    && since.elapsed() >= Duration::from_secs(4)
                    && p.last_fallback_cooldown_at
                        .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(480));
                if p.cooldown_remaining_s > 0.0 {
                    p.cooldown_remaining_s = (p.cooldown_remaining_s - dt_step).max(0.0);
                    p.turbo_heat = (p.turbo_heat - dt_step * 2.5).max(0.0);
                    if p.cooldown_remaining_s <= 0.01 {
                        p.turbo_heat = 0.0;
                        p.cooldown_done_until = Some(now + Duration::from_secs(6));
                    }
                } else if (handbrake_engaged && p.turbo_heat >= 35.0)
                    || (neutral_parked && p.turbo_heat >= 42.0)
                {
                    let secs = (15.0 + (p.turbo_heat - 35.0) * 0.35).clamp(15.0, 35.0).round();
                    p.cooldown_remaining_s = secs;
                    p.cooldown_done_until = None;
                    if !handbrake_engaged {
                        p.last_fallback_cooldown_at = Some(now);
                    }
                    let reason = if handbrake_engaged {
                        format!("Frein à main serré · Laissez tourner {:.0} s avant de couper", secs)
                    } else {
                        format!("Arrêt après turbo chaud · Laissez tourner {:.0} s avant de couper", secs)
                    };
                    p.cooldown_flash_pending = Some(AlertFlash {
                        active: true,
                        severity: "warning".into(),
                        title: "REFROIDISSEMENT TURBO".into(),
                        subtitle: reason,
                    });
                } else {
                    p.turbo_heat = (p.turbo_heat - dt_step * 1.4).max(0.0);
                }
            } else {
                // Calm cruising cools turbo steadily
                p.standstill_since = None;
                p.turbo_heat = (p.turbo_heat - dt_step * 1.8).max(0.0);
                p.cooldown_remaining_s = 0.0;
            }
        } else {
            p.standstill_since = None;
            p.cooldown_remaining_s = 0.0;
            p.turbo_heat = (p.turbo_heat - dt_step * 3.5).max(0.0);
        }
    }

    /// Evaluates live OBD telemetry for critical CarPlay alert flashes (4.5 s overlay)
    /// AND automatic End-of-Trip Summary cards (15 s overlay at engine shutoff).
    /// Returns `(current_flash, optional_aa_control_event: Some(9)=SHOW or Some(10)=HIDE)`.
    pub fn poll_alert_flash(&self) -> (AlertFlash, Option<u8>) {
        let mut am = self.alerts.borrow_mut();
        let now = Instant::now();
        let mut ctrl_event: Option<u8> = None;

        // Auto-expire active alert flash after 4.5 seconds
        if let Some((_, started)) = am.active {
            if started.elapsed() >= Duration::from_millis(4500) {
                am.active = None;
                if am.active_summary.is_none() && am.active_radar.is_none() {
                    ctrl_event = Some(10); // ALERT_FLASH_HIDE -> return to CarPlay
                }
            }
        }

        // Auto-expire passing radar HUD after its 2 s hold (even if GPS paused), or stale HUD after 6 s
        if let Some(ref ar) = am.active_radar {
            if ar.passing_until.is_some_and(|until| now >= until) {
                am.active_radar = None;
                am.last_prox_tick_at = None;
                am.last_overspeed_voice_at = None;
                if am.active.is_none() && am.active_summary.is_none() {
                    ctrl_event = Some(13);
                }
            } else if ar.last_seen.elapsed() >= Duration::from_secs(6) {
                am.active_radar = None;
                if am.active.is_none() && am.active_summary.is_none() {
                    ctrl_event = Some(10);
                }
            }
        }

        // Auto-expire active End-of-Trip Summary after 15 seconds
        if let Some((_, started)) = am.active_summary {
            if started.elapsed() >= Duration::from_secs(15) {
                am.active_summary = None;
                if am.active.is_none() {
                    ctrl_event = Some(10);
                }
            }
        }

        // Check pending Turbo Cool-Down flash generated by perf_hud()
        if let Some(flash) = self.perf.borrow_mut().cooldown_flash_pending.take() {
            am.active = Some((flash.clone(), now));
            return (flash, Some(9));
        }

        // Check manual test flash trigger written by POST /api/alert/test or POST /api/alert/custom
        let trigger_path = self.paths.bridge.join("alert-test.txt");
        if trigger_path.exists() {
            if let Ok(text) = fs::read_to_string(&trigger_path) {
                let _ = fs::remove_file(&trigger_path);
                let mut parts = text.trim().splitn(3, '|');
                let severity = parts.next().unwrap_or("critical").to_string();
                let title = parts.next().unwrap_or("RÉGÉNÉRATION FAP EN COURS").to_string();
                let subtitle = parts
                    .next()
                    .unwrap_or("Échappement 624 °C · Ne coupez pas le moteur !")
                    .to_string();
                let is_radar = title.contains("ZONE DE DANGER") || title.contains("RADAR");
                if is_radar
                    && am
                        .last_radar_flash_at
                        .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(15))
                {
                    // Pi already flashed this radar natively from synced Lufop radars.tsv -> skip duplicate.
                } else {
                    if is_radar {
                        am.last_radar_flash_at = Some(now);
                    }
                    let flash = AlertFlash {
                        active: true,
                        severity,
                        title,
                        subtitle,
                    };
                    am.active = Some((flash.clone(), now));
                    return (flash, Some(9));
                }
            }
        }

        // Check manual End-of-Trip Summary test trigger (POST /api/trip-summary/test)
        let summary_trigger = self.paths.bridge.join("trip-summary-test.txt");
        if summary_trigger.exists() {
            let _ = fs::remove_file(&summary_trigger);
            let fuel_price = self.fuel_price_eur();
            let card = build_trip_summary_card(
                if am.snap_dist_km >= 0.3 { am.snap_dist_km } else { 18.4 },
                if am.snap_dur_s >= 30.0 { am.snap_dur_s } else { 1140.0 },
                if am.snap_avg_l100 > 0.5 { am.snap_avg_l100 } else { 5.2 },
                if am.snap_fuel_l > 0.02 { am.snap_fuel_l } else { 0.96 },
                if am.snap_eco_score > 0 { am.snap_eco_score } else { 86 },
                if am.snap_g_peak > 0.05 { am.snap_g_peak } else { 0.36 },
                if am.snap_vmax_kmh >= 5.0 { am.snap_vmax_kmh } else { 118.0 },
                fuel_price,
                am.snap_dpf_regen,
                am.snap_turbo_hot,
            );
            am.active_summary = Some((card, now));
            return (am.active.as_ref().map(|(f, _)| f.clone()).unwrap_or_default(), Some(9));
        }

        // Only re-read obd.json when its mtime actually changed (saves ~95% disk reads on Pi Zero 2 W!)
        let obd_path = self.paths.bridge.join("obd.json");
        let cur_mtime = fs::metadata(&obd_path).and_then(|m| m.modified()).ok();
        if cur_mtime != am.last_poll_mtime {
            am.last_poll_mtime = cur_mtime;
            am.last_poll_raw = Self::read_trimmed(&obd_path).unwrap_or_default();
        }
        let raw_owned = std::mem::take(&mut am.last_poll_raw);
        let raw = raw_owned.as_str();
        // Keep Turbo Cool-Down thermal tracker running continuously even when CarPlay/Waze is on screen!
        self.update_turbo_cooldown(raw);
        if am.active.is_none() {
            if let Some(flash) = self.perf.borrow_mut().cooldown_flash_pending.take() {
                am.active = Some((flash.clone(), now));
                am.last_poll_raw = raw_owned;
                return (flash, Some(9));
            }
        }
        let connected = json_bool(raw, "connected");
        let rpm = if connected { json_num(raw, "rpm").unwrap_or(0.0) } else { 0.0 };
        let spd = if connected { json_num(raw, "speed_kmh").unwrap_or(0.0) } else { 0.0 };
        let batt = if connected { json_num(raw, "battery_v") } else { None };
        let trip_active_now = raw.contains("\"active_trip\":{") || raw.contains("\"active_trip\": {");

        // Automatic End-of-Trip Summary tracking (with Start&Stop guard)
        if connected && rpm >= 450.0 {
            // Engine running (or restarted from Start&Stop): dismiss any summary immediately
            if am.active_summary.take().is_some() && am.active.is_none() {
                ctrl_event = Some(10);
            }
            am.was_engine_running = true;
            am.engine_off_since = None;
            am.trip_summary_shown_for_run = false;

            if trip_active_now {
                am.had_active_trip = true;
                if let Some(d) = extract_trip_num(raw, "distance_km") { am.snap_dist_km = d; }
                if let Some(s) = extract_trip_num(raw, "duration_s") { am.snap_dur_s = s; }
                if let Some(a) = extract_trip_num(raw, "avg_l_per_100km") { am.snap_avg_l100 = a; }
                if let Some(f) = extract_trip_num(raw, "fuel_used_l") { am.snap_fuel_l = f; }
                if let Some(e) = extract_trip_num(raw, "eco_score") { am.snap_eco_score = e.round() as i32; }
                if let Some(v) = extract_trip_num(raw, "max_speed_kmh") { am.snap_vmax_kmh = am.snap_vmax_kmh.max(v); }
            }
            am.snap_vmax_kmh = am.snap_vmax_kmh.max(spd);
            let (gp, turbo_hot) = {
                let p = self.perf.borrow();
                (p.g_peak, p.turbo_heat >= 24.0 || p.cooldown_remaining_s > 0.0)
            };
            am.snap_g_peak = am.snap_g_peak.max(gp);
            am.snap_dpf_regen = json_bool(raw, "dpf_regen_active");
            am.snap_turbo_hot = turbo_hot;
        } else if am.was_engine_running && !am.trip_summary_shown_for_run {
            // Engine stopped or ECU link dropped after ignition OFF
            let real_trip = am.snap_dist_km >= 0.3 || am.snap_dur_s >= 45.0;
            let trip_just_finalized = am.had_active_trip && !trip_active_now;
            let off_since = *am.engine_off_since.get_or_insert(now);
            let ignition_off_likely = !connected || batt.is_some_and(|v| v < 12.75);
            let sustained_shutoff = spd < 1.0 && off_since.elapsed() >= Duration::from_millis(2500) && ignition_off_likely;

            if real_trip && (trip_just_finalized || sustained_shutoff) {
                let fuel_price = self.fuel_price_eur();
                let card = build_trip_summary_card(
                    am.snap_dist_km,
                    am.snap_dur_s,
                    am.snap_avg_l100,
                    am.snap_fuel_l,
                    am.snap_eco_score,
                    am.snap_g_peak,
                    am.snap_vmax_kmh,
                    fuel_price,
                    am.snap_dpf_regen,
                    am.snap_turbo_hot,
                );
                am.active_summary = Some((card, now));
                am.trip_summary_shown_for_run = true;
                am.had_active_trip = false;
                am.was_engine_running = false;
                // Reset snapshot accumulators so the next drive on the same Pi boot starts fresh
                am.snap_dist_km = 0.0;
                am.snap_dur_s = 0.0;
                am.snap_avg_l100 = 0.0;
                am.snap_fuel_l = 0.0;
                am.snap_eco_score = 0;
                am.snap_g_peak = 0.0;
                am.snap_vmax_kmh = 0.0;
                ctrl_event = Some(9); // Show summary card cleanly over CarPlay with soft chime
            }
        }

        if connected {
            let dpf_regen = json_bool(raw, "dpf_regen_active");
            let coolant = json_num(raw, "coolant_c");
            let dtcs: BTreeSet<String> = extract_dtc_codes(raw).into_iter().collect();

            let mut candidate: Option<AlertFlash> = None;

            // 1. FAP Regen rising & falling edges (visual only, no voice)
            if dpf_regen && !am.was_dpf_regen {
                let t = json_num(raw, "dpf_temp_c")
                    .map(|c| format!("Échappement {:.0} °C · Ne coupez pas le moteur !", c))
                    .unwrap_or_else(|| "Ne coupez pas le moteur jusqu'à la fin !".into());
                candidate = Some(AlertFlash {
                    active: true,
                    severity: "critical".into(),
                    title: "RÉGÉNÉRATION FAP EN COURS".into(),
                    subtitle: t,
                });
            } else if !dpf_regen && am.was_dpf_regen {
                candidate = Some(AlertFlash {
                    active: true,
                    severity: "info".into(),
                    title: "RÉGÉNÉRATION FAP TERMINÉE".into(),
                    subtitle: "Nettoyage complet · Vous pouvez couper le moteur".into(),
                });
            }
            am.was_dpf_regen = dpf_regen;

            // 2. Engine Warm (80 °C) & Overheat (>= 102 °C)
            if let Some(c) = coolant {
                if c < 68.0 {
                    am.warm_armed = true;
                    if c < 55.0 { am.warm_announced = false; }
                } else if c >= 80.0 && am.warm_armed && !am.warm_announced && candidate.is_none() {
                    am.warm_armed = false;
                    am.warm_announced = true;
                    candidate = Some(AlertFlash {
                        active: true,
                        severity: "info".into(),
                        title: "MOTEUR À TEMPÉRATURE".into(),
                        subtitle: format!("Liquide de refroidissement à {:.0} °C · Moteur prêt", c),
                    });
                }
                if c >= 102.0 && am.last_overheat_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(90)) {
                    am.last_overheat_at = Some(now);
                    candidate = Some(AlertFlash {
                        active: true,
                        severity: "critical".into(),
                        title: "SURCHAUFFE MOTEUR !".into(),
                        subtitle: format!("Température eau critique : {:.0} °C · Ralentissez !", c),
                    });
                }
            }

            // 3. Low alternator voltage while running (< 12.6 V sustained 6 s -> real alternator/belt fault)
            if let Some(v) = batt {
                if rpm >= 450.0 && v > 6.0 && v < 12.6 {
                    let since = *am.low_batt_since.get_or_insert(now);
                    if since.elapsed() >= Duration::from_secs(6)
                        && am.last_low_batt_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(300))
                        && candidate.is_none()
                    {
                        am.last_low_batt_at = Some(now);
                        candidate = Some(AlertFlash {
                            active: true,
                            severity: "critical".into(),
                            title: "DÉFAUT ALTERNATEUR / BATTERIE".into(),
                            subtitle: format!("Tension critique moteur tournant : {:.2} V (< 12,6 V)", v),
                        });
                    }
                } else {
                    am.low_batt_since = None;
                }
            }

            // 4. New DTC detected
            if !am.dtc_ready {
                am.known_dtcs = dtcs;
                am.dtc_ready = true;
            } else {
                if let Some(new_code) = dtcs.difference(&am.known_dtcs).next().cloned() {
                    candidate = Some(AlertFlash {
                        active: true,
                        severity: "critical".into(),
                        title: format!("NOUVEAU DÉFAUT : {new_code}"),
                        subtitle: describe_dtc_fr(&new_code).into(),
                    });
                }
                am.known_dtcs = dtcs;
            }

            if let Some(flash) = candidate {
                am.active = Some((flash, now));
                ctrl_event = Some(9); // ALERT_FLASH_SHOW (silent visual overlay)
            }
        }

        // Autonomous Pi-side Lufop Radar Alert evaluation (100% on the Pi, works even over CarPlay/Waze!)
        if am.active.is_none() {
            let need_reload = !am.radars_loaded
                || am
                    .radars_checked_at
                    .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(5));
            if need_reload {
                am.radars_checked_at = Some(now);
                let bridge_sc = self.paths.bridge.join("speedcam.txt");
                let persist_sc = self
                    .paths
                    .settings
                    .parent()
                    .map(|p| p.join("speedcam.txt"))
                    .unwrap_or_else(|| PathBuf::from("/var/lib/carfluxoid/speedcam.txt"));
                let override_path = if bridge_sc.exists() {
                    Some(bridge_sc)
                } else if persist_sc.exists() {
                    Some(persist_sc)
                } else {
                    None
                };
                if let Some(src_path) = override_path {
                    if let Ok(mtime) = fs::metadata(&src_path).and_then(|m| m.modified()) {
                        if !am.radars_loaded || am.radars_mtime != Some(mtime) {
                            if let Ok(txt) = fs::read_to_string(&src_path) {
                                let parsed = parse_speedcam_txt(&txt);
                                if !parsed.is_empty() {
                                    am.radars = parsed;
                                    am.radars_mtime = Some(mtime);
                                    am.radars_loaded = true;
                                    am.radar_last_dist.clear();
                                }
                            }
                        }
                    }
                }
                if !am.radars_loaded {
                    am.radars = parse_speedcam_txt(BUNDLED_SPEEDCAM);
                    am.radars_loaded = true;
                }
            }
            if !am.radars.is_empty() {
                let gps_path = self.paths.bridge.join("video.sock.gps.json");
                let gps_meta = fs::metadata(&gps_path).ok();
                let gps_fresh = gps_meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|mt| mt.elapsed().ok())
                    .is_some_and(|age| age <= Duration::from_secs(12));
                if gps_fresh {
                    let g_mtime = gps_meta.and_then(|m| m.modified().ok());
                    if g_mtime != am.last_gps_mtime {
                        am.last_gps_mtime = g_mtime;
                        am.last_gps_raw = Self::read_trimmed(&gps_path).unwrap_or_default();
                    }
                    let gps_raw = am.last_gps_raw.as_str();
                    if let (Some(lat), Some(lon)) = (json_num(gps_raw, "lat"), json_num(gps_raw, "lon")) {
                        if lat != 0.0 || lon != 0.0 {
                            let gps_spd = json_num(gps_raw, "speed_kmh").unwrap_or(0.0);
                            let eff_spd = if connected && spd > 0.5 { spd } else { gps_spd };
                            let am_ref = &mut *am;
                            // Always derive true ground-track heading from real GPS displacement (>= 8 m).
                            // Many OEM head units (including Fiat Uconnect VP2) omit, zero, or mis-scale
                            // Android Auto LocationData.bearing_e6, so movement-derived heading is the
                            // single authoritative direction source for DIRTYPE=1/2 filtering.
                            if let Some((a_lat, a_lon, _)) = am_ref.gps_heading_anchor {
                                let moved_m = radar_haversine_m(a_lat, a_lon, lat, lon);
                                if (8.0..=500.0).contains(&moved_m) {
                                    let derived = radar_bearing_deg(a_lat, a_lon, lat, lon);
                                    am_ref.gps_derived_bearing = Some((derived, now));
                                    am_ref.gps_heading_anchor = Some((lat, lon, now));
                                } else if moved_m > 500.0 {
                                    am_ref.gps_heading_anchor = Some((lat, lon, now));
                                    am_ref.gps_derived_bearing = None;
                                }
                            } else {
                                am_ref.gps_heading_anchor = Some((lat, lon, now));
                            }
                            let bearing = am_ref
                                .gps_derived_bearing
                                .filter(|(_, at)| now.saturating_duration_since(*at) <= Duration::from_secs(60))
                                .map(|(b, _)| b);
                            let had_radar = am_ref.active_radar.is_some();
                            let (ev, voice_prompt) = update_live_radar_hud(
                                &am_ref.radars,
                                &mut am_ref.active_radar,
                                &mut am_ref.active_section,
                                &mut am_ref.radar_last_dist,
                                &mut am_ref.radar_last_alert,
                                &mut am_ref.last_prox_tick_at,
                                &mut am_ref.last_overspeed_voice_at,
                                lat,
                                lon,
                                eff_spd,
                                bearing,
                                now,
                            );
                            if let Some(vp) = voice_prompt {
                                let delay = if ev == Some(11) || ev == Some(12) { 380 } else { 0 };
                                crate::radar_voice::speak_async(self.paths.bridge.clone(), vp, delay);
                            }
                            if matches!(ev, Some(11) | Some(12) | Some(14) | Some(15)) {
                                if ev == Some(11) || ev == Some(12) {
                                    am_ref.last_radar_flash_at = Some(now);
                                }
                                ctrl_event = ev;
                            } else if ev == Some(13) && had_radar && am_ref.active_summary.is_none() {
                                ctrl_event = Some(13);
                            }

                            // Track live average speed across an active Radar Tronçon (TYPE 4)
                            let radar_busy = am_ref.active_radar.is_some();
                            let (sec_ev, sec_voice) = update_active_section(
                                &mut am_ref.active_section,
                                &mut am_ref.radar_last_alert,
                                lat,
                                lon,
                                eff_spd,
                                bearing,
                                radar_busy,
                                now,
                            );
                            if let Some(vp) = sec_voice {
                                let delay = if sec_ev == Some(13) { 260 } else { 0 };
                                crate::radar_voice::speak_async(self.paths.bridge.clone(), vp, delay);
                            }
                            if ctrl_event.is_none() && sec_ev == Some(13) {
                                ctrl_event = Some(13);
                            }
                        }
                    }
                }
            }
        }

        am.last_poll_raw = raw_owned;
        let current = am
            .active
            .as_ref()
            .map(|(f, _)| f.clone())
            .unwrap_or_default();
        (current, ctrl_event)
    }

    pub fn active_alert_flash(&self) -> AlertFlash {
        let am = self.alerts.borrow();
        am.active
            .as_ref()
            .map(|(f, _)| f.clone())
            .unwrap_or_default()
    }

    pub fn active_radar_alert(&self) -> RadarAlertHud {
        let am = self.alerts.borrow();
        if let Some(ref ar) = am.active_radar {
            ar.hud.clone()
        } else {
            RadarAlertHud {
                db_count: am.radars.len() as i32,
                ..Default::default()
            }
        }
    }

    pub fn active_section_radar(&self) -> SectionRadarHud {
        let am = self.alerts.borrow();
        am.active_section
            .as_ref()
            .map(|s| s.hud.clone())
            .unwrap_or_default()
    }

    pub fn cycle_section_limit(&mut self) {
        let mut am = self.alerts.borrow_mut();
        if let Some(ref mut sec) = am.active_section {
            sec.target_limit_kmh = next_section_limit_kmh(sec.target_limit_kmh);
            sec.hud.limit_text = sec.target_limit_kmh.to_string();
            let elapsed_s = sec.started_at.elapsed().as_secs_f64();
            let avg_kmh = if elapsed_s >= 1.0 && sec.distance_m >= 5.0 {
                (sec.distance_m / elapsed_s) * 3.6
            } else {
                sec.hud
                    .avg_speed_text
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(0.0)
            };
            sec.hud.overspeed = avg_kmh > f64::from(sec.target_limit_kmh) + 2.0;
        }
    }

    pub fn dismiss_section_radar(&mut self) {
        self.alerts.borrow_mut().active_section = None;
    }

    pub fn trigger_demo_section_radar(&mut self, overspeed: bool) {
        let now = Instant::now();
        let (avg, inst, lim) = if overspeed {
            (116, 118, 110)
        } else {
            (107, 104, 110)
        };
        let hud = SectionRadarHud {
            active: true,
            overspeed,
            avg_speed_text: format!("{avg} km/h"),
            limit_text: lim.to_string(),
            inst_speed_text: format!("{inst} km/h"),
            remaining_text: "SORTIE 2,1 km".into(),
            progress: 0.42,
        };
        self.alerts.borrow_mut().active_section = Some(ActiveSectionState {
            entry_cam_id: 1,
            exit_cam_id: Some(2),
            exit_lat: 0.0,
            exit_lon: 0.0,
            started_at: now,
            last_tick_at: now,
            last_lat: 0.0,
            last_lon: 0.0,
            distance_m: 1520.0,
            target_limit_kmh: lim,
            last_overspeed_voice_at: None,
            hud,
        });
    }

    pub fn active_trip_summary(&self) -> TripSummaryCard {
        let am = self.alerts.borrow();
        am.active_summary
            .as_ref()
            .map(|(s, _)| s.clone())
            .unwrap_or_default()
    }

    pub fn dismiss_trip_summary(&mut self) {
        let mut am = self.alerts.borrow_mut();
        let had = am.active_summary.take().is_some();
        let still_alert = am.active.is_some();
        drop(am);
        if had && !still_alert {
            self.shell_action(10);
        }
    }

    pub fn trigger_demo_trip_summary(&mut self, dpf_interrupted: bool) {
        let card = build_trip_summary_card(
            18.4,
            1140.0,
            5.2,
            0.96,
            86,
            0.36,
            118.0,
            self.fuel_price_eur(),
            dpf_interrupted,
            false,
        );
        self.alerts.borrow_mut().active_summary = Some((card, Instant::now()));
    }

    pub fn dismiss_alert_flash(&mut self) {
        let mut am = self.alerts.borrow_mut();
        let had_alert = am.active.take().is_some();
        let had_radar = am.active_radar.take().is_some();
        drop(am);
        if had_alert || had_radar {
            self.shell_action(10);
        }
    }

    pub fn trigger_test_flash(&mut self) {
        let flash = AlertFlash {
            active: true,
            severity: "critical".into(),
            title: "RÉGÉNÉRATION FAP EN COURS".into(),
            subtitle: "Échappement 624 °C · Ne coupez pas le moteur ! (Test Flash 4 s)".into(),
        };
        self.alerts.borrow_mut().active = Some((flash, Instant::now()));
        self.shell_action(9);
    }

    pub fn request_obd_post(&mut self, endpoint: &str, ok_msg: &str) {
        if self.dry_run {
            self.diag_feedback = format!("{ok_msg} (aperçu)");
            return;
        }
        let req = format!(
            "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        match TcpStream::connect_timeout(
            &"127.0.0.1:80".parse().unwrap(),
            Duration::from_millis(600),
        ) {
            Ok(mut stream) => {
                let _ = stream.set_write_timeout(Some(Duration::from_millis(600)));
                if stream.write_all(req.as_bytes()).is_ok() {
                    self.diag_feedback = ok_msg.into();
                } else {
                    self.diag_feedback = "Erreur envoi requête OBD.".into();
                }
            }
            Err(_) => {
                self.diag_feedback = "Service OBD indisponible.".into();
            }
        }
    }

    pub fn oem_name(&self) -> String {
        Self::read_trimmed(&self.paths.settings.join("name.txt"))
            .filter(|s| valid_radio_name(s))
            .unwrap_or_else(|| "Autoradio".into())
    }

    pub fn radio_name(&self, kind: &str) -> String {
        let default = if kind == "wifi" {
            "CarFluxoid-Pi_AP"
        } else {
            "CarFluxoid"
        };
        Self::read_trimmed(&self.paths.settings.join(format!("{kind}-name.txt")))
            .unwrap_or_else(|| default.into())
    }

    fn read_options(&self) -> BTreeMap<String, String> {
        let path = self.paths.settings.join("options.txt");
        let cur_mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        let mut cache = self.options_cache.borrow_mut();
        if cur_mtime.is_some() && cache.0 == cur_mtime {
            return cache.1.clone();
        }
        let mut map = BTreeMap::new();
        if let Ok(content) = fs::read_to_string(&path) {
            for line in content.lines() {
                if let Some((k, v)) = line.split_once('=') {
                    map.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
        }
        cache.0 = cur_mtime;
        cache.1 = map.clone();
        map
    }

    pub fn option(&self, key: &str, fallback: &str) -> String {
        let path = self.paths.settings.join("options.txt");
        let cur_mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        let mut cache = self.options_cache.borrow_mut();
        if cur_mtime.is_none() || cache.0 != cur_mtime {
            let mut map = BTreeMap::new();
            if let Ok(content) = fs::read_to_string(&path) {
                for line in content.lines() {
                    if let Some((k, v)) = line.split_once('=') {
                        map.insert(k.trim().to_string(), v.trim().to_string());
                    }
                }
            }
            cache.0 = cur_mtime;
            cache.1 = map;
        }
        cache
            .1
            .get(key)
            .cloned()
            .unwrap_or_else(|| fallback.to_string())
    }

    pub fn set_option(&mut self, key: &str, value: &str) {
        self.cancel_pending_auto_start();
        let mut map = self.read_options();
        map.insert(key.to_string(), value.to_string());
        let mut out = String::new();
        for (k, v) in &map {
            out.push_str(k);
            out.push('=');
            out.push_str(v);
            out.push('\n');
        }
        if let Err(err) = atomic_write(&self.paths.settings.join("options.txt"), out.as_bytes(), true)
        {
            self.notice = format!("Erreur sauvegarde : {err}");
        } else {
            let new_mtime = fs::metadata(self.paths.settings.join("options.txt"))
                .and_then(|m| m.modified())
                .ok();
            *self.options_cache.borrow_mut() = (new_mtime, map);
            self.notice = "Réglage enregistré · redémarrez CarPlay pour appliquer.".into();
        }
    }

    pub fn auto_start_enabled(&self) -> bool {
        matches!(self.option("auto_start", "true").as_str(), "true" | "1")
    }

    pub fn telemetry(&self) -> Telemetry {
        let version = option_env!("CARFLUXOID_VERSION")
            .map(|v| format!("v{v}"))
            .unwrap_or_else(|| "v1.0.2".into());
        let build = option_env!("CARFLUXOID_BUILD")
            .unwrap_or("local")
            .to_string();

        let cpu_temp = Self::read_trimmed(Path::new("/sys/class/thermal/thermal_zone0/temp"))
            .and_then(|s| s.parse::<f64>().ok())
            .map(|mc| format!("{:.1} °C", mc / 1000.0))
            .unwrap_or_else(|| {
                if self.dry_run {
                    "42.3 °C".into()
                } else {
                    "—".into()
                }
            });

        let (night_status, night_is_dark) =
            match Self::read_trimmed(&self.paths.bridge.join("video.sock.night")).as_deref() {
                Some("1") => ("Nuit".into(), true),
                Some("0") => ("Jour".into(), false),
                _ => {
                    if self.dry_run {
                        ("Nuit (auto)".into(), true)
                    } else {
                        ("Auto".into(), true)
                    }
                }
            };

        let gps_status = Self::read_trimmed(&self.paths.bridge.join("video.sock.gps_cp"))
            .or_else(|| {
                Self::read_trimmed(&self.paths.bridge.join("video.sock.gps"))
                    .map(|_| "Fix voiture".into())
            })
            .unwrap_or_else(|| {
                if self.dry_run {
                    "Fix actif".into()
                } else {
                    "En attente".into()
                }
            });

        let (w, h) = self.dimensions();
        Telemetry {
            version,
            build,
            cpu_temp,
            gps_status,
            night_status,
            night_is_dark,
            display_status: format!("{w} × {h}"),
        }
    }

    pub fn effective_day_mode(&self, tel: &Telemetry) -> bool {
        match self.option("theme", "auto").as_str() {
            "day" => true,
            "night" => false,
            _ => !tel.night_is_dark,
        }
    }

    pub fn cancel_pending_auto_start(&mut self) {
        if let Some((key, _)) = self.auto_start_pending.take() {
            self.auto_started_key = Some(key);
        }
    }

    pub fn shell_action(&mut self, value: u8) {
        if self.dry_run {
            self.notice = match value {
                5 => "CarPlay démarré (mode aperçu).".into(),
                6 => "Retour à l’autoradio (mode aperçu).".into(),
                7 => "Redémarrage CarPlay (mode aperçu).".into(),
                8 => "Retour au menu.".into(),
                _ => String::new(),
            };
            return;
        }
        let target = self.paths.bridge.join("video.sock.control");
        if let Some(sock) = &self.control_sock {
            if sock.send_to(&[value], &target).is_err() {
                self.notice = "Connexion à l’autoradio en cours…".into();
            }
        }
    }

    pub fn start_carplay(&mut self, restart: bool) {
        self.cancel_pending_auto_start();
        if self.dry_run {
            self.active_page = "home".into();
            self.shell_action(if restart { 7 } else { 5 });
            return;
        }
        let running = self
            .carplay_job
            .as_mut()
            .and_then(|c| c.try_wait().ok().flatten())
            .is_none()
            && self.carplay_job.is_some();

        if !running {
            let mut cmd = Command::new("/opt/carfluxoid/bin/start-ap-trial.sh");
            if restart {
                cmd.arg("--restart");
            }
            cmd.stdin(Stdio::null());
            match cmd.spawn() {
                Ok(child) => self.carplay_job = Some(child),
                Err(err) => {
                    eprintln!("DASHBOARD_CARPLAY_START_FAILED {err}");
                    self.notice = "Impossible de lancer le Wi-Fi CarFluxoid.".into();
                    return;
                }
            }
        }
        self.active_page = "home".into();
        self.shell_action(if restart { 7 } else { 5 });
    }

    pub fn check_carplay_job(&mut self) -> bool {
        let Some(child) = self.carplay_job.as_mut() else {
            return false;
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                self.carplay_job = None;
                if status.success() {
                    return false;
                }
                eprintln!(
                    "DASHBOARD_CARPLAY_START_FAILED exit={:?}",
                    status.code()
                );
                self.shell_action(8);
                self.notice = "Le Wi-Fi ou le récepteur CarPlay n’a pas démarré.".into();
                true
            }
            Ok(None) => false,
            Err(_) => {
                self.carplay_job = None;
                false
            }
        }
    }

    fn display_session_key(&self) -> Option<(u64, i64, i64)> {
        let display_file = self.paths.bridge.join("video.sock.display");
        let control_file = self.paths.bridge.join("video.sock.control");
        let meta = fs::metadata(&display_file).ok()?;
        if !control_file.exists() {
            return None;
        }
        Some((meta.ino(), meta.mtime(), meta.mtime_nsec()))
    }

    pub fn maybe_auto_start(&mut self) -> bool {
        if self.dry_run || !self.auto_start_enabled() {
            return false;
        }
        let Some(key) = self.display_session_key() else {
            self.auto_start_pending = None;
            return false;
        };
        if self.auto_started_key == Some(key) {
            return false;
        }
        let now = Instant::now();
        match self.auto_start_pending {
            Some((pending_key, started)) if pending_key == key => {
                if now.duration_since(started) < Duration::from_secs(2) {
                    return false;
                }
            }
            _ => {
                self.auto_start_pending = Some((key, now));
                return false;
            }
        }
        self.auto_started_key = Some(key);
        self.auto_start_pending = None;
        println!("DASHBOARD_AUTO_START head_unit=connected");
        self.start_carplay(false);
        let (w, h) = self.dimensions();
        !self
            .paths
            .runtime
            .join(format!("dashboard-wait-{w}x{h}.h264"))
            .is_file()
    }

    pub fn open_editor(&mut self, kind: &str) {
        self.cancel_pending_auto_start();
        self.notice.clear();
        self.edit_target = kind.to_string();
        self.draft = self.radio_name(kind);
        self.shift = false;
        self.active_page = "keyboard".into();
    }

    pub fn save_editor(&mut self) {
        let name = self.draft.trim().to_string();
        if !valid_radio_name(&name) {
            self.notice = "Nom invalide · 1 à 32 caractères (A-Z, 0-9, . _ -)".into();
            return;
        }
        let file = self
            .paths
            .settings
            .join(format!("{}-name.txt", self.edit_target));
        if let Err(err) = atomic_write(&file, format!("{name}\n").as_bytes(), true) {
            self.notice = format!("Erreur d’enregistrement : {err}");
            return;
        }
        self.active_page = "network".into();
        self.notice = "Nom enregistré · actif au prochain démarrage.".into();
    }
}

/// Fast in-process local HH:MM clock via POSIX `localtime_r` (avoids fork/exec of `date` on Pi Zero 2 W).
fn format_local_hhmm() -> Option<String> {
    #[repr(C)]
    struct RawTm {
        tm_sec: i32,
        tm_min: i32,
        tm_hour: i32,
        tm_mday: i32,
        tm_mon: i32,
        tm_year: i32,
        tm_wday: i32,
        tm_yday: i32,
        tm_isdst: i32,
        _extra: [i64; 4], // Covers tm_gmtoff + tm_zone on glibc, musl, and macOS
    }
    unsafe extern "C" {
        fn localtime_r(timep: *const i64, result: *mut RawTm) -> *mut RawTm;
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    let mut tm = RawTm {
        tm_sec: 0, tm_min: 0, tm_hour: 0, tm_mday: 0, tm_mon: 0,
        tm_year: 0, tm_wday: 0, tm_yday: 0, tm_isdst: 0, _extra: [0; 4],
    };
    let ptr = unsafe { localtime_r(&secs, &mut tm) };
    if ptr.is_null() || !(0..=23).contains(&tm.tm_hour) || !(0..=59).contains(&tm.tm_min) {
        return None;
    }
    Some(format!("{:02}:{:02}", tm.tm_hour, tm.tm_min))
}

#[allow(clippy::too_many_arguments)]
fn build_trip_summary_card(
    dist_km: f64,
    dur_s: f64,
    avg_l100: f64,
    fuel_l: f64,
    eco_score: i32,
    g_peak: f64,
    vmax_kmh: f64,
    fuel_price: f64,
    dpf_interrupted: bool,
    turbo_hot: bool,
) -> TripSummaryCard {
    let mins = (dur_s.max(0.0) as u64) / 60;
    let duration = if mins >= 60 {
        format!("{}h{:02}", mins / 60, mins % 60)
    } else if mins >= 1 {
        format!("{mins} min")
    } else {
        format!("{} s", dur_s.round().max(1.0) as u64)
    };
    let eff_fuel = if fuel_l >= 0.01 {
        fuel_l
    } else {
        dist_km * (if avg_l100 > 0.5 { avg_l100 } else { 5.4 }) / 100.0
    };
    let cost_eur = format!("{:.2} €", eff_fuel * fuel_price).replace('.', ",");
    let distance = format!("{:.1} km", dist_km).replace('.', ",");
    let avg = if avg_l100 > 0.5 {
        format!("{:.1} L/100", avg_l100).replace('.', ",")
    } else {
        "—".into()
    };
    let g_text = format!("{:.2} G", g_peak).replace('.', ",");
    let vmax = if vmax_kmh >= 1.0 {
        format!("{:.0} km/h", vmax_kmh)
    } else {
        "—".into()
    };
    let (status_ok, status_label) = if dpf_interrupted {
        (false, "FAP interrompu · Finissez au prochain trajet".into())
    } else if turbo_hot {
        (false, "Turbo chaud · Refroidissement recommandé".into())
    } else {
        (true, "Turbo & FAP OK".into())
    };
    TripSummaryCard {
        active: true,
        distance,
        duration,
        avg_l100: avg,
        cost_eur,
        eco_score: eco_score.clamp(0, 100),
        g_peak: g_text,
        vmax,
        status_ok,
        status_label,
    }
}

pub fn valid_radio_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'.' | b'_' | b'-'))
}

pub fn atomic_write(path: &Path, data: &[u8], durable: bool) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.flush()?;
        if durable {
            f.sync_all()?;
        }
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Parses Lufop iGO / Mappy EURO+ `speedcam.txt` (`X,Y,TYPE,SPEED,DIRTYPE,DIRECTION`).
fn parse_speedcam_txt(txt: &str) -> Vec<RadarCam> {
    let mut out = Vec::with_capacity(8192);
    for (idx, line) in txt.lines().take(30_000).enumerate() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with('X') || l.starts_with('x') {
            continue;
        }
        let mut cols = l.split(',');
        let Some(lon) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else { continue };
        let Some(lat) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else { continue };
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) || (lat == 0.0 && lon == 0.0) {
            continue;
        }
        let type_code = cols.next().and_then(|s| s.trim().parse::<i32>().ok()).unwrap_or(1);
        let raw_spd = cols.next().and_then(|s| s.trim().parse::<i32>().ok()).unwrap_or(0);
        let dir_type = cols.next().and_then(|s| s.trim().parse::<i32>().ok()).unwrap_or(0);
        let raw_dir = cols.next().and_then(|s| s.trim().parse::<i32>().ok()).unwrap_or(0);

        let (kind_code, kind_label) = match type_code {
            4 => ("section", "RADAR TRONÇON"),
            69 | 3 | 11 => ("redlight", "RADAR FEU ROUGE"),
            2 => ("redlight", "FEU ROUGE + VITESSE"),
            5 | 12 => ("fixe", "ZONE MOBILE"),
            6 => ("redlight", "PASSAGE À NIVEAU"),
            7 | 15 => ("fixe", "RADAR TUNNEL"),
            _ => ("fixe", "RADAR FIXE"),
        };
        let max_speed = if (20..=140).contains(&raw_spd) { Some(raw_spd) } else { None };
        let (dir_type_u8, dir_label, azimut) = match dir_type {
            1 => (1u8, "SENS UNIQUE", Some(raw_dir.rem_euclid(360))),
            2 => (2u8, "DOUBLE SENS", Some(raw_dir.rem_euclid(360))),
            _ => (0u8, "", None),
        };
        out.push(RadarCam {
            id: (idx as i64) + 1,
            lat,
            lon,
            max_speed,
            dir_type: dir_type_u8,
            azimut,
            kind_code,
            kind_label: kind_label.into(),
            dir_label,
        });
    }
    out
}

fn build_radar_hud(cam: &RadarCam, dist_m: f64, entry_radius_m: f64, speed_kmh: f64, db_count: usize) -> RadarAlertHud {
    let overspeed = cam.max_speed.is_some_and(|lim| speed_kmh > f64::from(lim) + 3.0);
    let limit_text = if let Some(lim) = cam.max_speed {
        lim.to_string()
    } else if cam.kind_code == "redlight" {
        "FEU".into()
    } else if cam.kind_code == "section" {
        "TR.".into()
    } else {
        "!".into()
    };
    let kind_label = if cam.dir_label.is_empty() {
        cam.kind_label.clone()
    } else {
        format!("{} · {}", cam.kind_label, cam.dir_label)
    };
    let rounded_m = if dist_m >= 100.0 {
        (((dist_m / 10.0).round() as i32) * 10).max(10)
    } else {
        (dist_m.round() as i32).max(0)
    };
    let progress = (1.0 - (dist_m / entry_radius_m.max(100.0))).clamp(0.0, 1.0) as f32;
    RadarAlertHud {
        active: true,
        overspeed,
        kind: cam.kind_code.into(),
        kind_label,
        limit_text,
        distance_text: format!("{rounded_m} m"),
        speed_text: format!("{:.0} km/h", speed_kmh.max(0.0)),
        progress,
        db_count: db_count as i32,
    }
}

fn radar_haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let r = 6_371_000.0;
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat * 0.5).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlon * 0.5).sin().powi(2);
    2.0 * r * a.sqrt().min(1.0).asin()
}

fn radar_bearing_deg(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let p1 = lat1.to_radians();
    let p2 = lat2.to_radians();
    let dl = (lon2 - lon1).to_radians();
    let y = dl.sin() * p2.cos();
    let x = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos();
    (y.atan2(x).to_degrees() + 360.0) % 360.0
}

fn radar_angle_delta(a: f64, b: f64) -> f64 {
    let mut d = (b - a + 540.0) % 360.0 - 180.0;
    if d < -180.0 {
        d += 360.0;
    }
    d
}

fn infer_section_limit_kmh(explicit_limit: Option<i32>, entry_speed_kmh: f64) -> i32 {
    if let Some(lim) = explicit_limit.filter(|&v| (20..=140).contains(&v)) {
        return lim;
    }
    if entry_speed_kmh < 60.0 {
        50
    } else if entry_speed_kmh < 76.0 {
        70
    } else if entry_speed_kmh < 86.0 {
        80
    } else if entry_speed_kmh < 100.0 {
        90
    } else if entry_speed_kmh < 120.0 {
        110
    } else {
        130
    }
}

fn next_section_limit_kmh(current: i32) -> i32 {
    match current {
        ..=55 => 70,
        56..=75 => 80,
        76..=85 => 90,
        86..=95 => 110,
        96..=115 => 130,
        _ => 50,
    }
}

fn format_section_dist(dist_m: f64) -> String {
    if dist_m >= 1000.0 {
        format!("{:.1} km", dist_m / 1000.0).replace('.', ",")
    } else {
        let m = (((dist_m / 10.0).round() as i32) * 10).max(0);
        format!("{m} m")
    }
}

fn find_section_exit_cam<'a>(
    radars: &'a [RadarCam],
    entry_cam: &RadarCam,
    car_lat: f64,
    car_lon: f64,
    bearing_deg: Option<f64>,
) -> Option<(&'a RadarCam, f64)> {
    let mut best: Option<(&RadarCam, f64)> = None;
    for cam in radars {
        if cam.kind_code != "section" || cam.id == entry_cam.id {
            continue;
        }
        if (cam.lat - car_lat).abs() > 0.16 || (cam.lon - car_lon).abs() > 0.24 {
            continue;
        }
        let d = radar_haversine_m(car_lat, car_lon, cam.lat, cam.lon);
        if !(300.0..=16_000.0).contains(&d) {
            continue;
        }
        if let Some(b) = bearing_deg {
            let to_exit = radar_bearing_deg(car_lat, car_lon, cam.lat, cam.lon);
            if radar_angle_delta(b, to_exit).abs() > 65.0 {
                continue;
            }
            if let Some(az) = cam.azimut {
                let raw_diff = radar_angle_delta(b, f64::from(az)).abs();
                if cam.dir_type == 1 && raw_diff > 65.0 {
                    continue;
                } else if cam.dir_type == 2 {
                    let axis_diff = raw_diff.min((180.0 - raw_diff).abs());
                    if axis_diff > 65.0 {
                        continue;
                    }
                }
            }
        }
        if best.is_none_or(|(_, bd)| d < bd) {
            best = Some((cam, d));
        }
    }
    best
}

fn start_section_tracking(
    radars: &[RadarCam],
    entry_cam: &RadarCam,
    lat: f64,
    lon: f64,
    speed_kmh: f64,
    bearing_deg: Option<f64>,
    now: Instant,
) -> ActiveSectionState {
    let target_limit_kmh = infer_section_limit_kmh(entry_cam.max_speed, speed_kmh);
    let paired = find_section_exit_cam(radars, entry_cam, lat, lon, bearing_deg);
    let (exit_cam_id, exit_lat, exit_lon, remaining_text) = if let Some((ec, d)) = paired {
        (Some(ec.id), ec.lat, ec.lon, format!("SORTIE {}", format_section_dist(d)))
    } else {
        (None, 0.0, 0.0, "PARCOURU 0 m".into())
    };
    let spd_i = speed_kmh.max(0.0).round() as i32;
    let hud = SectionRadarHud {
        active: true,
        overspeed: speed_kmh > f64::from(target_limit_kmh) + 2.0,
        avg_speed_text: format!("{spd_i} km/h"),
        limit_text: target_limit_kmh.to_string(),
        inst_speed_text: format!("{spd_i} km/h"),
        remaining_text,
        progress: 0.02,
    };
    ActiveSectionState {
        entry_cam_id: entry_cam.id,
        exit_cam_id,
        exit_lat,
        exit_lon,
        started_at: now,
        last_tick_at: now,
        last_lat: lat,
        last_lon: lon,
        distance_m: 0.0,
        target_limit_kmh,
        last_overspeed_voice_at: None,
        hud,
    }
}

/// Updates live average speed inside an active Radar Tronçon (TYPE 4) segment.
/// Auto-completes when passing the paired exit gantry (or safety limit 18 km / 15 min)
/// with soft descending chime `Some(13)` + `"Fin de radar tronçon."`.
#[allow(clippy::too_many_arguments)]
fn update_active_section(
    active_section: &mut Option<ActiveSectionState>,
    last_alert: &mut BTreeMap<i64, Instant>,
    lat: f64,
    lon: f64,
    speed_kmh: f64,
    bearing_deg: Option<f64>,
    radar_hud_busy: bool,
    now: Instant,
) -> (Option<u8>, Option<crate::radar_voice::VoicePrompt>) {
    let Some(mut sec) = active_section.take() else {
        return (None, None);
    };
    let dt = now.saturating_duration_since(sec.last_tick_at).as_secs_f64().clamp(0.0, 5.0);
    if dt > 0.0 {
        let gps_step = radar_haversine_m(sec.last_lat, sec.last_lon, lat, lon);
        let spd_step = (speed_kmh.max(0.0) / 3.6) * dt;
        let max_sane_gps = (speed_kmh.max(40.0) / 3.6) * dt * 2.5 + 20.0;
        let step_m = if gps_step > 0.5 && gps_step <= max_sane_gps.min(260.0) {
            gps_step
        } else {
            spd_step
        };
        sec.distance_m += step_m;
        sec.last_lat = lat;
        sec.last_lon = lon;
        sec.last_tick_at = now;
    }

    let elapsed_s = now.saturating_duration_since(sec.started_at).as_secs_f64();
    let mut finished = sec.distance_m >= 18_000.0 || elapsed_s >= 900.0;

    if let Some(exit_id) = sec.exit_cam_id {
        let rem_m = radar_haversine_m(lat, lon, sec.exit_lat, sec.exit_lon);
        let passed_exit = rem_m <= 35.0
            || (sec.distance_m >= 250.0
                && rem_m <= 180.0
                && bearing_deg.is_some_and(|b| {
                    let to_exit = radar_bearing_deg(lat, lon, sec.exit_lat, sec.exit_lon);
                    radar_angle_delta(b, to_exit).abs() > 100.0
                }));
        if passed_exit {
            last_alert.insert(exit_id, now);
            finished = true;
        } else {
            sec.hud.remaining_text = format!("SORTIE {}", format_section_dist(rem_m));
            sec.hud.progress = (sec.distance_m / (sec.distance_m + rem_m).max(100.0)).clamp(0.02, 0.99) as f32;
        }
    } else {
        sec.hud.remaining_text = format!("PARCOURU {}", format_section_dist(sec.distance_m));
        sec.hud.progress = (sec.distance_m / 4000.0).clamp(0.04, 0.96) as f32;
    }

    if finished {
        return (Some(13), Some(crate::radar_voice::VoicePrompt::SectionEnd));
    }

    let avg_kmh = if elapsed_s >= 1.0 && sec.distance_m >= 5.0 {
        (sec.distance_m / elapsed_s) * 3.6
    } else {
        speed_kmh.max(0.0)
    };
    let overspeed = avg_kmh > f64::from(sec.target_limit_kmh) + 2.0;
    sec.hud.active = true;
    sec.hud.overspeed = overspeed;
    sec.hud.avg_speed_text = format!("{:.0} km/h", avg_kmh.max(0.0));
    sec.hud.limit_text = sec.target_limit_kmh.to_string();
    sec.hud.inst_speed_text = format!("{:.0} km/h", speed_kmh.max(0.0));

    let mut voice = None;
    if overspeed && elapsed_s >= 4.0 && !radar_hud_busy {
        let due = sec
            .last_overspeed_voice_at
            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(12));
        if due {
            sec.last_overspeed_voice_at = Some(now);
            voice = Some(crate::radar_voice::VoicePrompt::OverspeedOnly);
        }
    }

    *active_section = Some(sec);
    (None, voice)
}

/// Evaluates approaching radars at 4–10 Hz and drives HUD + tones + French voice prompts:
/// - Entry (500 m town / 650 m national / 850 m motorway): returns `(Some(11|12), Some(RadarEntry voice))`
/// - Final 200 m -> 0 m: gentle repeating proximity tick (`Some(14)` normal every 1.2 s, `Some(15)` overspeed every 0.85 s)
/// - Overspeed mid-approach: speaks `"Excès de vitesse, ralentissez"` (max once every 8 s)
/// - Radar passed (`0 m` crossed): holds `"• • •"` 2 s, starts Section Average Speed calculator if `TYPE 4`,
///   then emits soft descending confirmation chime (`Some(13)`) + auto-hide to CarPlay.
#[allow(clippy::too_many_arguments)]
fn update_live_radar_hud(
    radars: &[RadarCam],
    active_radar: &mut Option<ActiveRadarState>,
    active_section: &mut Option<ActiveSectionState>,
    last_dist: &mut BTreeMap<i64, f64>,
    last_alert: &mut BTreeMap<i64, Instant>,
    last_prox_tick_at: &mut Option<Instant>,
    last_overspeed_voice_at: &mut Option<Instant>,
    lat: f64,
    lon: f64,
    speed_kmh: f64,
    bearing_deg: Option<f64>,
    now: Instant,
) -> (Option<u8>, Option<crate::radar_voice::VoicePrompt>) {
    if radars.is_empty() {
        return (None, None);
    }

    // 1. If a radar HUD is already active, track approach, hold "• • •" for 2 s right as you pass it,
    //    then emit the soft descending end chime (13) and return cleanly to CarPlay!
    if let Some(mut ar) = active_radar.take() {
        if let Some(until) = ar.passing_until {
            if now >= until {
                *last_prox_tick_at = None;
                *last_overspeed_voice_at = None;
                return (Some(13), None);
            }
            ar.hud.distance_text = "• • •".into();
            ar.hud.progress = 1.0;
            ar.hud.speed_text = format!("{:.0} km/h", speed_kmh.max(0.0));
            ar.last_seen = now;
            *active_radar = Some(ar);
            return (None, None);
        }

        if let Some(cam) = radars.iter().find(|c| c.id == ar.cam_id) {
            let d = radar_haversine_m(lat, lon, cam.lat, cam.lon);
            let _ = last_dist.insert(cam.id, d);
            let new_min = ar.min_dist_m.min(d);
            let reached = d <= 15.0;
            let behind = bearing_deg.is_some_and(|b| {
                let to_cam = radar_bearing_deg(lat, lon, cam.lat, cam.lon);
                radar_angle_delta(b, to_cam).abs() > 88.0
            });
            let receding = d > new_min + 5.0;
            if reached || behind || receding || d > ar.entry_radius_m + 80.0 {
                // Start live average-speed calculator immediately when passing a TYPE 4 section entry gantry!
                if cam.kind_code == "section"
                    && active_section
                        .as_ref()
                        .is_none_or(|s| s.exit_cam_id != Some(cam.id))
                {
                    *active_section = Some(start_section_tracking(
                        radars,
                        cam,
                        lat,
                        lon,
                        speed_kmh,
                        bearing_deg,
                        now,
                    ));
                }
                // Switch into 2-second "passing the radar now" state showing "• • •"
                let mut hud = build_radar_hud(cam, 0.0, ar.entry_radius_m, speed_kmh, radars.len());
                hud.distance_text = "• • •".into();
                hud.progress = 1.0;
                ar.hud = hud;
                ar.min_dist_m = new_min;
                ar.passing_until = Some(now + Duration::from_secs(2));
                ar.last_seen = now;
                *active_radar = Some(ar);
                return (None, None);
            }
            let hud = build_radar_hud(cam, d, ar.entry_radius_m, speed_kmh, radars.len());
            let mut voice: Option<crate::radar_voice::VoicePrompt> = None;
            if hud.overspeed {
                let voice_due = last_overspeed_voice_at
                    .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(8));
                if voice_due {
                    *last_overspeed_voice_at = Some(now);
                    voice = Some(crate::radar_voice::VoicePrompt::OverspeedOnly);
                }
            }
            // Final 200 m -> 0 m: gentle repeating proximity tick (never annoying!)
            let mut tick_ev = None;
            if d <= 200.0 {
                let cadence = if hud.overspeed {
                    Duration::from_millis(850)
                } else {
                    Duration::from_millis(1200)
                };
                let tick_due = last_prox_tick_at
                    .is_none_or(|t| now.saturating_duration_since(t) >= cadence);
                if tick_due {
                    *last_prox_tick_at = Some(now);
                    tick_ev = Some(if hud.overspeed { 15 } else { 14 });
                }
            }
            ar.hud = hud;
            ar.min_dist_m = new_min;
            ar.last_seen = now;
            *active_radar = Some(ar);
            return (tick_ev, voice);
        }
    }

    if speed_kmh < 15.0 {
        return (None, None);
    }
    let alert_radius_m = if speed_kmh >= 105.0 {
        850.0
    } else if speed_kmh >= 80.0 {
        650.0
    } else {
        500.0
    };

    // Skip the exit gantry of an already-tracked section so the live average-speed banner finishes cleanly!
    let active_exit_id = active_section.as_ref().and_then(|s| s.exit_cam_id);

    // Pick the CLOSEST matching radar ahead (respecting DIRTYPE=1 strict driving direction vs DIRTYPE=2 bidirectional!)
    let mut best: Option<(&RadarCam, f64)> = None;
    for cam in radars {
        if active_exit_id == Some(cam.id) {
            continue;
        }
        if (cam.lat - lat).abs() > 0.014 || (cam.lon - lon).abs() > 0.020 {
            continue;
        }
        let d = radar_haversine_m(lat, lon, cam.lat, cam.lon);
        let prev = last_dist.insert(cam.id, d);
        if d > alert_radius_m || d <= 18.0 {
            continue;
        }
        if let Some(b) = bearing_deg {
            let to_cam = radar_bearing_deg(lat, lon, cam.lat, cam.lon);
            if radar_angle_delta(b, to_cam).abs() > 45.0 {
                continue;
            }
            if let Some(az) = cam.azimut {
                let raw_diff = radar_angle_delta(b, f64::from(az)).abs();
                if cam.dir_type == 1 {
                    if raw_diff > 45.0 {
                        continue;
                    }
                } else if cam.dir_type == 2 {
                    let axis_diff = raw_diff.min((180.0 - raw_diff).abs());
                    if axis_diff > 45.0 {
                        continue;
                    }
                }
            }
        } else if cam.dir_type == 1 || cam.dir_type == 2 {
            // Wait for derived GPS heading (>= 8 m movement) before evaluating directional radars
            // so head units that omit LocationData.bearing never alert on opposite-direction cameras.
            continue;
        }
        let approaching = prev.map_or(true, |p| d < p - 1.5);
        let cooled = last_alert
            .get(&cam.id)
            .is_none_or(|t| now.saturating_duration_since(*t) >= Duration::from_secs(180));
        if approaching && cooled && best.is_none_or(|(_, bd)| d < bd) {
            best = Some((cam, d));
        }
    }

    if let Some((cam, d)) = best {
        last_alert.insert(cam.id, now);
        let hud = build_radar_hud(cam, d, alert_radius_m, speed_kmh, radars.len());
        *last_prox_tick_at = None;
        let ev = if hud.overspeed {
            *last_overspeed_voice_at = Some(now);
            12
        } else {
            *last_overspeed_voice_at = None;
            11
        };
        let voice = crate::radar_voice::VoicePrompt::RadarEntry {
            kind_code: cam.kind_code,
            max_speed: cam.max_speed,
            overspeed: hud.overspeed,
        };
        *active_radar = Some(ActiveRadarState {
            cam_id: cam.id,
            hud,
            entry_radius_m: alert_radius_m,
            min_dist_m: d,
            passing_until: None,
            last_seen: now,
        });
        return (Some(ev), Some(voice));
    }
    (None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_radio_names() {
        assert!(valid_radio_name("CarFluxoid-Pi_AP"));
        assert!(valid_radio_name("Fiat Tipo 356"));
        assert!(!valid_radio_name(""));
        assert!(!valid_radio_name(" leading"));
        assert!(!valid_radio_name("bad/name"));
        assert!(!valid_radio_name(&"a".repeat(33)));
    }

    #[test]
    fn zero_alloc_json_helpers_parse_cleanly() {
        let j = r#"{"connected":true,"rpm":2450,"gear":"4","coolant_c":null,"dpf_regen_active":false,"active_trip":{"distance_km":18.4,"duration_s":1140,"fuel_used_l":0.96,"avg_l_per_100km":5.2,"eco_score":86}}"#;
        assert!(json_bool(j, "connected"));
        assert!(!json_bool(j, "dpf_regen_active"));
        assert_eq!(json_num(j, "rpm"), Some(2450.0));
        assert_eq!(json_num(j, "coolant_c"), None);
        assert_eq!(json_str(j, "gear"), Some("4"));
        assert_eq!(extract_trip_num(j, "distance_km"), Some(18.4));
        assert_eq!(extract_trip_num(j, "eco_score"), Some(86.0));
    }

    #[test]
    fn local_hhmm_formats_without_subprocess() {
        let s = format_local_hhmm().expect("valid local HH:MM");
        assert_eq!(s.len(), 5);
        assert_eq!(&s[2..3], ":");
    }

    #[test]
    fn auto_trip_summary_triggers_on_finalization_and_clears_on_restart() {
        let tmp = std::env::temp_dir().join(format!("cfx-trip-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let paths = Paths {
            settings: tmp.clone(),
            assets: tmp.clone(),
            runtime: tmp.clone(),
            bridge: tmp.clone(),
        };
        let ctrl = DashboardController::new(paths, true);

        // 1. Running with active trip
        fs::write(
            tmp.join("obd.json"),
            r#"{"connected":true,"rpm":2100,"speed_kmh":88,"battery_v":14.2,"active_trip":{"distance_km":12.6,"duration_s":780,"avg_l_per_100km":5.1,"fuel_used_l":0.64,"eco_score":88}}"#,
        ).unwrap();
        let (_, ev1) = ctrl.poll_alert_flash();
        assert_eq!(ev1, None);
        assert!(!ctrl.active_trip_summary().active);

        // 2. Ignition OFF + trip finalized (active_trip removed)
        std::thread::sleep(Duration::from_millis(20));
        fs::write(
            tmp.join("obd.json"),
            r#"{"connected":false,"rpm":0,"speed_kmh":0,"battery_v":12.4}"#,
        ).unwrap();
        let (_, ev2) = ctrl.poll_alert_flash();
        assert_eq!(ev2, Some(9));
        let card = ctrl.active_trip_summary();
        assert!(card.active);
        assert_eq!(card.distance, "12,6 km");
        assert_eq!(card.duration, "13 min");
        assert!(card.status_ok);

        // 3. Engine restarts (Start&Stop guard) -> immediately dismisses summary
        std::thread::sleep(Duration::from_millis(20));
        fs::write(
            tmp.join("obd.json"),
            r#"{"connected":true,"rpm":850,"speed_kmh":0,"battery_v":14.1}"#,
        ).unwrap();
        let (_, ev3) = ctrl.poll_alert_flash();
        assert_eq!(ev3, Some(10));
        assert!(!ctrl.active_trip_summary().active);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bundled_lufop_speedcam_parses_all_fr_be_cameras() {
        let cams = parse_speedcam_txt(BUNDLED_SPEEDCAM);
        assert!(cams.len() > 7500, "expected >7500 FR+BE radars, got {}", cams.len());
        assert!(cams.iter().any(|c| c.kind_code == "fixe" && c.max_speed == Some(90)));
        assert!(cams.iter().any(|c| c.kind_code == "redlight"));
        assert!(cams.iter().any(|c| c.kind_code == "section"));
    }

    #[test]
    fn fake_gps_live_radar_hud_counts_down_and_auto_hides_after_passing() {
        // Real speedcam.txt EURO+ lines:
        // Cam 1: Fixed 90 km/h radar facing North (DIRTYPE=2 double sens, azimut=0)
        // Cam 2: Perpendicular cross-road Red Light camera (DIRTYPE=1, azimut=90) -> must be ignored!
        let txt = "X,Y,TYPE,SPEED,DIRTYPE,DIRECTION\n\
                   4.892000,45.764000,1,90,2,0\n\
                   4.892000,45.764000,69,0,1,90\n";
        let cams = parse_speedcam_txt(txt);
        assert_eq!(cams.len(), 2);

        let mut active_radar = None;
        let mut active_section: Option<ActiveSectionState> = None;
        let mut last_dist = BTreeMap::new();
        let mut last_alert = BTreeMap::new();
        let mut last_tick = None;
        let mut last_voice = None;
        let now = Instant::now();

        let speed_kmh = 104.0; // Overspeed (> 90 + 3)
        let speed_mps = speed_kmh / 3.6;
        let deg_per_m = 1.0 / 111_195.0;
        let mut entry_ev_count = 0;
        let mut tick_200m_count = 0;
        let mut voice_count = 0;
        let mut hide_count = 0;
        let mut saw_countdown = Vec::new();

        for sec in 0u32..=55 {
            let dist_signed = 1100.0 - f64::from(sec) * speed_mps;
            let car_lat = 45.764000 - dist_signed * deg_per_m;
            let (ev, voice) = update_live_radar_hud(
                &cams,
                &mut active_radar,
                &mut active_section,
                &mut last_dist,
                &mut last_alert,
                &mut last_tick,
                &mut last_voice,
                car_lat,
                4.892000,
                speed_kmh,
                Some(0.0),
                now + Duration::from_secs(u64::from(sec)),
            );
            if ev == Some(12) {
                entry_ev_count += 1;
            } else if ev == Some(15) {
                assert!(dist_signed <= 205.0, "proximity tick must only fire inside 200 m, got {dist_signed:.1} m");
                tick_200m_count += 1;
            } else if ev == Some(13) {
                hide_count += 1;
            }
            if voice.is_some() {
                voice_count += 1;
            }
            if let Some(ref ar) = active_radar {
                assert!(ar.hud.overspeed);
                assert_eq!(ar.hud.limit_text, "90");
                saw_countdown.push(ar.hud.distance_text.clone());
            }
        }

        assert_eq!(entry_ev_count, 1, "entry chime should fire once");
        assert!(tick_200m_count >= 5, "200m->0m repeating tick should fire multiple times, got {tick_200m_count}");
        assert!(voice_count >= 2, "expected entry voice + overspeed reminder voice, got {voice_count}");
        assert_eq!(hide_count, 1, "radar HUD should emit soft end-chime and auto-hide 2 s after passing");
        assert!(saw_countdown.iter().any(|s| s == "• • •"), "must display '• • •' for 2 s while passing radar: {saw_countdown:?}");
        // Verify numeric distances strictly NEVER count back up!
        let parsed_m: Vec<i32> = saw_countdown
            .iter()
            .filter_map(|s| s.strip_suffix(" m").and_then(|n| n.parse::<i32>().ok()))
            .collect();
        for w in parsed_m.windows(2) {
            assert!(w[1] <= w[0], "distance must never count back up after passing: {parsed_m:?}");
        }
        assert!(active_radar.is_none());
    }

    #[test]
    fn opposite_carriageway_single_direction_radars_only_trigger_matching_direction() {
        // Two opposite-direction DIRTYPE=1 radars on a dual carriageway (North 0° @ 110 km/h vs South 180° @ 90 km/h)
        let txt = "X,Y,TYPE,SPEED,DIRTYPE,DIRECTION\n\
                   4.892000,45.764000,1,90,1,180\n\
                   4.892200,45.764200,1,110,1,0\n";
        let cams = parse_speedcam_txt(txt);
        let mut active = None;
        let mut active_section = None;
        let mut last_dist = BTreeMap::new();
        let mut last_alert = BTreeMap::new();
        let mut last_tick = None;
        let mut last_voice = None;
        let now = Instant::now();

        // Driving NORTH (0°) approaching both poles -> must IGNORE Southbound 90 km/h and lock ONLY onto Northbound 110 km/h!
        let (ev0, _) = update_live_radar_hud(&cams, &mut active, &mut active_section, &mut last_dist, &mut last_alert, &mut last_tick, &mut last_voice, 45.7560, 4.8921, 95.0, Some(0.0), now);
        assert_eq!(ev0, None);
        let (ev, _) = update_live_radar_hud(&cams, &mut active, &mut active_section, &mut last_dist, &mut last_alert, &mut last_tick, &mut last_voice, 45.7595, 4.8921, 95.0, Some(0.0), now + Duration::from_secs(1));
        assert_eq!(ev, Some(11));
        let ar = active.expect("must lock on northbound radar");
        assert_eq!(ar.hud.limit_text, "110", "must ignore opposite-direction 90 km/h radar!");
    }

    #[test]
    fn section_radar_calculates_live_average_speed_and_finishes_at_exit_gantry() {
        // Real EURO+ TYPE 4 pair (SPEED=0 like in speedcam.txt): entry @ 45.7640, exit 2.0 km north @ 45.7820
        let deg_per_m = 1.0 / 111_195.0;
        let entry_lat = 45.764000;
        let exit_lat = entry_lat + 2000.0 * deg_per_m;
        let txt = format!(
            "X,Y,TYPE,SPEED,DIRTYPE,DIRECTION\n\
             4.892000,{entry_lat:.6},4,0,1,0\n\
             4.892000,{exit_lat:.6},4,0,1,0\n"
        );
        let cams = parse_speedcam_txt(&txt);
        assert_eq!(cams.len(), 2);

        let mut active_radar = None;
        let mut active_section: Option<ActiveSectionState> = None;
        let mut last_dist = BTreeMap::new();
        let mut last_alert = BTreeMap::new();
        let mut last_tick = None;
        let mut last_voice = None;
        let now = Instant::now();

        let mut car_lat = entry_lat - 1000.0 * deg_per_m;
        let mut saw_section_green = false;
        let mut saw_section_overspeed = false;
        let mut saw_overspeed_voice = false;
        let mut saw_section_end = false;

        for sec in 0u32..140 {
            let t = now + Duration::from_secs(u64::from(sec));
            // Enter at 104 km/h (auto-snaps to 110 km/h), then speed up to 124 km/h mid-section!
            let speed_kmh = if active_section.as_ref().is_some_and(|s| s.distance_m > 700.0) {
                124.0
            } else {
                104.0
            };
            car_lat += (speed_kmh / 3.6) * deg_per_m;
            let _ = update_live_radar_hud(
                &cams,
                &mut active_radar,
                &mut active_section,
                &mut last_dist,
                &mut last_alert,
                &mut last_tick,
                &mut last_voice,
                car_lat,
                4.892000,
                speed_kmh,
                Some(0.0),
                t,
            );
            let (sev, svp) = update_active_section(
                &mut active_section,
                &mut last_alert,
                car_lat,
                4.892000,
                speed_kmh,
                Some(0.0),
                active_radar.is_some(),
                t,
            );
            if let Some(ref s) = active_section {
                assert_eq!(s.target_limit_kmh, 110);
                if s.distance_m > 200.0 && !s.hud.overspeed {
                    saw_section_green = true;
                }
                if s.hud.overspeed {
                    saw_section_overspeed = true;
                }
            }
            if svp == Some(crate::radar_voice::VoicePrompt::OverspeedOnly) {
                saw_overspeed_voice = true;
            }
            if sev == Some(13) && svp == Some(crate::radar_voice::VoicePrompt::SectionEnd) {
                saw_section_end = true;
                break;
            }
        }
        assert!(saw_section_green, "section average speed should start green under 110 km/h");
        assert!(saw_section_overspeed, "section average speed should turn red after speeding up to 124 km/h");
        assert!(saw_overspeed_voice, "section overspeed should trigger French voice warning");
        assert!(saw_section_end, "section should auto-finish cleanly at paired exit gantry");
        assert!(active_section.is_none());
    }

    #[test]
    fn derived_gps_heading_blocks_opposite_direction_radar_when_head_unit_omits_bearing() {
        // Real divided-highway pair: West->East (DIRTYPE=1, 98°) followed 350 m east by East->West (DIRTYPE=1, 280°).
        // Head unit omits `"bearing"` completely from video.sock.gps.json (like Fiat Uconnect VP2).
        let tmp = std::env::temp_dir().join(format!("cfx-dir-nobrg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        fs::write(
            tmp.join("speedcam.txt"),
            "X,Y,TYPE,SPEED,DIRTYPE,DIRECTION\n\
             4.971550,45.777397,1,90,1,98\n\
             4.976024,45.777136,1,110,1,280\n",
        ).unwrap();
        fs::write(
            tmp.join("obd.json"),
            r#"{"connected":true,"rpm":2000,"speed_kmh":88,"battery_v":14.2}"#,
        ).unwrap();
        let paths = Paths {
            settings: tmp.clone(),
            assets: tmp.clone(),
            runtime: tmp.clone(),
            bridge: tmp.clone(),
        };
        let mut ctrl = DashboardController::new(paths, true);

        // Drive West -> East from 900 m west of Cam 1 to 500 m east of Cam 2 (NO "bearing" in JSON!)
        let mut triggered_limits = Vec::new();
        for step in 0..70 {
            let frac = f64::from(step) / 69.0;
            let lon = 4.9600 + frac * (4.9820 - 4.9600);
            let lat = 45.7782 + frac * (45.7768 - 45.7782);
            // Alternate mtime/content cleanly
            fs::write(
                tmp.join("video.sock.gps.json"),
                format!(r#"{{"lat":{lat:.6},"lon":{lon:.6},"speed_kmh":88.0,"ts":{step}}}"#),
            ).unwrap();
            std::thread::sleep(Duration::from_millis(2));
            let (_, ev) = ctrl.poll_alert_flash();
            if ev == Some(11) || ev == Some(12) {
                let lim = ctrl.active_radar_alert().limit_text;
                triggered_limits.push(lim);
                // Dismiss immediately after capturing entry so we verify Cam 2 does NOT trigger later!
                ctrl.dismiss_alert_flash();
            }
        }
        assert_eq!(
            triggered_limits,
            vec!["90".to_string()],
            "driving West->East must ONLY trigger 98° radar (90) and 100% ignore 280° opposite radar (110)"
        );

        // Now drive back East -> West along the exact same highway -> must ONLY trigger 280° radar (110)!
        let mut ctrl_back = DashboardController::new(
            Paths {
                settings: tmp.clone(),
                assets: tmp.clone(),
                runtime: tmp.clone(),
                bridge: tmp.clone(),
            },
            true,
        );
        let mut back_limits = Vec::new();
        for step in 0..70 {
            let frac = f64::from(step) / 69.0;
            let lon = 4.9860 - frac * (4.9860 - 4.9600);
            let lat = 45.7766 + frac * (45.7782 - 45.7766);
            fs::write(
                tmp.join("video.sock.gps.json"),
                format!(r#"{{"lat":{lat:.6},"lon":{lon:.6},"speed_kmh":88.0,"ts":{step}}}"#),
            ).unwrap();
            std::thread::sleep(Duration::from_millis(2));
            let (_, ev) = ctrl_back.poll_alert_flash();
            if ev == Some(11) || ev == Some(12) {
                back_limits.push(ctrl_back.active_radar_alert().limit_text);
                ctrl_back.dismiss_alert_flash();
            }
        }
        assert_eq!(
            back_limits,
            vec!["110".to_string()],
            "driving East->West must ONLY trigger 280° radar (110) and 100% ignore 98° opposite radar (90)"
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
