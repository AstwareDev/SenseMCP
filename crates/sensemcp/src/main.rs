use anyhow::Result;
use base64::Engine;
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
};
use sense_core::{
    analysis,
    audio::Audio,
    edit::EditOp,
    render::{self, Canvas},
    session::Store,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};

const INSTRUCTIONS: &str = "SenseMCP lets you see and edit sound. You cannot hear audio, so inspect it with `view` \
(waveform / spectrogram PNGs with a labelled time axis) and `analyze` (loudness, silences, onsets, tempo). \
Typical loop: open -> view + analyze -> edit -> view again to verify -> export. All times are seconds; \
pass `fps` to get video frame numbers alongside times. For motion graphics use `export_data` to write \
per-frame audio-reactive curves (level/low/mid/high, 0..1) and beat/onset markers. \
Edits are non-destructive until `export`; use `history` to undo/redo.";

#[derive(Clone)]
struct Sense {
    store: Arc<Mutex<Store>>,
    tool_router: ToolRouter<Self>,
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn info_json(id: &str, name: &str, a: &Audio) -> Value {
    json!({
        "id": id, "name": name, "duration_s": r3(a.duration()), "sample_rate": a.rate,
        "channels": a.channels(), "frames": a.frames(),
    })
}

fn slice(a: &Audio, s: usize, e: usize) -> Audio {
    Audio { rate: a.rate, ch: a.ch.iter().map(|c| c[s..e].to_vec()).collect() }
}

fn round_floats(v: &mut Value) {
    match v {
        Value::Number(n) if n.is_f64() => {
            if let Some(f) = n.as_f64() {
                *v = json!((f * 1000.0).round() / 1000.0);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(round_floats),
        Value::Object(o) => o.values_mut().for_each(round_floats),
        _ => {}
    }
}

fn text(v: &Value) -> ContentBlock {
    let mut v = v.clone();
    round_floats(&mut v);
    ContentBlock::text(serde_json::to_string(&v).unwrap_or_default())
}

fn frame_of(t: f64, fps: Option<f64>) -> Value {
    fps.map_or(Value::Null, |f| json!((t * f).round() as i64))
}

fn check_range(a: &Audio, start: Option<f64>, end: Option<f64>) -> Result<(f64, f64), String> {
    let s = start.unwrap_or(0.0).max(0.0);
    let e = end.unwrap_or(a.duration()).min(a.duration());
    if e <= s {
        return Err(format!("empty range: start={s}s end={e}s (duration {:.3}s)", a.duration()));
    }
    Ok((s, e))
}

#[derive(Deserialize, schemars::JsonSchema)]
struct OpenArgs {
    /// Absolute path to an audio file (wav, mp3, flac, ogg/vorbis, aac/m4a, ...).
    path: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct NewArgs {
    /// Length in seconds.
    duration: f64,
    sample_rate: Option<u32>,
    channels: Option<usize>,
    name: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct IdArg {
    /// Session id returned by open/new. Omit on `info` to list all open sessions.
    id: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ViewArgs {
    id: String,
    /// "waveform", "spectrogram" or "both" (default "both", stacked on one shared time axis).
    kind: Option<String>,
    /// Start of visible range in seconds (default 0).
    start: Option<f64>,
    /// End of visible range in seconds (default: end of audio). Zoom in on short ranges to inspect transients.
    end: Option<f64>,
    /// Image width in px (300-2000, default 1200).
    width: Option<usize>,
    /// Height in px of each waveform lane / the spectrogram (default 160 / 280).
    height: Option<usize>,
    /// Show only this channel (0-based). Default: all channels in the waveform, mono mix in the spectrogram.
    channel: Option<usize>,
    /// Times (seconds) to draw as numbered magenta marker lines, e.g. detected onsets or planned cuts.
    markers: Option<Vec<f64>>,
    /// Spectrogram lowest frequency in Hz (default 20 log / 0 linear).
    fmin: Option<f64>,
    /// Spectrogram highest frequency in Hz (default 16000, capped at Nyquist).
    fmax: Option<f64>,
    /// Use a linear frequency axis instead of logarithmic.
    linear_freq: Option<bool>,
    /// FFT window size (default 2048). Bigger = finer pitch detail, blurrier timing.
    window: Option<usize>,
    /// Colour dynamic range in dB below the loudest bin (default 80).
    range_db: Option<f32>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct AnalyzeArgs {
    id: String,
    /// Any of: "loudness", "silence", "onsets", "tempo". Default: all.
    include: Option<Vec<String>>,
    start: Option<f64>,
    end: Option<f64>,
    /// Silence threshold in dBFS (default -50).
    silence_threshold_db: Option<f32>,
    /// Minimum silence length in seconds (default 0.25).
    min_silence: Option<f64>,
    /// Onset sensitivity 0..1 (default 0.5); higher finds more.
    sensitivity: Option<f32>,
    /// Minimum seconds between onsets (default 0.05).
    min_onset_gap: Option<f64>,
    /// Video frame rate; if set, results also carry frame numbers.
    fps: Option<f64>,
    /// Which frequencies onsets and tempo listen to: "full" (default), "bass" (30-200 Hz, kicks/808s) or "high" (4 kHz+, hats). Run bass and full separately to get kick and hat tracks.
    band: Option<String>,
    /// Cap list lengths in the output (default 200).
    max_items: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct EditArgs {
    id: String,
    /// Operations applied in order, atomically (if one fails nothing changes).
    ops: Vec<EditOp>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct HistoryArgs {
    id: String,
    /// "list" (default), "undo" or "redo".
    action: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ExportArgs {
    id: String,
    /// Output .wav path.
    path: String,
    /// 16, 24 (PCM) or 32 (float). Default 24.
    bits: Option<u16>,
    /// Allow replacing an existing file (default false).
    overwrite: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ExportDataArgs {
    id: String,
    /// Output path ending in .json or .csv.
    path: String,
    /// Video frame rate to sample at, e.g. 24, 30, 60.
    fps: f64,
    /// Smoothing: fall-off time in ms for the curves (default 80; 0 = raw).
    release_ms: Option<f64>,
    /// JSON only: also include onsets and beat grid markers (default true).
    include_markers: Option<bool>,
    overwrite: Option<bool>,
}

#[tool_router]
impl Sense {
    fn new(store: Arc<Mutex<Store>>) -> Self {
        Self { store, tool_router: Self::tool_router() }
    }

    #[tool(description = "Open an audio file and return a session id plus basic info.")]
    fn open(&self, Parameters(a): Parameters<OpenArgs>) -> Result<CallToolResult, String> {
        let mut st = self.store.lock().unwrap();
        let id = st.open(&a.path).map_err(|e| format!("{e:#}"))?;
        let s = st.get(&id).map_err(|e| e.to_string())?;
        Ok(CallToolResult::success(vec![text(&info_json(&id, &s.name, &s.current()))]))
    }

    #[tool(description = "Create a new silent session (to build sound from tones/mixes, or as an append target).")]
    fn new_sound(&self, Parameters(a): Parameters<NewArgs>) -> Result<CallToolResult, String> {
        if !(a.duration > 0.0 && a.duration <= 3600.0) {
            return Err("duration must be between 0 and 3600 seconds".into());
        }
        let rate = a.sample_rate.unwrap_or(48000);
        let audio = Audio::silence(rate, a.channels.unwrap_or(2), (a.duration * rate as f64) as usize);
        let name = a.name.unwrap_or_else(|| "untitled".into());
        let mut st = self.store.lock().unwrap();
        let id = st.add(audio, name.clone(), None);
        let cur = st.get(&id).map_err(|e| e.to_string())?.current();
        Ok(CallToolResult::success(vec![text(&info_json(&id, &name, &cur))]))
    }

    #[tool(description = "Info for one session, or a list of all open sessions when id is omitted.")]
    fn info(&self, Parameters(a): Parameters<IdArg>) -> Result<CallToolResult, String> {
        let st = self.store.lock().unwrap();
        let v = match a.id {
            Some(id) => {
                let s = st.get(&id).map_err(|e| e.to_string())?;
                info_json(&id, &s.name, &s.current())
            }
            None => Value::Array(st.list().iter().map(|(id, s)| info_json(id, &s.name, &s.current())).collect()),
        };
        Ok(CallToolResult::success(vec![text(&v)]))
    }

    #[tool(
        description = "See the sound: renders a waveform and/or spectrogram PNG with labelled time axis. Zoom with start/end to inspect transients or verify an edit. Clipped peaks show red. Optional markers draw numbered lines at given times."
    )]
    fn view(&self, Parameters(a): Parameters<ViewArgs>) -> Result<CallToolResult, String> {
        let audio = self.store.lock().unwrap().get(&a.id).map_err(|e| e.to_string())?.current();
        let (start, end) = check_range(&audio, a.start, a.end)?;
        let kind = a.kind.as_deref().unwrap_or("both");
        let markers = a.markers.unwrap_or_default();
        let width = a.width.unwrap_or(1200).clamp(300, 2000);
        let mut parts = Vec::new();
        let mut note = String::new();
        if matches!(kind, "waveform" | "both") {
            parts.push(render::waveform(
                &audio,
                &render::WaveOpts {
                    start,
                    end,
                    width,
                    lane_height: a.height.unwrap_or(160),
                    channel: a.channel,
                    markers: &markers,
                },
            ));
        }
        if matches!(kind, "spectrogram" | "both") {
            let linear = a.linear_freq.unwrap_or(false);
            let (c, info) = render::spectrogram(
                &audio,
                &render::SpecOpts {
                    start,
                    end,
                    width,
                    height: a.height.unwrap_or(280),
                    fmin: a.fmin.unwrap_or(if linear { 0.0 } else { 20.0 }),
                    fmax: a.fmax.unwrap_or(16000.0),
                    log: !linear,
                    window: a.window.unwrap_or(2048),
                    range_db: a.range_db.unwrap_or(80.0),
                    channel: a.channel,
                    markers: &markers,
                },
            );
            note = format!(" Spectrogram colour range: loudest bin {:.1} dBFS down to {:.0} dB below it.", info.peak_db, a.range_db.unwrap_or(80.0));
            parts.push(c);
        }
        if parts.is_empty() {
            return Err("kind must be waveform, spectrogram or both".into());
        }
        let img = Canvas::stack(parts);
        let png = img.png().map_err(|e| e.to_string())?;
        let plot_w = img.w - render::LEFT - 8;
        let desc = format!(
            "{}x{} px. Time axis: x={}..{} px maps to {:.3}s..{:.3}s ({:.1} px/s, {:.2} ms/px); time = {:.3} + (x-{})/{} * {:.3}.{note}",
            img.w, img.h, render::LEFT, img.w - 8, start, end,
            plot_w as f64 / (end - start), (end - start) * 1000.0 / plot_w as f64,
            start, render::LEFT, plot_w, end - start,
        );
        Ok(CallToolResult::success(vec![
            ContentBlock::text(desc),
            ContentBlock::image(base64::engine::general_purpose::STANDARD.encode(png), "image/png"),
        ]))
    }

    #[tool(
        description = "Measure the sound: loudness (peak, RMS, LUFS, true peak, clipping, DC), silent regions, onsets (hits/transients) and tempo/beat grid. Give fps to also get video frame numbers."
    )]
    fn analyze(&self, Parameters(a): Parameters<AnalyzeArgs>) -> Result<CallToolResult, String> {
        let full = self.store.lock().unwrap().get(&a.id).map_err(|e| e.to_string())?.current();
        let (start, end) = check_range(&full, a.start, a.end)?;
        let (s, e) = (full.time_to_frame(start), full.time_to_frame(end));
        let audio = slice(&full, s, e);
        let include = a.include.unwrap_or_else(|| ["loudness", "silence", "onsets", "tempo"].map(String::from).to_vec());
        let want = |k: &str| include.iter().any(|i| i == k);
        let (fps, cap) = (a.fps, a.max_items.unwrap_or(200));
        let mut out = json!({ "range": [r3(start), r3(end)] });
        if want("loudness") {
            let l = analysis::loudness(&audio, 0, audio.frames());
            out["loudness"] = serde_json::to_value(&l).unwrap();
        }
        if want("silence") {
            let regs = analysis::silence_regions(&audio, a.silence_threshold_db.unwrap_or(-50.0), a.min_silence.unwrap_or(0.25));
            let list: Vec<Value> = regs
                .iter()
                .take(cap)
                .map(|r| json!({"start": r3(r.start + start), "end": r3(r.end + start), "start_frame": frame_of(r.start + start, fps), "end_frame": frame_of(r.end + start, fps)}))
                .collect();
            out["silence"] = json!({"count": regs.len(), "regions": list});
        }
        if want("onsets") || want("tempo") {
            let band = match a.band.as_deref() {
                None => analysis::Band::Full,
                Some(b) => analysis::Band::parse(b).ok_or("band must be full, bass or high")?,
            };
            let (ons, flux, hop) = analysis::onsets(&audio, band, a.sensitivity.unwrap_or(0.5), a.min_onset_gap.unwrap_or(0.05));
            if want("onsets") {
                let list: Vec<Value> = ons
                    .iter()
                    .take(cap)
                    .map(|o| json!({"time": r3(o.time + start), "frame": frame_of(o.time + start, fps), "strength": (o.strength * 100.0).round() / 100.0}))
                    .collect();
                out["onsets"] = json!({"band": a.band.as_deref().unwrap_or("full"), "count": ons.len(), "list": list, "accuracy": "about +/-10 ms; confirm with view + markers"});
            }
            if want("tempo") {
                out["tempo"] = match analysis::tempo(&flux, hop, audio.rate, audio.duration(), cap) {
                    Some(t) => json!({
                        "bpm": r1(t.bpm), "confidence": (t.confidence * 100.0).round() / 100.0,
                        "first_beat": r3(t.first_beat + start),
                        "beats": t.beats.iter().map(|b| json!({"time": r3(b + start), "frame": frame_of(b + start, fps)})).collect::<Vec<_>>(),
                        "note": "estimate; low confidence means no clear steady pulse",
                    }),
                    None => json!("not enough rhythmic material (need >= ~4 s)"),
                };
            }
        }
        Ok(CallToolResult::success(vec![text(&out)]))
    }

    #[tool(
        description = "Edit the sound with an ordered list of ops (trim, cut, insert_silence, mute, gain, fade_in, fade_out, ramp, normalize_peak, normalize_lufs, reverse, mix, append, tone, to_mono, remove_dc). Non-destructive: undo via `history`. Times outside 0..duration are an error (no silent clamping). Re-run `view` afterwards to verify."
    )]
    fn edit(&self, Parameters(a): Parameters<EditArgs>) -> Result<CallToolResult, String> {
        let mut st = self.store.lock().unwrap();
        let before = st.get(&a.id).map_err(|e| e.to_string())?.current().duration();
        let after = st.edit(&a.id, &a.ops).map_err(|e| format!("{e:#}"))?;
        Ok(CallToolResult::success(vec![text(&json!({
            "applied": a.ops.len(), "duration_before_s": r3(before), "duration_after_s": r3(after.duration()),
        }))]))
    }

    #[tool(description = "List the edit history of a session, or undo/redo one step. History is capped at ~1 GiB of audio (and 64 steps); `evicted_steps` counts oldest steps dropped (step numbers keep counting up), and at least one undo step is always kept.")]
    fn history(&self, Parameters(a): Parameters<HistoryArgs>) -> Result<CallToolResult, String> {
        let mut st = self.store.lock().unwrap();
        match a.action.as_deref().unwrap_or("list") {
            "undo" => drop(st.undo(&a.id).map_err(|e| e.to_string())?),
            "redo" => drop(st.redo(&a.id).map_err(|e| e.to_string())?),
            "list" => {}
            other => return Err(format!("unknown action '{other}'")),
        }
        let s = st.get(&a.id).map_err(|e| e.to_string())?;
        let items: Vec<Value> = s.history().iter().map(|(i, l, cur)| json!({"step": i, "op": l, "current": cur})).collect();
        Ok(CallToolResult::success(vec![text(&json!({
            "duration_s": r3(s.current().duration()),
            "evicted_steps": s.evicted(),
            "history_mb": s.bytes() / (1 << 20),
            "history": items
        }))]))
    }

    #[tool(description = "Write the current state to a .wav file. Refuses to overwrite unless overwrite=true.")]
    fn export(&self, Parameters(a): Parameters<ExportArgs>) -> Result<CallToolResult, String> {
        let p = Path::new(&a.path);
        if !a.path.to_lowercase().ends_with(".wav") {
            return Err("only .wav export is supported right now".into());
        }
        if p.exists() && !a.overwrite.unwrap_or(false) {
            return Err(format!("{} exists; pass overwrite=true to replace it", a.path));
        }
        let audio = self.store.lock().unwrap().get(&a.id).map_err(|e| e.to_string())?.current();
        audio.save_wav(p, a.bits.unwrap_or(24)).map_err(|e| format!("{e:#}"))?;
        Ok(CallToolResult::success(vec![text(&json!({"written": a.path, "duration_s": r3(audio.duration())}))]))
    }

    #[tool(
        description = "Export per-video-frame audio-reactive data for motion graphics: level/low/mid/high curves (0..1) sampled at fps, as CSV or JSON. JSON also carries onset and beat markers with frame numbers."
    )]
    fn export_data(&self, Parameters(a): Parameters<ExportDataArgs>) -> Result<CallToolResult, String> {
        if !(a.fps > 0.0 && a.fps <= 240.0) {
            return Err("fps must be between 0 and 240".into());
        }
        let p = Path::new(&a.path);
        let lower = a.path.to_lowercase();
        if !(lower.ends_with(".json") || lower.ends_with(".csv")) {
            return Err("path must end in .json or .csv".into());
        }
        if p.exists() && !a.overwrite.unwrap_or(false) {
            return Err(format!("{} exists; pass overwrite=true to replace it", a.path));
        }
        let audio = self.store.lock().unwrap().get(&a.id).map_err(|e| e.to_string())?.current();
        let env = analysis::envelope(&audio, a.fps, a.release_ms.unwrap_or(80.0));
        let body = if lower.ends_with(".csv") {
            let mut s = String::from("frame,time,level,low,mid,high\n");
            for f in &env {
                s += &format!("{},{:.4},{:.4},{:.4},{:.4},{:.4}\n", f.frame, f.time, f.level, f.low, f.mid, f.high);
            }
            s
        } else {
            let mut v = json!({
                "fps": a.fps, "sample_rate": audio.rate, "duration": r3(audio.duration()),
                "bands_hz": {"low": [20, 250], "mid": [250, 4000], "high": [4000, audio.rate / 2]},
                "frames": env,
            });
            if a.include_markers.unwrap_or(true) {
                let (ons, flux, hop) = analysis::onsets(&audio, analysis::Band::Full, 0.5, 0.05);
                let (bass, _, _) = analysis::onsets(&audio, analysis::Band::Bass, 0.5, 0.1);
                v["onsets_bass"] = bass.iter().map(|o| json!({"time": r3(o.time), "frame": (o.time * a.fps).round() as i64, "strength": o.strength})).collect();
                v["onsets"] = ons.iter().map(|o| json!({"time": r3(o.time), "frame": (o.time * a.fps).round() as i64, "strength": o.strength})).collect();
                if let Some(t) = analysis::tempo(&flux, hop, audio.rate, audio.duration(), 100_000) {
                    v["tempo"] = json!({"bpm": r1(t.bpm), "confidence": t.confidence, "beats": t.beats.iter().map(|b| json!({"time": r3(*b), "frame": (b * a.fps).round() as i64})).collect::<Vec<_>>()});
                }
            }
            serde_json::to_string(&v).map_err(|e| e.to_string())?
        };
        std::fs::write(p, body).map_err(|e| format!("writing {}: {e}", a.path))?;
        Ok(CallToolResult::success(vec![text(&json!({"written": a.path, "frames": env.len(), "fps": a.fps}))]))
    }

    #[tool(description = "Close a session and free its memory.")]
    fn close(&self, Parameters(a): Parameters<OpenArgsId>) -> Result<CallToolResult, String> {
        self.store.lock().unwrap().close(&a.id).map_err(|e| e.to_string())?;
        Ok(CallToolResult::success(vec![ContentBlock::text("closed")]))
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
struct OpenArgsId {
    id: String,
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Sense {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(INSTRUCTIONS)
    }
}

async fn serve(store: Arc<Mutex<Store>>) -> Result<()> {
    let service = Sense::new(store).serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}

fn main() -> Result<()> {
    let store = Arc::new(Mutex::new(Store::default()));
    #[cfg(windows)]
    {
        tray::run(store)
    }
    #[cfg(not(windows))]
    {
        tokio::runtime::Runtime::new()?.block_on(serve(store))
    }
}

/// System-tray presence: shows that the server is alive, how many sounds are open, and lets you quit it.
/// The MCP server itself runs on a background thread; this thread owns the tray's message loop.
#[cfg(windows)]
mod tray {
    use super::*;
    use tao::event::{Event, StartCause};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIconBuilder};

    /// 32x32 waveform glyph, drawn procedurally so there is no asset to ship.
    fn icon() -> Icon {
        const N: usize = 32;
        let mut px = vec![0u8; N * N * 4];
        let bars = [6usize, 12, 20, 26, 14, 22, 9, 16, 5];
        for y in 0..N {
            for x in 0..N {
                let i = (y * N + x) * 4;
                let (cx, cy) = (x as f32 - 15.5, y as f32 - 15.5);
                if cx * cx + cy * cy > 15.5 * 15.5 {
                    continue; // outside the disc: transparent
                }
                px[i..i + 4].copy_from_slice(&[22, 26, 38, 255]);
                let b = x.wrapping_sub(3) / 3;
                if x >= 3 && (x - 3) % 3 != 2 && b < bars.len() && (y as i32 - 16).unsigned_abs() as usize <= bars[b] / 2 {
                    px[i..i + 4].copy_from_slice(&[90, 170, 255, 255]);
                }
            }
        }
        Icon::from_rgba(px, N as u32, N as u32).expect("valid icon")
    }

    pub fn run(store: Arc<Mutex<Store>>) -> Result<()> {
        // Claude Desktop starts one server process per client (chat, Code, ...). Only the first one
        // gets a tray icon; holding this loopback port is the "I am first" marker and frees itself on exit.
        let Ok(first) = std::net::TcpListener::bind("127.0.0.1:47213") else {
            return tokio::runtime::Runtime::new()?.block_on(serve(store));
        };
        let event_loop = EventLoopBuilder::<()>::with_user_event().build();
        let proxy = event_loop.create_proxy();
        let server_store = store.clone();
        std::thread::spawn(move || {
            let r = tokio::runtime::Runtime::new().map_err(anyhow::Error::from).and_then(|rt| rt.block_on(serve(server_store)));
            if let Err(e) = r {
                eprintln!("sensemcp: {e:#}");
            }
            // client closed the connection (or startup failed): take the tray icon down with us
            let _ = proxy.send_event(());
        });

        let status = MenuItem::new("SenseMCP - running", false, None);
        let sounds = MenuItem::new("Sounds open: 0", false, None);
        let quit = MenuItem::new("Quit SenseMCP", true, None);
        let menu = Menu::new();
        menu.append_items(&[&status, &sounds, &PredefinedMenuItem::separator(), &quit])?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("SenseMCP - audio for Claude")
            .with_icon(icon())
            .build()?;
        let quit_id = quit.id().clone();

        event_loop.run(move |event, _, flow| {
            let _keep_port_open = &first;
            *flow = ControlFlow::WaitUntil(std::time::Instant::now() + std::time::Duration::from_secs(1));
            match event {
                Event::UserEvent(()) => *flow = ControlFlow::Exit,
                Event::NewEvents(StartCause::ResumeTimeReached { .. }) | Event::NewEvents(StartCause::Init) => {
                    let n = store.lock().map(|s| s.list().len()).unwrap_or(0);
                    sounds.set_text(format!("Sounds open: {n}"));
                    let _ = tray.set_tooltip(Some(format!("SenseMCP - {n} sound(s) open")));
                }
                _ => {}
            }
            while let Ok(ev) = MenuEvent::receiver().try_recv() {
                if ev.id == quit_id {
                    std::process::exit(0);
                }
            }
        })
    }
}
