//! CarFluxoid pro automotive HMI powered by Rust + Slint.
//!
//! Runs either:
//! - headless on Raspberry Pi Zero 2 W (`run_daemon`) using Slint's zero-GPU
//!   software renderer + H.264 SPS/PPS alignment for Android Auto projection,
//! - as an interactive native preview window on macOS/Linux (`--features preview`),
//! - or in screenshot mode (`render_screenshots`) for visual verification.

pub mod h264_align;
pub mod qr;
pub mod radar_voice;
pub mod state;

use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    io::{Read, Write},
    os::unix::net::UnixDatagram,
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    rc::Rc,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use slint::{
    ComponentHandle, LogicalPosition, PhysicalSize, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer,
    platform::{
        Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};

use crate::{
    h264_align::{align_h264, extract_target_config},
    state::{DashboardController, Paths, atomic_write},
};

slint::include_modules!();

struct HeadlessPlatform {
    window: Rc<MinimalSoftwareWindow>,
    start: Instant,
}

impl Platform for HeadlessPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }
}

fn load_logo_image(settings_dir: &Path) -> Option<slint::Image> {
    let bytes = fs::read(settings_dir.join("logo.png")).ok()?;
    let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).ok()?;
    if img.width() > 512 || img.height() > 512 {
        return None;
    }
    let rgba = img.to_rgba8();
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(rgba.width(), rgba.height());
    buf.make_mut_bytes().copy_from_slice(rgba.as_raw());
    Some(slint::Image::from_rgba8(buf))
}

fn sync_ui(ui: &DashboardWindow, ctrl: &DashboardController, waiting: bool) {
    let tel = ctrl.telemetry();
    let (inset_x, inset_y) = ctrl.safe_insets();
    ui.set_waiting_mode(waiting);
    ui.set_active_page(ctrl.active_page.clone().into());
    ui.set_day_mode(ctrl.effective_day_mode(&tel));
    ui.set_safe_inset_x(inset_x);
    ui.set_safe_inset_y(inset_y);

    ui.set_oem_name(ctrl.oem_name().into());
    ui.set_version_text(tel.version.into());
    ui.set_build_text(tel.build.into());
    ui.set_cpu_temp(tel.cpu_temp.into());
    ui.set_gps_status(tel.gps_status.into());
    ui.set_night_status(tel.night_status.into());
    ui.set_display_status(tel.display_status.into());
    ui.set_notice(ctrl.notice.clone().into());

    ui.set_auto_start(ctrl.auto_start_enabled());
    ui.set_sidebar(ctrl.option("sidebar", "left").into());
    ui.set_theme(ctrl.option("theme", "auto").into());
    ui.set_fps(ctrl.option("fps", "30").into());
    ui.set_scale_percent(ctrl.option("scale_percent", "85").into());
    ui.set_wifi_name(ctrl.radio_name("wifi").into());
    ui.set_bluetooth_name(ctrl.radio_name("bluetooth").into());

    ui.set_edit_target(ctrl.edit_target.clone().into());
    ui.set_draft(ctrl.draft.clone().into());
    ui.set_shift(ctrl.shift);

    let obd_raw = ctrl.read_obd_raw();
    let info = ctrl.infotainment_hud();
    let fuel_price = ctrl.fuel_price_eur();

    let obd = ctrl.obd_hud_from(&obd_raw);
    ui.set_obd_connected(obd.connected);
    ui.set_obd_dpf_regen(obd.dpf_regen);
    ui.set_obd_status(obd.status.into());
    ui.set_obd_rpm(obd.rpm.into());
    ui.set_obd_rpm_ratio(obd.rpm_ratio);
    ui.set_obd_speed(obd.speed.into());
    ui.set_obd_gear(obd.gear.into());
    ui.set_obd_shift_hint(obd.shift_hint.into());
    ui.set_obd_power_torque(obd.power_torque.into());
    ui.set_obd_boost(obd.boost.into());
    ui.set_obd_boost_ratio(obd.boost_ratio);
    ui.set_obd_coolant(obd.coolant.into());
    ui.set_obd_fuel(obd.fuel.into());
    ui.set_obd_fuel_ratio(obd.fuel_ratio);
    ui.set_obd_battery(obd.battery.into());
    ui.set_obd_consumption(obd.consumption.into());
    ui.set_obd_rail_egr(obd.rail_egr.into());
    ui.set_obd_dtc_summary(obd.dtc_summary.into());

    let perf = ctrl.perf_hud_from(&obd_raw, fuel_price);
    ui.set_perf_fuel_type(perf.fuel_type.into());
    ui.set_perf_rpm_num(perf.rpm_num.into());
    ui.set_perf_rpm_ratio(perf.rpm_ratio);
    ui.set_perf_shift_urgent(perf.shift_urgent);
    ui.set_perf_shift_reason(perf.shift_reason.into());
    ui.set_perf_speed_num(perf.speed_num.into());
    ui.set_perf_power_hp(perf.power_hp.into());
    ui.set_perf_torque_nm(perf.torque_nm.into());
    ui.set_perf_pedal_pct(perf.pedal_pct.into());
    ui.set_perf_pedal_ratio(perf.pedal_ratio);
    ui.set_perf_coolant_state(perf.coolant_state.into());
    ui.set_perf_coolant_label(perf.coolant_label.into());
    ui.set_perf_g_lon(perf.g_lon);
    ui.set_perf_g_lat(perf.g_lat);
    ui.set_perf_g_total(perf.g_total);
    ui.set_perf_g_total_text(perf.g_total_text.into());
    ui.set_perf_g_peak_text(perf.g_peak_text.into());
    ui.set_perf_g_axes_text(perf.g_axes_text.into());
    ui.set_perf_t_0_50(perf.t_0_50.into());
    ui.set_perf_t_0_100(perf.t_0_100.into());
    ui.set_perf_t_80_120(perf.t_80_120.into());
    ui.set_perf_t_0_50_live(perf.t_0_50_live);
    ui.set_perf_t_0_100_live(perf.t_0_100_live);
    ui.set_perf_t_80_120_live(perf.t_80_120_live);
    ui.set_perf_vmax(perf.vmax.into());
    ui.set_perf_tab(ctrl.perf_tab.clone().into());
    ui.set_perf_instant_l100(perf.instant_l100.into());
    ui.set_perf_avg_l100(perf.avg_l100.into());
    ui.set_perf_range_km(perf.range_km.into());
    ui.set_perf_eco_score(perf.eco_score.into());
    ui.set_perf_trip_active(perf.trip_active);
    ui.set_perf_trip_dist(perf.trip_dist.into());
    ui.set_perf_trip_dur(perf.trip_dur.into());
    ui.set_perf_dpf_soot(perf.dpf_soot.into());
    ui.set_perf_dpf_temp(perf.dpf_temp.into());
    ui.set_perf_rail_bar(perf.rail_bar.into());
    ui.set_perf_egr_pct(perf.egr_pct.into());
    ui.set_perf_lambda_val(perf.lambda_val.into());
    ui.set_perf_oil_temp(perf.oil_temp.into());
    ui.set_perf_intake_temp(perf.intake_temp.into());
    ui.set_perf_dtc_count(perf.dtc_count);
    ui.set_perf_dtc_list(perf.dtc_list.into());
    ui.set_perf_turbo_cooldown_state(perf.turbo_cooldown_state.into());
    ui.set_perf_turbo_cooldown_text(perf.turbo_cooldown_text.into());
    ui.set_perf_turbo_heat_ratio(perf.turbo_heat_ratio);
    ui.set_perf_batt_health_state(perf.batt_health_state.into());
    ui.set_perf_batt_health_label(perf.batt_health_label.into());
    ui.set_perf_batt_crank_min(perf.batt_crank_min.into());
    ui.set_perf_records_saved(perf.records_saved);
    ui.set_perf_shift_led_level(perf.shift_led_level);
    ui.set_perf_cold_engine(perf.cold_engine);
    ui.set_perf_trip_cost_eur(perf.trip_cost_eur.into());
    ui.set_dtc_clear_armed(ctrl.dtc_clear_armed);
    ui.set_diag_feedback(ctrl.diag_feedback.clone().into());
    ui.set_clock_time(ctrl.clock_time().into());

    ui.set_cockpit_theme(info.cockpit_theme.into());
    ui.set_media_title(info.media_title.into());
    ui.set_media_artist(info.media_artist.into());
    ui.set_media_app(info.media_app.into());
    ui.set_media_playing(info.media_playing);
    ui.set_media_active(info.media_active);
    ui.set_weather_temp(info.weather_temp.into());
    ui.set_weather_icon(info.weather_icon.into());
    ui.set_weather_detail(info.weather_detail.into());
    ui.set_weather_available(info.weather_available);
    ui.set_fuel_price_label(info.fuel_price_label.into());
    ui.set_home_action_visible(info.home_action_visible);
    ui.set_home_action_label(info.home_action_label.into());
    ui.set_phone_app_connected(info.phone_app_connected);
    ui.set_valet_active(info.valet_active);
    ui.set_st0_ok(info.stations[0].available);
    ui.set_st0_name(info.stations[0].name.clone().into());
    ui.set_st0_price(info.stations[0].price.clone().into());
    ui.set_st0_dist(info.stations[0].dist.clone().into());
    ui.set_st1_ok(info.stations[1].available);
    ui.set_st1_name(info.stations[1].name.clone().into());
    ui.set_st1_price(info.stations[1].price.clone().into());
    ui.set_st1_dist(info.stations[1].dist.clone().into());
    ui.set_st2_ok(info.stations[2].available);
    ui.set_st2_name(info.stations[2].name.clone().into());
    ui.set_st2_price(info.stations[2].price.clone().into());
    ui.set_st2_dist(info.stations[2].dist.clone().into());

    let flash = ctrl.active_alert_flash();
    ui.set_alert_flash_active(flash.active);
    ui.set_alert_flash_severity(flash.severity.into());
    ui.set_alert_flash_title(flash.title.into());
    ui.set_alert_flash_subtitle(flash.subtitle.into());

    let radar = ctrl.active_radar_alert();
    ui.set_radar_alert_active(radar.active);
    ui.set_radar_alert_overspeed(radar.overspeed);
    ui.set_radar_alert_kind(radar.kind.into());
    ui.set_radar_alert_kind_label(radar.kind_label.into());
    ui.set_radar_alert_limit(radar.limit_text.into());
    ui.set_radar_alert_distance(radar.distance_text.into());
    ui.set_radar_alert_speed(radar.speed_text.into());
    ui.set_radar_alert_progress(radar.progress);
    ui.set_radar_db_count(radar.db_count);

    let section = ctrl.active_section_radar();
    ui.set_section_radar_active(section.active);
    ui.set_section_radar_overspeed(section.overspeed);
    ui.set_section_radar_avg(section.avg_speed_text.into());
    ui.set_section_radar_limit(section.limit_text.into());
    ui.set_section_radar_inst(section.inst_speed_text.into());
    ui.set_section_radar_remaining(section.remaining_text.into());
    ui.set_section_radar_progress(section.progress);

    let summary = ctrl.active_trip_summary();
    ui.set_trip_summary_active(summary.active);
    ui.set_trip_summary_distance(summary.distance.into());
    ui.set_trip_summary_duration(summary.duration.into());
    ui.set_trip_summary_avg_l100(summary.avg_l100.into());
    ui.set_trip_summary_cost_eur(summary.cost_eur.into());
    ui.set_trip_summary_eco_score(summary.eco_score);
    ui.set_trip_summary_g_peak(summary.g_peak.into());
    ui.set_trip_summary_vmax(summary.vmax.into());
    ui.set_trip_summary_status_ok(summary.status_ok);
    ui.set_trip_summary_status_label(summary.status_label.into());
}

fn refresh_qr_codes(ui: &DashboardWindow, ctrl: &DashboardController) {
    let wifi_payload = ctrl.wifi_qr_payload();
    if let Some(m) = qr::QrMatrix::encode(&wifi_payload) {
        ui.set_qr_wifi_image(m.to_slint_image(4));
        ui.set_has_qr_wifi(true);
    }
    if let Some(m) = qr::QrMatrix::encode("http://192.168.50.2") {
        ui.set_qr_web_image(m.to_slint_image(5));
        ui.set_has_qr_web(true);
    }
}

fn wire_callbacks(
    ui: &DashboardWindow,
    ctrl: Rc<RefCell<DashboardController>>,
    dirty: Rc<RefCell<bool>>,
) {
    let ui_weak = ui.as_weak();
    let refresh = move |c: &DashboardController, waiting: bool| {
        if let Some(u) = ui_weak.upgrade() {
            sync_ui(&u, c, waiting);
        }
    };

    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_navigate(move |page| {
            let mut c = ctrl.borrow_mut();
            c.cancel_pending_auto_start();
            c.notice.clear();
            c.active_page = page.to_string();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_reset_perf(move || {
            let c = ctrl.borrow();
            c.reset_perf();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_toggle_fuel_type(move || {
            let c = ctrl.borrow();
            c.toggle_fuel_type();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_set_perf_tab(move |tab| {
            let mut c = ctrl.borrow_mut();
            c.perf_tab = tab.to_string();
            c.dtc_clear_armed = false;
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_set_cockpit_theme(move |theme| {
            let mut c = ctrl.borrow_mut();
            c.set_cockpit_theme(&theme);
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_cycle_cockpit_theme(move || {
            let mut c = ctrl.borrow_mut();
            c.cycle_cockpit_theme();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_media_control(move |action| {
            let mut c = ctrl.borrow_mut();
            c.media_control(&action);
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_trigger_home_action(move || {
            let mut c = ctrl.borrow_mut();
            c.trigger_home_action();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_capture_blackbox(move || {
            let mut c = ctrl.borrow_mut();
            c.capture_blackbox();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_navigate_station(move |idx| {
            let mut c = ctrl.borrow_mut();
            c.navigate_station(idx);
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_toggle_valet_mode(move || {
            let mut c = ctrl.borrow_mut();
            c.toggle_valet_mode();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_diag_read_dtcs(move || {
            let mut c = ctrl.borrow_mut();
            c.dtc_clear_armed = false;
            c.request_obd_post("/api/obd/dtc/read", "Lecture des défauts ECU demandée…");
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_diag_clear_dtcs(move || {
            let mut c = ctrl.borrow_mut();
            if !c.dtc_clear_armed {
                c.dtc_clear_armed = true;
                c.diag_feedback = "Appuyez une 2e fois pour confirmer l'effacement.".into();
            } else {
                c.dtc_clear_armed = false;
                c.request_obd_post("/api/obd/dtc/clear", "Effacement des défauts envoyé au calculateur.");
            }
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_dismiss_alert(move || {
            let mut c = ctrl.borrow_mut();
            c.dismiss_alert_flash();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_dismiss_trip_summary(move || {
            let mut c = ctrl.borrow_mut();
            c.dismiss_trip_summary();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_cycle_section_limit(move || {
            let mut c = ctrl.borrow_mut();
            c.cycle_section_limit();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_dismiss_section_radar(move || {
            let mut c = ctrl.borrow_mut();
            c.dismiss_section_radar();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_test_alert_flash(move || {
            let mut c = ctrl.borrow_mut();
            c.trigger_test_flash();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_start_carplay(move || {
            let mut c = ctrl.borrow_mut();
            c.start_carplay(false);
            let show_wait = c.dry_run;
            refresh(&c, show_wait);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_restart_carplay(move || {
            let mut c = ctrl.borrow_mut();
            c.start_carplay(true);
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_return_radio(move || {
            let mut c = ctrl.borrow_mut();
            c.cancel_pending_auto_start();
            c.shell_action(6);
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_wait_back(move || {
            let mut c = ctrl.borrow_mut();
            c.cancel_pending_auto_start();
            c.active_page = "home".into();
            c.shell_action(8);
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_toggle_auto_start(move || {
            let mut c = ctrl.borrow_mut();
            let next = if c.auto_start_enabled() {
                "false"
            } else {
                "true"
            };
            c.set_option("auto_start", next);
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_set_sidebar(move |val| {
            let mut c = ctrl.borrow_mut();
            c.set_option("sidebar", val.as_str());
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_set_theme(move |val| {
            let mut c = ctrl.borrow_mut();
            c.set_option("theme", val.as_str());
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_set_fps(move |val| {
            let mut c = ctrl.borrow_mut();
            c.set_option("fps", val.as_str());
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_set_scale(move |val| {
            let mut c = ctrl.borrow_mut();
            c.set_option("scale_percent", val.as_str());
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_open_editor(move |kind| {
            let mut c = ctrl.borrow_mut();
            c.open_editor(kind.as_str());
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_key_press(move |ch| {
            let mut c = ctrl.borrow_mut();
            c.notice.clear();
            if c.draft.chars().count() < 32 {
                c.draft.push_str(ch.as_str());
            }
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_key_shift(move || {
            let mut c = ctrl.borrow_mut();
            c.shift = !c.shift;
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_key_erase(move || {
            let mut c = ctrl.borrow_mut();
            c.draft.pop();
            c.notice.clear();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_key_clear(move || {
            let mut c = ctrl.borrow_mut();
            c.draft.clear();
            c.notice.clear();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_key_cancel(move || {
            let mut c = ctrl.borrow_mut();
            c.notice.clear();
            c.active_page = "network".into();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
    {
        let ctrl = ctrl.clone();
        let dirty = dirty.clone();
        let refresh = refresh.clone();
        ui.on_key_save(move || {
            let mut c = ctrl.borrow_mut();
            c.save_editor();
            refresh(&c, false);
            *dirty.borrow_mut() = true;
        });
    }
}

/// Renders Slint UI into a reusable RGB24 byte buffer (eliminates 1.15 MB/frame heap churn on Pi Zero 2 W).
fn render_rgb24_into(
    window: &MinimalSoftwareWindow,
    width: u32,
    height: u32,
    buf: &mut Vec<Rgb8Pixel>,
    rgb_out: &mut Vec<u8>,
) {
    let target_size = PhysicalSize::new(width, height);
    if window.size() != target_size {
        let scale = width as f32 / 800.0;
        window.set_size(target_size);
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
    }
    slint::platform::update_timers_and_animations();
    buf.resize((width * height) as usize, Rgb8Pixel::new(0, 0, 0));
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(buf, width as usize);
    });

    rgb_out.clear();
    let needed = (width * height * 3) as usize;
    if rgb_out.capacity() < needed {
        rgb_out.reserve(needed - rgb_out.capacity());
    }
    for p in buf.iter() {
        rgb_out.push(p.r);
        rgb_out.push(p.g);
        rgb_out.push(p.b);
    }
}

fn render_rgb24(
    window: &MinimalSoftwareWindow,
    width: u32,
    height: u32,
    buf: &mut Vec<Rgb8Pixel>,
) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    render_rgb24_into(window, width, height, buf, &mut rgb);
    rgb
}

fn has_idr_nal(data: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                if (data[i + 3] & 0x1f) == 5 {
                    return true;
                }
                i += 3;
                continue;
            }
            if i + 4 < data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                if (data[i + 4] & 0x1f) == 5 {
                    return true;
                }
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    false
}

/// Long-lived zero-latency `ffmpeg` libx264 worker that encodes 800x480 RGB24
/// frames in ~25-35 ms on Raspberry Pi Zero 2 W (vs ~450 ms per fork/exec).
struct PersistentH264Encoder {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: mpsc::Receiver<Vec<u8>>,
    width: u32,
    height: u32,
    chroma: i32,
}

impl PersistentH264Encoder {
    fn spawn(width: u32, height: u32, chroma: i32) -> Result<Self, String> {
        let mut child = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pixel_format",
                "rgb24",
                "-video_size",
                &format!("{width}x{height}"),
                "-framerate",
                "30",
                "-i",
                "pipe:0",
                "-an",
                "-pix_fmt",
                "yuv420p",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-crf",
                "16",
                "-profile:v",
                "high",
                "-threads",
                "1",
                "-x264-params",
                &format!(
                    "keyint=1:bframes=0:rc-lookahead=0:sync-lookahead=0:cabac=1:8x8dct=1:chroma-qp-offset={chroma}:deblock=0,0:repeat-headers=1:slices=1"
                ),
                "-flush_packets",
                "1",
                "-f",
                "h264",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn persistent ffmpeg: {e}"))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "persistent ffmpeg missing stdin".to_string())?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "persistent ffmpeg missing stdout".to_string())?;

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        std::thread::Builder::new()
            .name("h264-rx".into())
            .spawn(move || {
                let mut buf = vec![0u8; 32 * 1024];
                loop {
                    match stdout.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if tx.send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
            .map_err(|e| format!("spawn h264 reader thread: {e}"))?;

        Ok(Self {
            child,
            stdin: Some(stdin),
            rx,
            width,
            height,
            chroma,
        })
    }

    fn matches(&self, width: u32, height: u32, chroma: i32) -> bool {
        self.width == width && self.height == height && self.chroma == chroma
    }

    fn encode_raw(&mut self, rgb24: &[u8]) -> Result<Vec<u8>, String> {
        // Drop any unexpected stale bytes before pushing the next frame.
        while self.rx.try_recv().is_ok() {}

        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| "persistent ffmpeg stdin closed".to_string())?;
        stdin
            .write_all(rgb24)
            .map_err(|e| format!("persistent ffmpeg write: {e}"))?;
        stdin
            .flush()
            .map_err(|e| format!("persistent ffmpeg flush: {e}"))?;

        let mut raw = Vec::with_capacity(64 * 1024);
        let deadline = Instant::now() + Duration::from_millis(1500);
        let mut saw_idr = false;
        while Instant::now() < deadline {
            let wait = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(wait) {
                Ok(chunk) => {
                    raw.extend_from_slice(&chunk);
                    if has_idr_nal(&raw) {
                        saw_idr = true;
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err("persistent ffmpeg timeout waiting for IDR".into());
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("persistent ffmpeg stdout closed".into());
                }
            }
        }
        if !saw_idr {
            return Err("persistent ffmpeg produced no IDR".into());
        }

        // Drain any remaining pipe chunks belonging to the same IDR access unit.
        // With `-flush_packets 1` + `slices=1`, trailing chunks arrive within 1-2 ms.
        let drain_deadline = Instant::now() + Duration::from_millis(35);
        while Instant::now() < drain_deadline {
            match self.rx.recv_timeout(Duration::from_millis(4)) {
                Ok(chunk) => raw.extend_from_slice(&chunk),
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        Ok(raw)
    }
}

impl Drop for PersistentH264Encoder {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn encode_h264_oneshot(
    rgb24: &[u8],
    width: u32,
    height: u32,
    chroma: i32,
    target_cfg: &[u8],
) -> Result<Vec<u8>, String> {
    let mut child = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pixel_format",
            "rgb24",
            "-video_size",
            &format!("{width}x{height}"),
            "-framerate",
            "30",
            "-i",
            "pipe:0",
            "-frames:v",
            "1",
            "-an",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "16",
            "-profile:v",
            "high",
            "-threads",
            "1",
            "-x264-params",
            &format!(
                "keyint=1:bframes=0:cabac=1:8x8dct=1:chroma-qp-offset={chroma}:deblock=0,0:slices=1"
            ),
            "-f",
            "h264",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn ffmpeg: {e}"))?;

    let stdin = child.stdin.take();
    let input_bytes = rgb24.to_vec();
    let writer = std::thread::spawn(move || -> Result<(), String> {
        if let Some(mut stdin) = stdin {
            stdin
                .write_all(&input_bytes)
                .map_err(|e| format!("ffmpeg stdin: {e}"))?;
        }
        Ok(())
    });

    let mut raw_h264 = Vec::with_capacity(64 * 1024);
    if let Some(mut stdout) = child.stdout.take() {
        stdout
            .read_to_end(&mut raw_h264)
            .map_err(|e| format!("ffmpeg stdout: {e}"))?;
    }

    writer
        .join()
        .map_err(|_| "ffmpeg stdin thread panicked".to_string())??;

    let status = child.wait().map_err(|e| format!("ffmpeg wait: {e}"))?;
    if !status.success() {
        let mut err_msg = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            let _ = stderr.read_to_string(&mut err_msg);
        }
        return Err(format!("ffmpeg exited {status}: {err_msg}"));
    }

    align_h264(&raw_h264, target_cfg).map_err(|e| format!("h264 align: {e}"))
}

fn encode_h264_aligned(
    rgb24: &[u8],
    width: u32,
    height: u32,
    reference_h264: &Path,
    cache: &mut HashMap<(u32, u32), (Vec<u8>, i32)>,
    encoder: &mut Option<PersistentH264Encoder>,
) -> Result<Vec<u8>, String> {
    let (target_cfg, chroma) = if let Some(entry) = cache.get(&(width, height)) {
        (entry.0.clone(), entry.1)
    } else {
        let ref_bytes = fs::read(reference_h264)
            .map_err(|e| format!("read {}: {e}", reference_h264.display()))?;
        let parsed = extract_target_config(&ref_bytes).map_err(|e| e.to_string())?;
        cache.insert((width, height), parsed.clone());
        parsed
    };

    if !encoder
        .as_ref()
        .is_some_and(|enc| enc.matches(width, height, chroma))
    {
        *encoder = PersistentH264Encoder::spawn(width, height, chroma).ok();
    }

    if let Some(enc) = encoder.as_mut() {
        match enc
            .encode_raw(rgb24)
            .and_then(|raw| align_h264(&raw, &target_cfg).map_err(|e| format!("h264 align: {e}")))
        {
            Ok(aligned) => return Ok(aligned),
            Err(err) => {
                eprintln!("DASHBOARD_PERSIST_ENC_FALLBACK {err}");
                *encoder = None;
            }
        }
    }

    encode_h264_oneshot(rgb24, width, height, chroma, &target_cfg)
}

fn init_headless_window() -> Result<Rc<MinimalSoftwareWindow>, String> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    let platform = HeadlessPlatform {
        window: window.clone(),
        start: Instant::now(),
    };
    slint::platform::set_platform(Box::new(platform))
        .map_err(|e| format!("set_platform: {e}"))?;
    Ok(window)
}

/// Run headless CarFluxoid projected dashboard daemon on Raspberry Pi.
pub fn run_daemon(paths: Paths) -> Result<(), String> {
    let window = init_headless_window()?;
    fs::create_dir_all(&paths.runtime).map_err(|e| format!("mkdir runtime: {e}"))?;

    let ctrl = Rc::new(RefCell::new(DashboardController::new(paths.clone(), false)));
    let dirty = Rc::new(RefCell::new(true));

    let ui = DashboardWindow::new().map_err(|e| format!("DashboardWindow::new: {e}"))?;
    if let Some(logo) = load_logo_image(&paths.settings) {
        ui.set_car_logo(logo);
        ui.set_has_car_logo(true);
    }
    wire_callbacks(&ui, ctrl.clone(), dirty.clone());
    refresh_qr_codes(&ui, &ctrl.borrow());
    sync_ui(&ui, &ctrl.borrow(), false);

    let endpoint = paths.runtime.join("input.sock");
    let _ = fs::remove_file(&endpoint);
    let server = UnixDatagram::bind(&endpoint)
        .map_err(|e| format!("bind {}: {e}", endpoint.display()))?;
    server
        .set_read_timeout(Some(Duration::from_millis(20)))
        .map_err(|e| format!("set_read_timeout: {e}"))?;

    let mut pixel_buf = Vec::new();
    let mut rgb_buf = Vec::with_capacity(800 * 480 * 3);
    let mut cfg_cache: HashMap<(u32, u32), (Vec<u8>, i32)> = HashMap::new();
    let mut encoder: Option<PersistentH264Encoder> = None;
    let mut last_telemetry_refresh = Instant::now();
    let mut last_obd_publish = Instant::now();
    let mut last_alert_poll = Instant::now() - Duration::from_secs(1);
    let mut last_obd_mtime = fs::metadata(paths.bridge.join("obd.json"))
        .and_then(|m| m.modified())
        .ok();
    let mut last_logo_mtime = fs::metadata(paths.settings.join("logo.png"))
        .and_then(|m| m.modified())
        .ok();
    let mut was_carplay_foreground = false;

    let publish = |ui: &DashboardWindow,
                   window: &MinimalSoftwareWindow,
                   ctrl: &mut DashboardController,
                   pixel_buf: &mut Vec<Rgb8Pixel>,
                   rgb_buf: &mut Vec<u8>,
                   cfg_cache: &mut HashMap<(u32, u32), (Vec<u8>, i32)>,
                   encoder: &mut Option<PersistentH264Encoder>| {
        let (w, h) = ctrl.dimensions();
        ctrl.size = (w, h);
        let ref_h264 = ctrl.paths.assets.join(format!("attente-{w}x{h}.h264"));

        // 1. Render & publish active menu screen (reusing rgb_buf: 0 heap allocs/frame)
        sync_ui(ui, ctrl, false);
        render_rgb24_into(window, w, h, pixel_buf, rgb_buf);
        match encode_h264_aligned(rgb_buf, w, h, &ref_h264, cfg_cache, encoder) {
            Ok(h264) => {
                let target = ctrl.paths.runtime.join(format!("dashboard-{w}x{h}.h264"));
                if let Err(e) = atomic_write(&target, &h264, false) {
                    eprintln!("DASHBOARD_WRITE_ERR {}: {e}", target.display());
                }
            }
            Err(e) => eprintln!("DASHBOARD_ENCODE_ERR {e}"),
        }

        // 2. Render & publish waiting screen when resolution or BT name changed
        let wait_key = ((w, h), ctrl.radio_name("bluetooth"));
        let wait_path = ctrl.paths.runtime.join(format!("dashboard-wait-{w}x{h}.h264"));
        if ctrl.waiting_key.as_ref() != Some(&wait_key) || !wait_path.is_file() {
            sync_ui(ui, ctrl, true);
            render_rgb24_into(window, w, h, pixel_buf, rgb_buf);
            match encode_h264_aligned(rgb_buf, w, h, &ref_h264, cfg_cache, encoder) {
                Ok(h264) => {
                    if let Err(e) = atomic_write(&wait_path, &h264, false) {
                        eprintln!("DASHBOARD_WAIT_WRITE_ERR {}: {e}", wait_path.display());
                    } else {
                        ctrl.waiting_key = Some(wait_key);
                    }
                }
                Err(e) => eprintln!("DASHBOARD_WAIT_ENCODE_ERR {e}"),
            }
            // Restore menu state in Slint tree so touch coordinates always match menu layout
            sync_ui(ui, ctrl, false);
            render_rgb24_into(window, w, h, pixel_buf, rgb_buf);
        }
    };

    publish(
        &ui,
        &window,
        &mut ctrl.borrow_mut(),
        &mut pixel_buf,
        &mut rgb_buf,
        &mut cfg_cache,
        &mut encoder,
    );
    *dirty.borrow_mut() = false;

    let mut rx = [0u8; 32];
    loop {
        if let Ok(n) = server.recv(&mut rx) {
            if n == 5 && rx[0] == 0xFE {
                // Steering wheel / browse knob shortcut: jump straight to Perf Corsa view!
                {
                    let mut c = ctrl.borrow_mut();
                    c.cancel_pending_auto_start();
                    c.active_page = "perf".into();
                    c.perf_tab = "corsa".into();
                    sync_ui(&ui, &c, false);
                }
                *dirty.borrow_mut() = true;
            } else if n == 5 {
                let raw_action = rx[0];
                let waiting = (raw_action & 0x80) != 0;
                let action = raw_action & 0x7f;
                let px = u16::from_le_bytes([rx[1], rx[2]]) as f32;
                let py = u16::from_le_bytes([rx[3], rx[4]]) as f32;
                let (w, h) = ctrl.borrow().size;
                let lx = px * 800.0 / (w.max(1) as f32);
                let ly = py * 480.0 / (h.max(1) as f32);
                let pos = LogicalPosition::new(lx, ly);

                if waiting {
                    // Dispatch into waiting layout so "Retour au menu" hit-tests cleanly
                    sync_ui(&ui, &ctrl.borrow(), true);
                    window.request_redraw();
                    window.draw_if_needed(|r| {
                        r.render(&mut pixel_buf, w as usize);
                    });
                }

                let event = match action {
                    0 => Some(WindowEvent::PointerPressed {
                        position: pos,
                        button: PointerEventButton::Left,
                    }),
                    1 => Some(WindowEvent::PointerReleased {
                        position: pos,
                        button: PointerEventButton::Left,
                    }),
                    2 => Some(WindowEvent::PointerMoved { position: pos }),
                    _ => None,
                };
                if let Some(ev) = event {
                    window.dispatch_event(ev);
                }

                if waiting && !*dirty.borrow() {
                    sync_ui(&ui, &ctrl.borrow(), false);
                }
            }
        }

        let mut need_publish = *dirty.borrow();
        {
            let mut c = ctrl.borrow_mut();
            if c.check_carplay_job() {
                need_publish = true;
            }
            if c.maybe_auto_start() {
                need_publish = true;
            }
            if c.size != c.dimensions() {
                need_publish = true;
            }
        }

        // Live dynamic refresh (~12-15 FPS cap on Perf, ~0.8 FPS on Home) whenever obd.json updates.
        // Skip background Slint + H.264 re-encoding completely when Apple CarPlay is currently active
        // on the head unit (`video.sock.screen == "carplay"`) — cuts idle Pi Zero 2 W CPU from ~40% to <1%!
        let carplay_foreground = fs::read_to_string(paths.bridge.join("video.sock.screen"))
            .map(|s| s.trim() == "carplay")
            .unwrap_or(false);
        if was_carplay_foreground && !carplay_foreground {
            // Returning from CarPlay -> immediately refresh clock, OBD, weather, and media once.
            need_publish = true;
        }
        was_carplay_foreground = carplay_foreground;

        let page_now = ctrl.borrow().active_page.clone();
        let min_interval = if page_now == "perf" {
            Duration::from_millis(60)
        } else if page_now == "home" || page_now == "stations" {
            Duration::from_millis(1200)
        } else {
            Duration::from_secs(3600)
        };
        if !carplay_foreground && (page_now == "perf" || page_now == "home" || page_now == "stations") && last_obd_publish.elapsed() >= min_interval {
            let cur_obd_mtime = fs::metadata(paths.bridge.join("obd.json"))
                .and_then(|m| m.modified())
                .ok();
            let cur_media_mtime = if page_now == "home" {
                fs::metadata(paths.bridge.join("media.json"))
                    .and_then(|m| m.modified())
                    .ok()
            } else {
                None
            };
            let cur_info_mtime = if page_now == "home" || page_now == "stations" {
                fs::metadata(paths.bridge.join("infotainment.json"))
                    .and_then(|m| m.modified())
                    .ok()
            } else {
                None
            };
            let combined = [cur_obd_mtime, cur_media_mtime, cur_info_mtime]
                .into_iter()
                .flatten()
                .max();
            if combined != last_obd_mtime {
                last_obd_mtime = combined;
                last_obd_publish = Instant::now();
                need_publish = true;
            }
        }

        // Continuous background alert-flash, live radar countdown & end-of-trip summary check (4 Hz)
        let alert_ctrl_ev = if last_alert_poll.elapsed() >= Duration::from_millis(250) {
            last_alert_poll = Instant::now();
            let c = ctrl.borrow();
            let (_, ev) = c.poll_alert_flash();
            if c.active_radar_alert().active || (!carplay_foreground && c.active_section_radar().active) {
                need_publish = true;
            }
            ev
        } else {
            None
        };
        if let Some(ev) = alert_ctrl_ev {
            // Render the alert / trip summary card (or clean restored screen) BEFORE signalling aa-phone!
            publish(
                &ui,
                &window,
                &mut ctrl.borrow_mut(),
                &mut pixel_buf,
                &mut rgb_buf,
                &mut cfg_cache,
                &mut encoder,
            );
            *dirty.borrow_mut() = false;
            need_publish = false;
            ctrl.borrow_mut().shell_action(ev);
        }

        // Refresh live telemetry (CPU temp / GPS / Day-Night) every 15 s when on Home/System (and not hidden behind CarPlay)
        if !carplay_foreground && last_telemetry_refresh.elapsed() >= Duration::from_secs(15) {
            last_telemetry_refresh = Instant::now();
            let cur_logo_mtime = fs::metadata(paths.settings.join("logo.png"))
                .and_then(|m| m.modified())
                .ok();
            if cur_logo_mtime != last_logo_mtime {
                last_logo_mtime = cur_logo_mtime;
                if let Some(logo) = load_logo_image(&paths.settings) {
                    ui.set_car_logo(logo);
                    ui.set_has_car_logo(true);
                }
                need_publish = true;
            } else {
                let page = ctrl.borrow().active_page.clone();
                if page == "home" || page == "stations" {
                    need_publish = true;
                }
            }
        }

        if need_publish {
            publish(
                &ui,
                &window,
                &mut ctrl.borrow_mut(),
                &mut pixel_buf,
                &mut rgb_buf,
                &mut cfg_cache,
                &mut encoder,
            );
            *dirty.borrow_mut() = false;
        }
    }
}

/// Render all screens to PNG files in `out_dir` for crisp visual verification.
pub fn render_screenshots(out_dir: &Path, logo_path: Option<&Path>) -> Result<(), String> {
    let window = init_headless_window()?;
    fs::create_dir_all(out_dir).map_err(|e| format!("mkdir {}: {e}", out_dir.display()))?;

    let tmp = std::env::temp_dir().join("carfluxoid-shots-state");
    let _ = fs::remove_dir_all(&tmp);
    let _ = fs::create_dir_all(&tmp);
    let _ = fs::write(tmp.join("video.sock.display"), "800 480 0 32\n");
    let _ = fs::write(
        tmp.join("media.json"),
        r#"{"state":2,"playing":true,"title":"Midnight City","artist":"M83 · Hurry Up, We're Dreaming","app":"Spotify"}"#,
    );
    let _ = fs::write(
        tmp.join("infotainment.json"),
        r#"{"weather_temp_c":14,"weather_icon":"⛅","weather_desc":"Éclaircies","rain_prob_pct":15,"city":"Lyon","fuel_price_eur":1.689,"home_action_enabled":true,"home_action_label":"Portail","home_near":true,"phone_app_online_ts":0}"#,
    );
    let obd_warm = r#"{"connected":true,"rpm":3780,"speed_kmh":118,"gear":"4","boost_bar":1.18,"power_hp":116,"torque_nm":298,"coolant_c":89,"fuel_level_pct":68,"battery_v":14.2,"fuel_l_per_100km":5.4,"pedal_pct":78,"rail_bar":1240,"egr_pct":8,"dpf_soot_pct":34,"dpf_temp_c":320,"g_lon":0.34,"g_lat":-0.18,"active_trip":{"distance_km":18.4,"duration_s":1140,"avg_l_per_100km":5.2,"fuel_used_l":0.96,"eco_score":86}}"#;
    let obd_cold = r#"{"connected":true,"rpm":2250,"speed_kmh":52,"gear":"3","boost_bar":0.22,"power_hp":38,"torque_nm":145,"coolant_c":46,"fuel_level_pct":68,"battery_v":14.3,"fuel_l_per_100km":6.1,"pedal_pct":28,"rail_bar":520,"egr_pct":32,"dpf_soot_pct":34,"dpf_temp_c":180,"g_lon":0.08,"g_lat":0.04,"active_trip":{"distance_km":2.1,"duration_s":210,"avg_l_per_100km":6.4,"fuel_used_l":0.13,"eco_score":91}}"#;
    let _ = fs::write(tmp.join("obd.json"), obd_warm);

    let paths = Paths {
        settings: tmp.clone(),
        assets: Path::new("assets/waiting").to_path_buf(),
        runtime: tmp.clone(),
        bridge: tmp.clone(),
    };
    let mut ctrl = DashboardController::new(paths, true);
    ctrl.notice.clear();

    let ui = DashboardWindow::new().map_err(|e| format!("DashboardWindow::new: {e}"))?;
    if let Some(lp) = logo_path {
        if let Ok(bytes) = fs::read(lp) {
            if let Ok(img) = image::load_from_memory(&bytes) {
                let rgba = img.resize(128, 128, image::imageops::FilterType::Lanczos3).to_rgba8();
                let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(rgba.width(), rgba.height());
                buf.make_mut_bytes().copy_from_slice(rgba.as_raw());
                ui.set_car_logo(slint::Image::from_rgba8(buf));
                ui.set_has_car_logo(true);
            }
        }
    }

    let mut pixel_buf = Vec::new();
    let shots: [(&str, &str, &str, bool, bool); 7] = [
        ("01_home_multimedia.png", "home", "corsa", false, false),
        ("02_perf_corsa_shiftlight.png", "perf", "corsa", false, false),
        ("03_perf_alfa_quadrifoglio.png", "perf", "quadrifoglio", false, false),
        ("04_perf_autoroute_nuit.png", "perf", "minimal", false, false),
        ("05_perf_moteur_froid.png", "perf", "corsa", true, false),
        ("06_settings_ambiances.png", "settings", "corsa", false, false),
        ("08_stations_gazole.png", "stations", "corsa", false, false),
    ];

    for (filename, page, theme, cold, day) in shots {
        let _ = fs::write(tmp.join("obd.json"), if cold { obd_cold } else { obd_warm });
        ctrl.set_cockpit_theme(theme);
        ctrl.notice.clear();
        ctrl.active_page = page.to_string();
        ctrl.perf_tab = "corsa".into();
        sync_ui(&ui, &ctrl, false);
        ui.set_oem_name("Fiat".into());
        ui.set_day_mode(day);

        let rgb = render_rgb24(&window, 800, 480, &mut pixel_buf);
        let img = image::RgbImage::from_raw(800, 480, rgb)
            .ok_or_else(|| "failed to build RgbImage".to_string())?;
        let dest = out_dir.join(filename);
        img.save(&dest)
            .map_err(|e| format!("save {}: {e}", dest.display()))?;
        println!("Saved {}", dest.display());
    }

    // 7. Automatic End-of-Trip Summary Overlay (Porsche / Audi style)
    let _ = fs::write(tmp.join("obd.json"), obd_warm);
    ctrl.trigger_demo_trip_summary(false);
    ctrl.active_page = "home".into();
    sync_ui(&ui, &ctrl, false);
    ui.set_oem_name("Fiat".into());
    ui.set_day_mode(false);
    let rgb = render_rgb24(&window, 800, 480, &mut pixel_buf);
    let img = image::RgbImage::from_raw(800, 480, rgb)
        .ok_or_else(|| "failed to build RgbImage".to_string())?;
    let dest = out_dir.join("07_bilan_fin_trajet.png");
    img.save(&dest)
        .map_err(|e| format!("save {}: {e}", dest.display()))?;
    println!("Saved {}", dest.display());

    // 8, 9 & 10. Real Fake GPS Lufop Radar Approach HUD Simulations using real speedcam.txt EURO+ format
    let _ = fs::write(
        tmp.join("speedcam.txt"),
        "X,Y,TYPE,SPEED,DIRTYPE,DIRECTION\n\
         4.892000,45.764000,1,90,2,0\n\
         4.892000,45.764000,69,0,1,90\n\
         4.892000,45.800000,1,90,1,0\n\
         4.892000,45.840000,69,0,2,0\n",
    );
    let mut sim_ctrl = DashboardController::new(
        Paths {
            settings: tmp.clone(),
            assets: Path::new("assets/waiting").to_path_buf(),
            runtime: tmp.clone(),
            bridge: tmp.clone(),
        },
        true,
    );
    let deg_per_m = 1.0 / 111_195.0;

    // Scenario A: Normal approach at 88 km/h toward Fixed 90 radar (snapshot at ~340 m during live countdown!)
    let obd_88 = obd_warm.replace("\"speed_kmh\":118", "\"speed_kmh\":88");
    let _ = fs::write(tmp.join("obd.json"), &obd_88);
    for d_m in (300..=1100).rev().step_by(40) {
        let car_lat = 45.764000 - (d_m as f64) * deg_per_m;
        let _ = fs::write(
            tmp.join("video.sock.gps.json"),
            format!(r#"{{"lat":{car_lat:.6},"lon":4.892000,"speed_kmh":88.0,"bearing":0.0}}"#),
        );
        std::thread::sleep(Duration::from_millis(2));
        let _ = sim_ctrl.poll_alert_flash();
    }
    let r_norm = sim_ctrl.active_radar_alert();
    println!("FAKE_GPS_NORMAL live HUD -> active={} dist={} limit={} speed={} label={}", r_norm.active, r_norm.distance_text, r_norm.limit_text, r_norm.speed_text, r_norm.kind_label);
    sync_ui(&ui, &sim_ctrl, false);
    ui.set_oem_name("Fiat".into());
    ui.set_day_mode(false);
    let rgb = render_rgb24(&window, 800, 480, &mut pixel_buf);
    let img = image::RgbImage::from_raw(800, 480, rgb).ok_or_else(|| "failed to build RgbImage".to_string())?;
    let dest = out_dir.join("09_radar_lufop_normal.png");
    img.save(&dest).map_err(|e| format!("save {}: {e}", dest.display()))?;
    println!("Saved {}", dest.display());

    sim_ctrl.dismiss_alert_flash();

    // Scenario B: Overspeed approach at 104 km/h toward Fixed 90 radar (snapshot at ~260 m -> RED RALENTIR!)
    let obd_104 = obd_warm.replace("\"speed_kmh\":118", "\"speed_kmh\":104");
    let _ = fs::write(tmp.join("obd.json"), &obd_104);
    for d_m in (260..=1100).rev().step_by(40) {
        let car_lat = 45.800000 - (d_m as f64) * deg_per_m;
        let _ = fs::write(
            tmp.join("video.sock.gps.json"),
            format!(r#"{{"lat":{car_lat:.6},"lon":4.892000,"speed_kmh":104.0,"bearing":0.0}}"#),
        );
        std::thread::sleep(Duration::from_millis(2));
        let _ = sim_ctrl.poll_alert_flash();
    }
    let r_over = sim_ctrl.active_radar_alert();
    println!("FAKE_GPS_OVERSPEED live HUD -> active={} overspeed={} dist={} limit={} speed={}", r_over.active, r_over.overspeed, r_over.distance_text, r_over.limit_text, r_over.speed_text);
    sync_ui(&ui, &sim_ctrl, false);
    ui.set_oem_name("Fiat".into());
    ui.set_day_mode(false);
    let rgb = render_rgb24(&window, 800, 480, &mut pixel_buf);
    let img = image::RgbImage::from_raw(800, 480, rgb).ok_or_else(|| "failed to build RgbImage".to_string())?;
    let dest = out_dir.join("10_radar_lufop_survitesse.png");
    img.save(&dest).map_err(|e| format!("save {}: {e}", dest.display()))?;
    println!("Saved {}", dest.display());

    sim_ctrl.dismiss_alert_flash();

    // Scenario C: Red Light Camera (TYPE 69) in town at 46 km/h -> Traffic Light HUD!
    let obd_46 = obd_warm.replace("\"speed_kmh\":118", "\"speed_kmh\":46");
    let _ = fs::write(tmp.join("obd.json"), &obd_46);
    for d_m in (180..=700).rev().step_by(40) {
        let car_lat = 45.840000 - (d_m as f64) * deg_per_m;
        let _ = fs::write(
            tmp.join("video.sock.gps.json"),
            format!(r#"{{"lat":{car_lat:.6},"lon":4.892000,"speed_kmh":46.0,"bearing":0.0}}"#),
        );
        std::thread::sleep(Duration::from_millis(2));
        let _ = sim_ctrl.poll_alert_flash();
    }
    let r_feu = sim_ctrl.active_radar_alert();
    println!("FAKE_GPS_REDLIGHT live HUD -> active={} kind={} dist={} label={}", r_feu.active, r_feu.kind, r_feu.distance_text, r_feu.kind_label);
    sync_ui(&ui, &sim_ctrl, false);
    ui.set_oem_name("Fiat".into());
    ui.set_day_mode(false);
    let rgb = render_rgb24(&window, 800, 480, &mut pixel_buf);
    let img = image::RgbImage::from_raw(800, 480, rgb).ok_or_else(|| "failed to build RgbImage".to_string())?;
    let dest = out_dir.join("11_radar_lufop_feu_rouge.png");
    img.save(&dest).map_err(|e| format!("save {}: {e}", dest.display()))?;
    println!("Saved {}", dest.display());

    sim_ctrl.dismiss_alert_flash();

    // Scenario D: Compact Radar Tronçon Banner on Home tab (average speed live tracking!)
    let _ = fs::write(tmp.join("obd.json"), obd_warm);
    sim_ctrl.active_page = "home".into();
    sim_ctrl.trigger_demo_section_radar(false);
    sync_ui(&ui, &sim_ctrl, false);
    ui.set_oem_name("Fiat".into());
    ui.set_day_mode(false);
    let rgb = render_rgb24(&window, 800, 480, &mut pixel_buf);
    let img = image::RgbImage::from_raw(800, 480, rgb).ok_or_else(|| "failed to build RgbImage".to_string())?;
    let dest = out_dir.join("12_radar_troncon_bandeau.png");
    img.save(&dest).map_err(|e| format!("save {}: {e}", dest.display()))?;
    println!("Saved {}", dest.display());

    // Scenario E: Compact Radar Tronçon Banner on Perf tab in OVERSPEED (red!)
    sim_ctrl.active_page = "perf".into();
    sim_ctrl.perf_tab = "corsa".into();
    sim_ctrl.trigger_demo_section_radar(true);
    sync_ui(&ui, &sim_ctrl, false);
    ui.set_oem_name("Fiat".into());
    ui.set_day_mode(false);
    let rgb = render_rgb24(&window, 800, 480, &mut pixel_buf);
    let img = image::RgbImage::from_raw(800, 480, rgb).ok_or_else(|| "failed to build RgbImage".to_string())?;
    let dest = out_dir.join("13_radar_troncon_survitesse.png");
    img.save(&dest).map_err(|e| format!("save {}: {e}", dest.display()))?;
    println!("Saved {}", dest.display());

    sim_ctrl.dismiss_section_radar();

    let _ = fs::remove_dir_all(&tmp);
    Ok(())
}

/// Interactive 800x480 native desktop preview window (macOS / Linux desktop).
/// Polls `/tmp/carfluxoid-preview-settings/obd.json` & `video.sock.display` at 10 Hz
/// so `scripts/obd-sim.py` can drive the real Uconnect OBD Sport screen interactively.
#[cfg(feature = "preview")]
pub fn run_preview(logo_path: Option<&Path>) -> Result<(), String> {
    let tmp = std::env::temp_dir().join("carfluxoid-preview-settings");
    let _ = fs::create_dir_all(&tmp);
    let disp_path = tmp.join("video.sock.display");
    if !disp_path.exists() {
        // Default to Fiat Tipo Uconnect 7" geometry with safe margins (0, 32).
        let _ = fs::write(&disp_path, "800 480 0 32\n");
    }
    let paths = Paths {
        settings: tmp.clone(),
        assets: Path::new("assets/waiting").to_path_buf(),
        runtime: tmp.clone(),
        bridge: tmp,
    };
    let mut initial_ctrl = DashboardController::new(paths, true);
    initial_ctrl.active_page = "home".into();
    let ctrl = Rc::new(RefCell::new(initial_ctrl));
    let dirty = Rc::new(RefCell::new(false));
    let ui = DashboardWindow::new().map_err(|e| format!("DashboardWindow::new: {e}"))?;

    if let Some(lp) = logo_path {
        if let Ok(bytes) = fs::read(lp) {
            if let Ok(img) = image::load_from_memory(&bytes) {
                let rgba = img.resize(128, 128, image::imageops::FilterType::Lanczos3).to_rgba8();
                let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(rgba.width(), rgba.height());
                buf.make_mut_bytes().copy_from_slice(rgba.as_raw());
                ui.set_car_logo(slint::Image::from_rgba8(buf));
                ui.set_has_car_logo(true);
            }
        }
    }

    wire_callbacks(&ui, ctrl.clone(), dirty);
    refresh_qr_codes(&ui, &ctrl.borrow());
    sync_ui(&ui, &ctrl.borrow(), false);
    ui.set_oem_name("Fiat".into());

    let ui_weak = ui.as_weak();
    let ctrl_poll = ctrl.clone();
    let toggle_path = std::env::temp_dir().join("carfluxoid-preview-settings/toggle-perf.txt");
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(80),
        move || {
            if let Some(w) = ui_weak.upgrade() {
                if fs::remove_file(&toggle_path).is_ok() {
                    let mut cm = ctrl_poll.borrow_mut();
                    if cm.active_page == "perf" {
                        cm.active_page = "home".into();
                    } else {
                        cm.active_page = "perf".into();
                        cm.perf_tab = "corsa".into();
                    }
                }
                let c = ctrl_poll.borrow();
                let (_, ev) = c.poll_alert_flash();
                if let Some(code) = ev {
                    play_preview_chime(code);
                }
                sync_ui(&w, &c, false);
                w.set_oem_name("Fiat".into());
            }
        },
    );

    ui.run().map_err(|e| format!("ui.run: {e}"))
}

/// Plays the exact matching Pi radar/alert tone on macOS/Linux desktop during `--preview` simulation.
#[cfg(feature = "preview")]
fn play_preview_chime(ev: u8) {
    let kind: u8 = match ev {
        11 => 4, // Radar approach double chime (880 -> 1175 Hz)
        12 => 5, // Radar overspeed urgent triple beep (1480 / 1760 / 1760 Hz)
        13 => 6, // Radar passed soft descending confirmation (1046 -> 784 Hz)
        14 => 7, // 200m -> 0m gentle repeating tick (988 Hz, 55 ms)
        15 => 8, // 200m -> 0m overspeed repeating tick (1318 Hz, 70 ms)
        _ => return,
    };
    std::thread::spawn(move || {
        let rate: u32 = 16_000;
        let ms: u32 = match kind {
            5 => 390,
            4 => 320,
            6 => 160,
            8 => 70,
            7 => 55,
            _ => 150,
        };
        let total = (rate * ms / 1000) as usize;
        let mut pcm = Vec::with_capacity(total * 2);
        let mut phase: f64 = 0.0;
        for s in 0..total {
            let t_ms = (s as u32) * 1000 / rate;
            let (freq, seg_pos, seg_len, gain): (f64, u32, u32, f64) = match kind {
                4 => {
                    if t_ms < 115 { (880.0, t_ms, 115, 0.52) }
                    else if t_ms >= 170 { (1175.0, t_ms - 170, 150, 0.52) }
                    else { (0.0, 0, 1, 0.0) }
                }
                5 => {
                    if t_ms < 90 { (1480.0, t_ms, 90, 0.62) }
                    else if (145..235).contains(&t_ms) { (1760.0, t_ms - 145, 90, 0.62) }
                    else if t_ms >= 290 { (1760.0, t_ms - 290, 100, 0.62) }
                    else { (0.0, 0, 1, 0.0) }
                }
                6 => {
                    if t_ms < 75 { (1046.0, t_ms, 75, 0.35) }
                    else { (784.0, t_ms - 75, 85, 0.35) }
                }
                7 => (988.0, t_ms, ms, 0.28),
                8 => (1318.0, t_ms, ms, 0.44),
                _ => (if t_ms < ms / 2 { 880.0 } else { 1175.0 }, t_ms, ms, 0.45),
            };
            let v = if freq > 0.0 {
                phase += 2.0 * std::f64::consts::PI * freq / f64::from(rate);
                let fade = 10u32.min((seg_len / 3).max(1));
                let env = if seg_pos < fade {
                    f64::from(seg_pos) / f64::from(fade)
                } else if seg_pos + fade > seg_len {
                    f64::from(seg_len.saturating_sub(seg_pos)) / f64::from(fade)
                } else {
                    1.0
                };
                (phase.sin() * env * gain * 32_000.0) as i16
            } else {
                0i16
            };
            pcm.extend_from_slice(&v.to_le_bytes());
        }
        let data_len = pcm.len() as u32;
        let mut wav = Vec::with_capacity(44 + pcm.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend_from_slice(&pcm);
        let path = std::env::temp_dir().join(format!("cfx-chime-{kind}.wav"));
        if fs::write(&path, wav).is_ok() {
            #[cfg(target_os = "macos")]
            let _ = Command::new("afplay").arg(&path).status();
            #[cfg(target_os = "linux")]
            let _ = Command::new("aplay").arg("-q").arg(&path).status();
        }
    });
}

/// Self-test: verify headless Slint software rendering works cleanly in memory.
pub fn self_test() -> Result<(), String> {
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    let _guard = TEST_LOCK.lock().ok();
    let window = init_headless_window()?;
    let ui = DashboardWindow::new().map_err(|e| format!("DashboardWindow::new: {e}"))?;
    let mut buf = Vec::new();
    let rgb = render_rgb24(&window, 800, 480, &mut buf);
    if rgb.len() != 800 * 480 * 3 {
        return Err("unexpected RGB buffer size".into());
    }
    if rgb.iter().all(|&b| b == 0) {
        return Err("rendered blank black frame".into());
    }
    drop(ui);
    Ok(())
}

// Keep Arc imported for future background OBD polling worker integration.
#[allow(dead_code)]
type _SharedReady = Arc<Mutex<()>>;

#[cfg(test)]
mod encoder_tests {
    use super::*;

    #[test]
    fn persistent_encoder_produces_valid_aligned_frames() {
        let ref_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../assets/waiting/attente-800x480.h264");
        if !ref_path.is_file() || Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let mut cache = HashMap::new();
        let mut enc: Option<PersistentH264Encoder> = None;
        let mut rgb = vec![0u8; 800 * 480 * 3];
        for i in 0..5u8 {
            for px in rgb.chunks_exact_mut(3) {
                px[0] = i.wrapping_mul(40);
                px[1] = 24;
                px[2] = 60;
            }
            let h264 = encode_h264_aligned(&rgb, 800, 480, &ref_path, &mut cache, &mut enc)
                .expect("encode aligned frame");
            let idrs = crate::h264_align::iter_nals(&h264)
                .into_iter()
                .filter(|n| !n.is_empty() && (n[0] & 31) == 5)
                .count();
            assert_eq!(idrs, 2, "expected 2 aligned IDRs per frame (idr_pic_id 0 & 1)");
            assert!(enc.is_some(), "persistent encoder should stay alive across frames");
        }
    }
}
