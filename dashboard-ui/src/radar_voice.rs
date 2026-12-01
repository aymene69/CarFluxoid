//! Offline French voice synthesizer for CarFluxoid Pi radar alerts.
//! Embeds 15 tiny 16 kHz G.711 µ-law voice clips (~320 KB raw, ~175 KB gzipped)
//! and streams decoded PCM16 smoothly to Android Auto's dedicated Guidance channel
//! (`video.sock.guidance`, ch=5, automatic audio ducking over Spotify/Waze)
//! or plays via `afplay` during macOS desktop `--preview` simulation.

use std::{
    fs,
    os::unix::net::UnixDatagram,
    path::PathBuf,
    sync::{
        OnceLock,
        mpsc::{self, SyncSender},
    },
    thread,
    time::Duration,
};

const CLIP_RADAR_FIXE: &[u8] = include_bytes!("../../assets/radars/voice/radar_fixe.ulaw");
const CLIP_RADAR_TRONCON: &[u8] = include_bytes!("../../assets/radars/voice/radar_troncon.ulaw");
const CLIP_RADAR_FEU: &[u8] = include_bytes!("../../assets/radars/voice/radar_feu.ulaw");
const CLIP_LIM_30: &[u8] = include_bytes!("../../assets/radars/voice/lim_30.ulaw");
const CLIP_LIM_50: &[u8] = include_bytes!("../../assets/radars/voice/lim_50.ulaw");
const CLIP_LIM_60: &[u8] = include_bytes!("../../assets/radars/voice/lim_60.ulaw");
const CLIP_LIM_70: &[u8] = include_bytes!("../../assets/radars/voice/lim_70.ulaw");
const CLIP_LIM_80: &[u8] = include_bytes!("../../assets/radars/voice/lim_80.ulaw");
const CLIP_LIM_90: &[u8] = include_bytes!("../../assets/radars/voice/lim_90.ulaw");
const CLIP_LIM_100: &[u8] = include_bytes!("../../assets/radars/voice/lim_100.ulaw");
const CLIP_LIM_110: &[u8] = include_bytes!("../../assets/radars/voice/lim_110.ulaw");
const CLIP_LIM_120: &[u8] = include_bytes!("../../assets/radars/voice/lim_120.ulaw");
const CLIP_LIM_130: &[u8] = include_bytes!("../../assets/radars/voice/lim_130.ulaw");
const CLIP_EXCES: &[u8] = include_bytes!("../../assets/radars/voice/exces.ulaw");
const CLIP_TRONCON_FIN: &[u8] = include_bytes!("../../assets/radars/voice/troncon_fin.ulaw");

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoicePrompt {
    RadarEntry {
        kind_code: &'static str, // "fixe" | "section" | "redlight"
        max_speed: Option<i32>,
        overspeed: bool,
    },
    OverspeedOnly,
    SectionEnd,
}

struct VoiceJob {
    bridge_dir: PathBuf,
    prompt: VoicePrompt,
    delay_ms: u64,
}

static VOICE_TX: OnceLock<SyncSender<VoiceJob>> = OnceLock::new();

fn worker_tx() -> &'static SyncSender<VoiceJob> {
    VOICE_TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<VoiceJob>(4);
        let _ = thread::Builder::new()
            .name("radar-voice".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    if job.delay_ms > 0 {
                        thread::sleep(Duration::from_millis(job.delay_ms));
                    }
                    let pcm = build_prompt_pcm16(&job.prompt);
                    if pcm.is_empty() {
                        continue;
                    }
                    play_pcm16(&job.bridge_dir, &pcm);
                }
            });
        tx
    })
}

/// Non-blocking enqueue of a French radar voice announcement.
/// Skips silently during unit tests or if the voice queue is already busy.
pub fn speak_async(bridge_dir: PathBuf, prompt: VoicePrompt, delay_ms: u64) {
    if cfg!(test) {
        return;
    }
    let _ = worker_tx().try_send(VoiceJob {
        bridge_dir,
        prompt,
        delay_ms,
    });
}

/// Standard ITU-T G.711 µ-law byte -> signed 16-bit PCM sample.
#[inline]
pub fn ulaw_to_i16(u: u8) -> i16 {
    let inv = !u;
    let sign = inv & 0x80;
    let exponent = ((inv >> 4) & 0x07) as u32;
    let mantissa = i32::from(inv & 0x0F);
    let sample = ((mantissa << 3) + 0x84) << exponent;
    let linear = sample - 0x84;
    if sign != 0 {
        (-linear) as i16
    } else {
        linear as i16
    }
}

fn limit_clip(speed: i32) -> Option<&'static [u8]> {
    match speed {
        25..=35 => Some(CLIP_LIM_30),
        45..=55 => Some(CLIP_LIM_50),
        56..=65 => Some(CLIP_LIM_60),
        66..=75 => Some(CLIP_LIM_70),
        76..=85 => Some(CLIP_LIM_80),
        86..=95 => Some(CLIP_LIM_90),
        96..=105 => Some(CLIP_LIM_100),
        106..=115 => Some(CLIP_LIM_110),
        116..=125 => Some(CLIP_LIM_120),
        126..=140 => Some(CLIP_LIM_130),
        _ => None,
    }
}

pub fn build_prompt_pcm16(prompt: &VoicePrompt) -> Vec<i16> {
    let mut clips: Vec<&'static [u8]> = Vec::with_capacity(3);
    match *prompt {
        VoicePrompt::RadarEntry {
            kind_code,
            max_speed,
            overspeed,
        } => {
            let head = match kind_code {
                "section" => CLIP_RADAR_TRONCON,
                "redlight" => CLIP_RADAR_FEU,
                _ => CLIP_RADAR_FIXE,
            };
            clips.push(head);
            if let Some(spd) = max_speed {
                if let Some(lc) = limit_clip(spd) {
                    clips.push(lc);
                }
            }
            if overspeed {
                clips.push(CLIP_EXCES);
            }
        }
        VoicePrompt::OverspeedOnly => {
            clips.push(CLIP_EXCES);
        }
        VoicePrompt::SectionEnd => {
            clips.push(CLIP_TRONCON_FIN);
        }
    }

    let gap_samples = 1_600usize; // 100 ms natural pause at 16 kHz
    let total_samples: usize = clips.iter().map(|c| c.len()).sum::<usize>()
        + clips.len().saturating_sub(1) * gap_samples;
    let mut out = Vec::with_capacity(total_samples);
    for (idx, clip) in clips.iter().enumerate() {
        if idx > 0 {
            out.resize(out.len() + gap_samples, 0);
        }
        for &b in *clip {
            out.push(ulaw_to_i16(b));
        }
    }
    out
}

fn play_pcm16(bridge_dir: &PathBuf, pcm_16k_mono: &[i16]) {
    let guidance_sock = bridge_dir.join("video.sock.guidance");
    if guidance_sock.exists() {
        stream_to_guidance_socket(bridge_dir, &guidance_sock, pcm_16k_mono);
        return;
    }
    // Desktop `--preview` fallback on macOS/Linux (plays the exact same French voice on Mac speakers)
    #[cfg(feature = "preview")]
    play_desktop_wav(pcm_16k_mono);
}

fn stream_to_guidance_socket(bridge_dir: &PathBuf, sock_path: &PathBuf, pcm_16k_mono: &[i16]) {
    let Ok(sock) = UnixDatagram::unbound() else {
        return;
    };
    let (target_rate, target_ch) = fs::read_to_string(bridge_dir.join("video.sock.guidance.fmt"))
        .ok()
        .and_then(|s| {
            let mut it = s.split_whitespace();
            let r: u32 = it.next()?.parse().ok()?;
            let c: u32 = it.next()?.parse().ok()?;
            Some((r, c))
        })
        .unwrap_or((16_000, 1));

    // Convert 16 kHz mono -> negotiated AA guidance format (Uconnect VP2 uses 16000/1 directly!)
    let mut bytes = Vec::with_capacity(pcm_16k_mono.len() * 2 * (target_rate / 16_000).max(1) as usize * target_ch.max(1) as usize);
    let ratio = (target_rate / 16_000).max(1) as usize;
    for (i, &s0) in pcm_16k_mono.iter().enumerate() {
        let s1 = pcm_16k_mono.get(i + 1).copied().unwrap_or(s0);
        for step in 0..ratio {
            let interp = if ratio == 1 {
                s0
            } else {
                (i32::from(s0) * (ratio - step) as i32 + i32::from(s1) * step as i32) as i16 / ratio as i16
            };
            let le = interp.to_le_bytes();
            for _ in 0..target_ch.max(1) {
                bytes.extend_from_slice(&le);
            }
        }
    }

    // Stream in 40 ms datagrams (~1280 bytes @ 16k mono) paced slightly faster than real time
    let bytes_per_40ms = ((target_rate as usize * target_ch.max(1) as usize * 2) * 40 / 1000).clamp(640, 4096);
    for chunk in bytes.chunks(bytes_per_40ms) {
        if sock.send_to(chunk, sock_path).is_err() {
            break;
        }
        thread::sleep(Duration::from_millis(38));
    }
}

#[cfg(feature = "preview")]
fn play_desktop_wav(pcm_16k_mono: &[i16]) {
    let data_len = (pcm_16k_mono.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(&32_000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for &s in pcm_16k_mono {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    let path = std::env::temp_dir().join("cfx-radar-voice.wav");
    if fs::write(&path, wav).is_ok() {
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("afplay").arg(&path).status();
        #[cfg(target_os = "linux")]
        let _ = std::process::Command::new("aplay").arg("-q").arg(&path).status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_french_voice_prompts_for_all_radar_types_and_limits() {
        let p_fixe = build_prompt_pcm16(&VoicePrompt::RadarEntry {
            kind_code: "fixe",
            max_speed: Some(90),
            overspeed: false,
        });
        let p_over = build_prompt_pcm16(&VoicePrompt::RadarEntry {
            kind_code: "section",
            max_speed: Some(110),
            overspeed: true,
        });
        let p_feu = build_prompt_pcm16(&VoicePrompt::RadarEntry {
            kind_code: "redlight",
            max_speed: None,
            overspeed: false,
        });
        assert!(p_fixe.len() > 40_000, "expected ~3s audio for fixe+90");
        assert!(p_over.len() > p_fixe.len() + 20_000, "overspeed should append exces clip");
        assert!(p_feu.len() > 20_000, "expected ~1.7s audio for feu rouge");
        assert!(p_fixe.iter().any(|&s| s.abs() > 2000), "decoded PCM must be non-silent");

        let p_end = build_prompt_pcm16(&VoicePrompt::SectionEnd);
        assert!(p_end.len() > 16_000, "SectionEnd voice clip should be > 1s");
        assert!(p_end.iter().any(|&s| s.abs() > 2000), "SectionEnd must be non-silent");
    }
}
