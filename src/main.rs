// Window Share — a real app. Open it, click "Share a window", pick one, and send the
// code it shows. Your friend pastes that code and controls just that window. No account,
// no Tailscale, no config, no scripts. One window only; never your whole screen.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod server;
mod settings;
mod tunnel;
mod ui;
mod win;

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use jpeg_encoder::{ColorType, Encoder};
use settings::Settings;
use tokio::sync::{broadcast, watch};

const PORT: u16 = 47900;

/// Handles the GUI uses to drive the share server in-process.
#[derive(Clone)]
pub struct Shared {
    pub token: Arc<Mutex<String>>,
    pub target: Arc<AtomicI64>,
    pub label: Arc<Mutex<String>>,
    pub kind: Arc<Mutex<String>>,
    pub viewers: Arc<AtomicUsize>,
    pub paused: Arc<AtomicBool>,
    pub recv_count: Arc<AtomicUsize>,
    pub last_recv: Arc<Mutex<String>>,
    pub settings: Arc<Mutex<Settings>>,
    pub port: u16,
}

/// Nearest-neighbour downscale so a 4K window doesn't choke the link.
fn fit(rgb: Vec<u8>, w: u32, h: u32, max_w: u32) -> (Vec<u8>, u32, u32) {
    if w <= max_w {
        return (rgb, w, h);
    }
    let nw = max_w;
    let nh = ((h as u64 * nw as u64) / w as u64).max(1) as u32;
    let mut out = vec![0u8; (nw as usize) * (nh as usize) * 3];
    for y in 0..nh {
        let sy = (y as u64 * h as u64 / nh as u64) as u32;
        for x in 0..nw {
            let sx = (x as u64 * w as u64 / nw as u64) as u32;
            let si = ((sy * w + sx) * 3) as usize;
            let di = ((y * nw + x) * 3) as usize;
            out[di] = rgb[si];
            out[di + 1] = rgb[si + 1];
            out[di + 2] = rgb[si + 2];
        }
    }
    (out, nw, nh)
}

/// Cheap sampled hash of a frame, to skip re-encoding/sending an unchanged picture
/// (big bandwidth + CPU win on anything static — menus, a paused game, reading).
fn digest(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < b.len() {
        h ^= b[i] as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        i += 97;
    }
    h ^ (b.len() as u64)
}

fn capture_loop(
    target: Arc<AtomicI64>,
    viewers: Arc<AtomicUsize>,
    paused: Arc<AtomicBool>,
    dyn_level: Arc<AtomicU32>,
    settings: Arc<Mutex<Settings>>,
    tx: watch::Sender<Arc<Vec<u8>>>,
) {
    let mut sent_blank = false;
    let mut sent_pause = false;
    let mut last_digest = 0u64;
    let mut miss = 0u32;
    loop {
        if tx.is_closed() {
            break;
        }
        if viewers.load(Ordering::Relaxed) == 0 {
            std::thread::sleep(Duration::from_millis(300));
            last_digest = 0;
            continue;
        }
        if paused.load(Ordering::Relaxed) {
            // Freeze the friend's view: send a 1-byte "paused" marker once, keep the link.
            if !sent_pause {
                let _ = tx.send(Arc::new(vec![0u8]));
                sent_pause = true;
                last_digest = 0;
            }
            std::thread::sleep(Duration::from_millis(120));
            continue;
        }
        sent_pause = false;
        let (fps, quality, max_w, auto) = {
            let s = settings.lock().unwrap();
            (
                s.fps_cap.clamp(5, 240),
                s.quality.clamp(10, 95),
                s.max_width.clamp(480, 3840),
                s.auto_quality,
            )
        };
        // Adaptive quality: when the viewer reports it can't keep up (set by the server
        // from the viewer's stat reports), step the width and JPEG quality down, bounded
        // by the user's own settings as the ceiling. Level 0 = full, 3 = thriftiest.
        let level = if auto { dyn_level.load(Ordering::Relaxed).min(3) } else { 0 };
        let (wmul, qsub) = match level {
            0 => (100u32, 0i32),
            1 => (85, 8),
            2 => (70, 16),
            _ => (55, 24),
        };
        let eff_w = ((max_w * wmul / 100).max(480)).min(max_w);
        let eff_q = (quality as i32 - qsub).clamp(20, quality as i32) as u8;
        let frame_period = Duration::from_millis(1000 / fps as u64);
        let started = Instant::now();
        let h = target.load(Ordering::Relaxed) as isize;
        match win::capture(h) {
            Some(f) => {
                miss = 0;
                let (rgb, w, hh) = fit(f.rgb, f.w, f.h, eff_w);
                let d = digest(&rgb);
                if d != last_digest {
                    let mut buf = Vec::new();
                    if Encoder::new(&mut buf, eff_q)
                        .encode(&rgb, w as u16, hh as u16, ColorType::Rgb)
                        .is_ok()
                    {
                        let _ = tx.send(Arc::new(buf));
                        last_digest = d;
                        sent_blank = false;
                    }
                }
            }
            None => {
                // Debounce: a single failed grab during a rapid redraw shouldn't flash the
                // viewer's "not visible" overlay. Only blank after several misses in a row.
                miss += 1;
                if miss >= 8 && !sent_blank {
                    let _ = tx.send(Arc::new(Vec::new()));
                    sent_blank = true;
                    last_digest = 0;
                }
            }
        }
        // Pace to the target rate, counting the time capture + encode already took.
        let elapsed = started.elapsed();
        if elapsed < frame_period {
            std::thread::sleep(frame_period - elapsed);
        }
    }
}

/// Grab a port up front so the tunnel and the server agree on one. Tries the normal port,
/// then a small range if it's taken (another copy already running, etc.), then any free
/// port as a last resort — so the app still works instead of silently failing to bind.
fn bind_port() -> std::net::TcpListener {
    for p in PORT..PORT + 15 {
        if let Ok(l) = std::net::TcpListener::bind(("0.0.0.0", p)) {
            return l;
        }
    }
    std::net::TcpListener::bind(("0.0.0.0", 0)).expect("no free port")
}

fn serve(listener: std::net::TcpListener, state: server::AppState) {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    rt.block_on(async move {
        let _ = listener.set_nonblocking(true);
        let app = server::router(state);
        if let Ok(l) = tokio::net::TcpListener::from_std(listener) {
            let _ = axum::serve(l, app).await;
        }
    });
}

fn main() {
    win::init_dpi();

    let listener = bind_port();
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(PORT);

    let token = Arc::new(Mutex::new(String::new()));
    let target = Arc::new(AtomicI64::new(0));
    let label = Arc::new(Mutex::new(String::new()));
    let kind = Arc::new(Mutex::new(String::new()));
    let viewers = Arc::new(AtomicUsize::new(0));
    let paused = Arc::new(AtomicBool::new(false));
    let recv_count = Arc::new(AtomicUsize::new(0));
    let last_recv = Arc::new(Mutex::new(String::new()));
    let dyn_level = Arc::new(AtomicU32::new(0));
    let settings = Arc::new(Mutex::new(settings::load()));
    let (tx, rx) = watch::channel(Arc::new(Vec::<u8>::new()));
    // Audio (system-sound loopback) rides its own broadcast channel: each viewer subscribes.
    let (audio_tx, _audio_rx0) = broadcast::channel::<Arc<Vec<u8>>>(64);

    {
        let (t, v, p, d, s) =
            (target.clone(), viewers.clone(), paused.clone(), dyn_level.clone(), settings.clone());
        std::thread::spawn(move || capture_loop(t, v, p, d, s, tx));
    }
    {
        let (s, v, t, atx) =
            (settings.clone(), viewers.clone(), target.clone(), audio_tx.clone());
        std::thread::spawn(move || audio::audio_loop(s, v, t, atx));
    }
    let state = server::AppState {
        token: token.clone(),
        target: target.clone(),
        frames: rx,
        audio: audio_tx,
        label: label.clone(),
        kind: kind.clone(),
        viewers: viewers.clone(),
        recv_count: recv_count.clone(),
        last_recv: last_recv.clone(),
        dyn_level: dyn_level.clone(),
        settings: settings.clone(),
    };
    std::thread::spawn(move || serve(listener, state));

    let shared = Shared {
        token,
        target,
        label,
        kind,
        viewers,
        paused,
        recv_count,
        last_recv,
        settings,
        port,
    };

    // Dev/test only: WINDOW_SHARE_TEST=<title substring> auto-shares that window on
    // launch, served on loopback with WINDOW_SHARE_TOKEN (or a fixed key). Normal runs
    // never set this, so it has no effect in the shipped app.
    if let Ok(sub) = std::env::var("WINDOW_SHARE_TEST") {
        match win::list_windows()
            .into_iter()
            .find(|w| w.title.to_lowercase().contains(&sub.to_lowercase()))
        {
            Some(w) => {
                let tok = std::env::var("WINDOW_SHARE_TOKEN").unwrap_or_else(|_| "prooftoken".into());
                *shared.token.lock().unwrap() = tok.clone();
                *shared.label.lock().unwrap() = w.title.clone();
                *shared.kind.lock().unwrap() = w.kind.to_string();
                shared.target.store(w.handle as i64, Ordering::Relaxed);
                println!("[test] sharing \"{}\" at http://localhost:{port}/?k={tok}", w.title);
                if std::env::var("WINDOW_SHARE_TUNNEL").is_ok() {
                    let ts = Arc::new(Mutex::new(tunnel::TunnelState::Starting));
                    if let Some(t) = tunnel::start(port, ts.clone()) {
                        std::mem::forget(t); // keep the tunnel up for the process lifetime
                        let tok2 = tok.clone();
                        std::thread::spawn(move || {
                            for _ in 0..40 {
                                if let tunnel::TunnelState::Ready(u) = &*ts.lock().unwrap() {
                                    let out = std::env::temp_dir().join("window-share-test-code.txt");
                                    let _ = std::fs::write(&out, format!("{u}/?k={tok2}"));
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(500));
                            }
                        });
                    }
                }
            }
            None => println!("[test] no window matching \"{sub}\""),
        }
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([460.0, 600.0])
            .with_min_inner_size([410.0, 540.0])
            .with_icon(ui::app_icon())
            .with_title("Window Share"),
        ..Default::default()
    };
    let _ = eframe::run_native(
        "Window Share",
        options,
        Box::new(move |cc| {
            ui::set_theme(&shared.settings.lock().unwrap().theme.clone());
            ui::style(&cc.egui_ctx);
            Ok(Box::new(ui::App::new(shared)))
        }),
    );
}
