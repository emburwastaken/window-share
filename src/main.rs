// Window Share — a real app. Open it, click "Share a window", pick one, and send the
// code it shows. Your friend pastes that code and controls just that window. No account,
// no Tailscale, no config, no scripts. One window only; never your whole screen.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod server;
mod tunnel;
mod ui;
mod win;

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use jpeg_encoder::{ColorType, Encoder};
use tokio::sync::watch;

const PORT: u16 = 47900;

/// Handles the GUI uses to drive the share server in-process.
#[derive(Clone)]
pub struct Shared {
    pub token: Arc<Mutex<String>>,
    pub target: Arc<AtomicI64>,
    pub label: Arc<Mutex<String>>,
    pub viewers: Arc<AtomicUsize>,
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

fn capture_loop(
    target: Arc<AtomicI64>,
    viewers: Arc<AtomicUsize>,
    tx: watch::Sender<Arc<Vec<u8>>>,
) {
    let mut sent_blank = false;
    loop {
        if tx.is_closed() {
            break;
        }
        if viewers.load(Ordering::Relaxed) == 0 {
            std::thread::sleep(Duration::from_millis(400));
            continue;
        }
        let h = target.load(Ordering::Relaxed) as isize;
        match win::capture(h) {
            Some(f) => {
                let (rgb, w, hh) = fit(f.rgb, f.w, f.h, 1680);
                let mut buf = Vec::new();
                if Encoder::new(&mut buf, 70)
                    .encode(&rgb, w as u16, hh as u16, ColorType::Rgb)
                    .is_ok()
                {
                    let _ = tx.send(Arc::new(buf));
                    sent_blank = false;
                }
            }
            None => {
                if !sent_blank {
                    let _ = tx.send(Arc::new(Vec::new()));
                    sent_blank = true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(66)); // ~15 fps
    }
}

fn serve(state: server::AppState, port: u16) {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    rt.block_on(async move {
        let app = server::router(state);
        if let Ok(listener) = tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
            let _ = axum::serve(listener, app).await;
        }
    });
}

fn main() {
    win::init_dpi();

    let token = Arc::new(Mutex::new(String::new()));
    let target = Arc::new(AtomicI64::new(0));
    let label = Arc::new(Mutex::new(String::new()));
    let viewers = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = watch::channel(Arc::new(Vec::<u8>::new()));

    {
        let (t, v) = (target.clone(), viewers.clone());
        std::thread::spawn(move || capture_loop(t, v, tx));
    }
    let state = server::AppState {
        token: token.clone(),
        target: target.clone(),
        frames: rx,
        label: label.clone(),
        viewers: viewers.clone(),
    };
    std::thread::spawn(move || serve(state, PORT));

    let shared = Shared {
        token,
        target,
        label,
        viewers,
        port: PORT,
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
                shared.target.store(w.handle as i64, Ordering::Relaxed);
                println!("[test] sharing \"{}\" at http://localhost:{PORT}/?k={tok}", w.title);
                if std::env::var("WINDOW_SHARE_TUNNEL").is_ok() {
                    let ts = Arc::new(Mutex::new(tunnel::TunnelState::Starting));
                    if let Some(t) = tunnel::start(PORT, ts.clone()) {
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
            ui::style(&cc.egui_ctx);
            Ok(Box::new(ui::App::new(shared)))
        }),
    );
}
