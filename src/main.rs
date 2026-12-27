// window-share: an always-on background agent that shares ONE window of this PC so a
// trusted friend can see and control just that window from a browser. Open source,
// no account, no whole-screen exposure. The friend's window is auto-found by title,
// so it reconnects whenever that app is open — even after a reboot.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod server;
mod tray;
mod win;

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use jpeg_encoder::{ColorType, Encoder};
use server::AppState;
use tokio::sync::watch;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RUN_KEY: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";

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

/// Keep `target` pointing at a live window matching the configured title, so the
/// share survives the app closing and reopening (and waits for it if not yet open).
fn reacquire_loop(target: Arc<AtomicI64>, title: String) {
    loop {
        let h = target.load(Ordering::Relaxed) as isize;
        if !win::is_alive(h) {
            if let Some((nh, _)) = win::find_by_title(&title) {
                target.store(nh as i64, Ordering::Relaxed);
            } else {
                target.store(0, Ordering::Relaxed);
            }
        }
        std::thread::sleep(Duration::from_millis(1000));
    }
}

/// This machine's Tailscale IP (stable across reboots), for the link the friend sends.
fn tailscale_ip() -> Option<String> {
    let candidates = [
        "tailscale",
        r"C:\Program Files\Tailscale\tailscale.exe",
        r"C:\Program Files (x86)\Tailscale\tailscale.exe",
    ];
    for exe in candidates {
        if let Ok(out) = std::process::Command::new(exe).args(["ip", "-4"]).output() {
            if out.status.success() {
                if let Some(line) = String::from_utf8_lossy(&out.stdout).lines().next() {
                    let ip = line.trim().to_string();
                    if !ip.is_empty() {
                        return Some(ip);
                    }
                }
            }
        }
    }
    None
}

fn access_url(port: u16, token: &str) -> String {
    let host = tailscale_ip().unwrap_or_else(|| "YOUR-PC-IP".to_string());
    format!("http://{host}:{port}/?k={token}")
}

fn serve(state: AppState, port: u16) {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    rt.block_on(async move {
        let app = server::router(state);
        match tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
            Ok(listener) => {
                let _ = axum::serve(listener, app).await;
            }
            Err(_) => {} // port busy: another instance is already sharing
        }
    });
}

fn run_agent(cfg: config::Config) {
    win::init_dpi();

    // Resolve a label for the viewer/tray up front (falls back to the configured name).
    let label = win::find_by_title(&cfg.target_title)
        .map(|(_, t)| t)
        .unwrap_or_else(|| cfg.target_title.clone());

    let target = Arc::new(AtomicI64::new(0));
    let viewers = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = watch::channel(Arc::new(Vec::<u8>::new()));

    {
        let (t, v) = (target.clone(), viewers.clone());
        std::thread::spawn(move || capture_loop(t, v, tx));
    }
    {
        let t = target.clone();
        let title = cfg.target_title.clone();
        std::thread::spawn(move || reacquire_loop(t, title));
    }

    let state = AppState {
        token: Arc::new(cfg.token.clone()),
        target,
        frames: rx,
        label: Arc::new(label.clone()),
        viewers,
    };
    let port = cfg.port;
    std::thread::spawn(move || serve(state, port));

    let url = access_url(cfg.port, &cfg.token);
    write_desktop_link(&url); // refresh the "send this to your friend" note each start
    // Tray blocks on the main thread until the user quits.
    tray::run(&label, &url);
}

/// Drop the friend's link on the Desktop so it's easy to copy and send.
fn write_desktop_link(url: &str) {
    if let Ok(up) = std::env::var("USERPROFILE") {
        let p = PathBuf::from(up)
            .join("Desktop")
            .join("Send this link to your friend.txt");
        let body = format!(
            "Send this link to your friend so they can see and control your shared window:\r\n\r\n{url}\r\n\r\n\
             (If the link shows YOUR-PC-IP, finish setting up Tailscale, then restart your PC.)\r\n"
        );
        let _ = std::fs::write(p, body);
    }
}

/// First-run setup when the exe is double-clicked from the friend's bundle (a
/// config.json sits beside it). Copies into place, enables auto-start at logon,
/// starts the agent, and shows the link — all without any script.
fn self_install() {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(_) => return,
    };
    let bundle_cfg = exe
        .parent()
        .map(|d| d.join("config.json"))
        .unwrap_or_default();
    if !bundle_cfg.exists() {
        tray::alert(
            "Window Share",
            "Setup file is missing.\n\nUnzip the WHOLE folder first, then double-click window-share.exe again.",
        );
        return;
    }

    let dest_dir = config::data_dir();
    let _ = std::fs::create_dir_all(&dest_dir);
    let dest_exe = dest_dir.join("window-share.exe");
    if std::fs::copy(&exe, &dest_exe).is_err() {
        tray::alert(
            "Window Share",
            "Couldn't finish setup (copy failed).\n\nTry moving this folder to your Desktop, then double-click window-share.exe again.",
        );
        return;
    }
    let _ = std::fs::copy(&bundle_cfg, dest_dir.join("config.json"));

    // Auto-start at every logon (per-user, no admin needed).
    let run_val = format!("\"{}\" agent", dest_exe.display());
    let _ = Command::new("reg")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "add", RUN_KEY, "/v", "WindowShare", "/t", "REG_SZ", "/d", &run_val, "/f",
        ])
        .status();

    // Start it now, in the background.
    let _ = Command::new(&dest_exe)
        .arg("agent")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();

    let url = config::load()
        .map(|c| access_url(c.port, &c.token))
        .unwrap_or_else(|| "YOUR-PC-IP".to_string());
    write_desktop_link(&url);
    tray::alert(
        "Window Share — all set!",
        &format!(
            "Window Share is running, and it will start automatically every time you turn on your PC.\n\n\
             Send this link to your friend:\n\n{url}\n\n\
             It's also saved on your Desktop as \"Send this link to your friend\".\n\n\
             (If the link shows YOUR-PC-IP, finish Tailscale then restart your PC.)"
        ),
    );
}

fn env_config() -> Option<config::Config> {
    let token = std::env::var("WS_TOKEN").ok().filter(|t| !t.is_empty())?;
    Some(config::Config {
        token,
        target_title: std::env::var("WS_TITLE").unwrap_or_default(),
        port: std::env::var("WS_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(47900),
    })
}

fn bundle_config_beside_exe() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("config.json")))
        .map(|p| p.exists())
        .unwrap_or(false)
}

fn attach_console() {
    #[cfg(not(debug_assertions))]
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn list_mode() {
    attach_console();
    for (i, w) in win::list_windows().iter().enumerate() {
        println!("  [{}] {}", i + 1, w.title);
    }
}

/// Print the link the sharer gives their friend (their Tailscale IP + token).
fn url_mode() {
    attach_console();
    match config::load() {
        Some(cfg) => println!("{}", access_url(cfg.port, &cfg.token)),
        None => println!("(not set up yet — run the installer first)"),
    }
}

fn main() {
    match std::env::args().nth(1).unwrap_or_default().as_str() {
        "list" => {
            list_mode();
            return;
        }
        "url" => {
            url_mode();
            return;
        }
        "agent" => {
            // Launched by auto-start (or explicitly): just run.
            if let Some(cfg) = config::load().or_else(env_config) {
                run_agent(cfg);
            }
            return;
        }
        _ => {}
    }

    // Double-clicked with no arguments.
    if let Some(cfg) = config::load() {
        // Already installed on this PC.
        run_agent(cfg);
    } else if bundle_config_beside_exe() {
        // The friend's bundle: set it up.
        self_install();
    } else if let Some(cfg) = env_config() {
        run_agent(cfg); // local testing
    } else {
        tray::alert(
            "Window Share",
            "This copy isn't set up.\n\nAsk your friend for the Window Share zip, unzip it, and double-click window-share.exe inside it.",
        );
    }
}
