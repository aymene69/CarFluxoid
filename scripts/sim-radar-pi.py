#!/usr/bin/env python3
"""Live Fake GPS & MultiJet Alert Simulator for CarFluxoid 7" Pi Preview (`dashboard-ui --preview`).
Drives a virtual Fiat Tipo along REAL radars taken directly from `assets/radars/speedcam.txt`,
writing `video.sock.gps.json` and `obd.json` at 5 Hz so you can test the real 800x480 Pi screen
and offline French voice engine live on macOS without needing the physical Raspberry Pi.

Usage:
  Terminal 1: cargo run --manifest-path dashboard-ui/Cargo.toml --features preview -- --preview
  Terminal 2: python3 scripts/sim-radar-pi.py [--overspeed] [--redlight] [--troncon]
"""
import argparse
import json
import math
import os
import tempfile
import time
from pathlib import Path

BRIDGE_DIR = Path(tempfile.gettempdir()) / "carfluxoid-preview-settings"
SPEEDCAM_PATH = Path(__file__).resolve().parent.parent / "assets" / "radars" / "speedcam.txt"


def haversine_m(lat1: float, lon1: float, lat2: float, lon2: float) -> float:
    r = 6_371_000.0
    p1, p2 = math.radians(lat1), math.radians(lat2)
    dp = math.radians(lat2 - lat1)
    dl = math.radians(lon2 - lon1)
    a = math.sin(dp / 2) ** 2 + math.cos(p1) * math.cos(p2) * math.sin(dl / 2) ** 2
    return 2 * r * math.asin(min(1.0, math.sqrt(a)))


def bearing_deg(lat1: float, lon1: float, lat2: float, lon2: float) -> float:
    p1, p2 = math.radians(lat1), math.radians(lat2)
    dl = math.radians(lon2 - lon1)
    y = math.sin(dl) * math.cos(p2)
    x = math.cos(p1) * math.sin(p2) - math.sin(p1) * math.cos(p2) * math.cos(dl)
    return (math.degrees(math.atan2(y, x)) + 360.0) % 360.0


def angle_delta(a: float, b: float) -> float:
    d = (b - a + 540.0) % 360.0 - 180.0
    return d + 360.0 if d < -180.0 else d


def load_speedcams() -> list[dict]:
    cams = []
    for line in SPEEDCAM_PATH.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith(("X", "x", "#")):
            continue
        parts = [p.strip() for p in line.split(",")]
        if len(parts) < 6:
            continue
        cams.append(
            {
                "lon": float(parts[0]),
                "lat": float(parts[1]),
                "type": int(parts[2]),
                "speed": int(parts[3]),
                "dirtype": int(parts[4]),
                "dir": int(parts[5]),
            }
        )
    return cams


def pick_real_radar(kind: str) -> dict:
    """Picks a real French radar from assets/radars/speedcam.txt with a clear direction."""
    for c in load_speedcams():
        if not (43.0 <= c["lat"] <= 49.5 and -1.0 <= c["lon"] <= 6.5):
            continue
        if kind == "redlight" and c["type"] == 69 and c["dirtype"] in (1, 2):
            return {**c, "speed": 50}
        if kind == "fixe" and c["type"] == 1 and c["speed"] == 90 and c["dirtype"] in (1, 2):
            return c
    return {"lon": 4.8920, "lat": 45.7640, "type": 1, "speed": 90, "dirtype": 2, "dir": 0}


def pick_real_section_pair() -> tuple[dict, dict, float, float]:
    """Picks a real paired TYPE 4 entry -> exit section radar (500 m..1600 m) from speedcam.txt."""
    sections = [
        c
        for c in load_speedcams()
        if c["type"] == 4 and 43.0 <= c["lat"] <= 49.5 and -1.0 <= c["lon"] <= 6.5
    ]
    best = None
    for a in sections:
        for b in sections:
            if a is b:
                continue
            d = haversine_m(a["lat"], a["lon"], b["lat"], b["lon"])
            if not (650.0 <= d <= 1500.0):
                continue
            brg = bearing_deg(a["lat"], a["lon"], b["lat"], b["lon"])
            if a["dirtype"] == 1 and abs(angle_delta(brg, a["dir"])) > 35.0:
                continue
            if a["dirtype"] == 2:
                diff = abs(angle_delta(brg, a["dir"]))
                if min(diff, abs(180.0 - diff)) > 35.0:
                    continue
            if best is None or abs(d - 950.0) < abs(best[2] - 950.0):
                best = (a, b, d, brg)
    if best:
        return best
    a = {"lon": 4.8920, "lat": 45.7640, "type": 4, "speed": 0, "dirtype": 1, "dir": 0}
    lat_b, lon_b = offset_coord(a["lat"], a["lon"], 950.0, 0.0)
    b = {"lon": lon_b, "lat": lat_b, "type": 4, "speed": 0, "dirtype": 1, "dir": 0}
    return a, b, 950.0, 0.0


def offset_coord(lat: float, lon: float, dist_m: float, brg: float) -> tuple[float, float]:
    r = 6_371_000.0
    dr = dist_m / r
    br = math.radians(brg)
    p1 = math.radians(lat)
    l1 = math.radians(lon)
    p2 = math.asin(math.sin(p1) * math.cos(dr) + math.cos(p1) * math.sin(dr) * math.cos(br))
    l2 = l1 + math.atan2(math.sin(br) * math.sin(dr) * math.cos(p1), math.cos(dr) - math.sin(p1) * math.sin(p2))
    return math.degrees(p2), math.degrees(l2)


def write_atomic(path: Path, payload: dict) -> None:
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(payload), encoding="utf-8")
    os.replace(tmp, path)


def write_obd(speed_kmh: float, ambient_c: float = 14.0, dpf_regen: bool = False) -> None:
    write_atomic(
        BRIDGE_DIR / "obd.json",
        {
            "connected": True,
            "rpm": 1950.0 if speed_kmh >= 90 else (1750.0 if speed_kmh >= 70 else 1550.0),
            "speed_kmh": speed_kmh,
            "coolant_c": 88.0,
            "ambient_c": ambient_c,
            "dpf_regen_active": dpf_regen,
            "dpf_temp_c": 628.0 if dpf_regen else 310.0,
            "boost_bar": 0.58 if speed_kmh >= 95 else 0.42,
            "fuel_l_per_100km": 5.1 if speed_kmh >= 100 else 4.5,
            "fuel_level_pct": 72.0,
            "battery_v": 14.2,
            "gear": "6" if speed_kmh >= 85 else "4",
            "updated_at": int(time.time()),
        },
    )


def run_troncon_sim() -> None:
    entry, exit_cam, seg_m, brg = pick_real_section_pair()
    start_m = 600.0
    start_lat, start_lon = offset_coord(entry["lat"], entry["lon"], start_m, (brg + 180.0) % 360.0)
    print(
        f"Real TYPE 4 section pair from speedcam.txt: {seg_m:.0f} m @ cap {brg:.0f}° "
        f"({entry['lat']:.5f},{entry['lon']:.5f} -> {exit_cam['lat']:.5f},{exit_cam['lon']:.5f})"
    )
    print("Phase 1: Approche portique entrée à 104 km/h (limite auto 110 km/h) -> bandeau VERT")
    print("Phase 2: Accélération à 126 km/h mi-tronçon -> bandeau ROUGE + alerte vocale")
    print("Phase 3: Passage portique sortie -> fin de radar tronçon + carillon")

    traveled = 0.0
    total = start_m + seg_m + 80.0
    dt = 0.2
    while traveled <= total:
        in_section_m = traveled - start_m
        speed_kmh = 126.0 if in_section_m > seg_m * 0.35 else 104.0
        cur_lat, cur_lon = offset_coord(start_lat, start_lon, traveled, brg)
        write_obd(speed_kmh)
        write_atomic(
            BRIDGE_DIR / "video.sock.gps.json",
            {"lat": cur_lat, "lon": cur_lon, "speed_kmh": speed_kmh, "bearing": brg},
        )
        if in_section_m < 0:
            label = f"{-in_section_m:5.0f} m avant entrée"
        elif in_section_m <= seg_m:
            label = f"TRONÇON ({seg_m - in_section_m:5.0f} m avant sortie)"
        else:
            label = f"+{in_section_m - seg_m:4.0f} m après sortie"
        print(f"\r  Fake GPS: {label:32s} | {speed_kmh:.0f} km/h | cap {brg:.0f}°  ", end="", flush=True)
        traveled += (speed_kmh / 3.6) * dt
        time.sleep(dt)
    print("\nSimulation Radar Tronçon terminée !")


def main() -> None:
    parser = argparse.ArgumentParser(description='CarFluxoid Pi 7" Live Fake GPS Radar Simulator')
    parser.add_argument("--overspeed", action="store_true", help="Simulate +14 km/h overspeed (triggers red RALENTIR HUD + voice)")
    parser.add_argument("--redlight", action="store_true", help="Simulate approaching a real TYPE 69 Red Light camera")
    parser.add_argument("--troncon", action="store_true", help="Drive a full real TYPE 4 paired section radar (entry -> overspeed -> exit)")
    args = parser.parse_args()

    BRIDGE_DIR.mkdir(parents=True, exist_ok=True)
    if args.troncon:
        run_troncon_sim()
        return

    kind = "redlight" if args.redlight else "fixe"
    cam = pick_real_radar(kind)
    brg = float(cam["dir"])
    lim = cam["speed"]
    speed_kmh = float(lim + 14 if args.overspeed else max(46, lim - 3))
    start_m = 650.0 if args.redlight else 850.0
    start_lat, start_lon = offset_coord(cam["lat"], cam["lon"], start_m, (brg + 180.0) % 360.0)

    print(
        f"Real radar from speedcam.txt: lat={cam['lat']:.5f} lon={cam['lon']:.5f} "
        f"TYPE={cam['type']} LIM={lim} km/h DIR={brg:.0f}°"
    )
    print(f"Driving virtual Fiat Tipo at {speed_kmh:.0f} km/h from {start_m:.0f} m upstream -> +200 m past…")

    traveled = 0.0
    total = start_m + 200.0
    dt = 0.2
    while traveled <= total:
        cur_lat, cur_lon = offset_coord(start_lat, start_lon, traveled, brg)
        rem = start_m - traveled
        write_obd(speed_kmh)
        write_atomic(
            BRIDGE_DIR / "video.sock.gps.json",
            {"lat": cur_lat, "lon": cur_lon, "speed_kmh": speed_kmh, "bearing": brg},
        )
        state = f"{rem:6.0f} m avant radar" if rem >= 0 else f"+{-rem:5.0f} m (dépassé)"
        print(f"\r  Fake GPS: {state}  |  {speed_kmh:.0f} km/h  |  cap {brg:.0f}°   ", end="", flush=True)
        traveled += (speed_kmh / 3.6) * dt
        time.sleep(dt)
    print("\nSimulation terminée — l'écran 7\" revient automatiquement sur CarPlay/Accueil.")


if __name__ == "__main__":
    main()
