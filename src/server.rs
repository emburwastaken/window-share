// The "share" server: serves the live view of the shared window and injects the
// viewer's clicks/keystrokes into it. It only ever exposes the view + input over a
// random key, so it's safe to put behind a public tunnel. The app's own controls are
// NOT here — they live in-process in the GUI, never on the network.
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use std::path::{Path, PathBuf};

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc, watch};

use crate::settings::Settings;
use crate::win;

#[derive(Clone)]
pub struct AppState {
    pub token: Arc<Mutex<String>>,
    pub target: Arc<AtomicI64>,
    pub frames: watch::Receiver<Arc<Vec<u8>>>,
    pub audio: broadcast::Sender<Arc<Vec<u8>>>,
    pub label: Arc<Mutex<String>>,
    pub kind: Arc<Mutex<String>>,
    pub viewers: Arc<AtomicUsize>,
    pub recv_count: Arc<AtomicUsize>,
    pub last_recv: Arc<Mutex<String>>,
    pub dyn_level: Arc<AtomicU32>,
    pub settings: Arc<Mutex<Settings>>,
}

#[derive(Deserialize)]
pub struct Key {
    k: Option<String>,
}

fn ok_key(state: &AppState, k: &Option<String>) -> bool {
    let want = state.token.lock().unwrap();
    match k {
        Some(v) => !want.is_empty() && v.as_bytes() == want.as_bytes(),
        None => false,
    }
}

const VIEWER: &str = include_str!("viewer.html");

async fn index(State(state): State<AppState>, Query(q): Query<Key>) -> Response {
    if !ok_key(&state, &q.k) {
        return (StatusCode::FORBIDDEN, "This link needs its access code.").into_response();
    }
    let label = state.label.lock().unwrap().clone();
    let kind = state.kind.lock().unwrap().clone();
    let (ctrl, files, audio) = {
        let s = state.settings.lock().unwrap();
        (
            if s.allow_control { "1" } else { "0" },
            if s.allow_files { "1" } else { "0" },
            if s.share_audio { "1" } else { "0" },
        )
    };
    let page = VIEWER
        .replace("__LABEL__", &label)
        .replace("__KIND__", &kind)
        .replace("__CTRL__", ctrl)
        .replace("__FILES__", files)
        .replace("__AUDIO__", audio);
    ([(header::CACHE_CONTROL, "no-store")], Html(page)).into_response()
}

async fn ws_upgrade(
    State(state): State<AppState>,
    Query(q): Query<Key>,
    ws: WebSocketUpgrade,
) -> Response {
    if !ok_key(&state, &q.k) {
        return (StatusCode::FORBIDDEN, "nope").into_response();
    }
    ws.on_upgrade(move |socket| handle_ws(socket, state))
}

#[derive(Deserialize)]
struct InputMsg {
    t: String,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default)]
    b: u8,
    #[serde(default)]
    d: i32,
    #[serde(default)]
    vk: u16,
    #[serde(default)]
    u: u16,
    #[serde(default)]
    down: bool,
    #[serde(default)]
    dx: i32,
    #[serde(default)]
    dy: i32,
    #[serde(default)]
    id: u32,
    #[serde(default)]
    fps: u32,
}

fn apply_input(target: isize, m: &InputMsg) {
    if target == 0 {
        return;
    }
    match m.t.as_str() {
        "m" => {
            if let Some((x, y, w, h)) = win::target_rect(target) {
                let nx = m.x.clamp(0.0, 1.0);
                let ny = m.y.clamp(0.0, 1.0);
                let sx = x + (nx * (w as f64 - 1.0)).round() as i32;
                let sy = y + (ny * (h as f64 - 1.0)).round() as i32;
                win::mouse_move(sx, sy);
            }
        }
        "rm" => win::mouse_move_rel(m.dx, m.dy),
        "d" => win::mouse_button(m.b, true),
        "u" => win::mouse_button(m.b, false),
        "w" => win::mouse_wheel(m.d),
        "k" => win::key_vk(m.vk, m.down),
        "c" => win::key_unicode(m.u, m.down),
        "f" => win::focus(target),
        _ => {}
    }
}

struct ViewerGuard(Arc<AtomicUsize>);
impl Drop for ViewerGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn handle_ws(socket: WebSocket, state: AppState) {
    let (mut sender, mut receiver) = socket.split();
    let mut frames = state.frames.clone();
    let target = state.target.clone();
    state.viewers.fetch_add(1, Ordering::Relaxed);
    let _guard = ViewerGuard(state.viewers.clone());

    // Control channel so pong replies (latency pings) interleave with video frames.
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Message>(16);

    let send_task = tokio::spawn(async move {
        // Push the current frame immediately so a joining viewer isn't blank.
        {
            let cur = frames.borrow().clone();
            if !cur.is_empty() {
                let _ = sender
                    .send(Message::Binary(Bytes::from((*cur).clone())))
                    .await;
            }
        }
        loop {
            tokio::select! {
                biased;
                m = ctrl_rx.recv() => match m {
                    Some(msg) => {
                        if sender.send(msg).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                },
                changed = frames.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let cur = frames.borrow().clone();
                    if cur.is_empty() {
                        continue;
                    }
                    if sender
                        .send(Message::Binary(Bytes::from((*cur).clone())))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    });

    // Adaptive-quality bookkeeping: count how many stat reports in a row say the viewer
    // is struggling (slow) or has headroom (good), with hysteresis so it doesn't flap.
    let mut slow = 0u32;
    let mut good = 0u32;
    while let Some(Ok(msg)) = receiver.next().await {
        if let Message::Text(t) = msg {
            if let Ok(parsed) = serde_json::from_str::<InputMsg>(&t) {
                match parsed.t.as_str() {
                    "ping" => {
                        let _ = ctrl_tx
                            .send(Message::Text(format!("{{\"pong\":{}}}", parsed.id).into()))
                            .await;
                    }
                    "stat" => {
                        // The viewer only sends these while frames are actually flowing, so a
                        // low number means a congested link, not just a still screen.
                        let (auto, cap) = {
                            let s = state.settings.lock().unwrap();
                            (s.auto_quality, s.fps_cap.clamp(5, 240) as u32)
                        };
                        if !auto {
                            state.dyn_level.store(0, Ordering::Relaxed);
                        } else {
                            let rep = parsed.fps;
                            if rep * 100 < cap * 60 {
                                slow += 1;
                                good = 0;
                            } else if rep * 100 >= cap * 85 {
                                good += 1;
                                slow = 0;
                            } else {
                                slow = 0;
                                good = 0;
                            }
                            let lvl = state.dyn_level.load(Ordering::Relaxed);
                            if slow >= 3 && lvl < 3 {
                                state.dyn_level.store(lvl + 1, Ordering::Relaxed);
                                slow = 0;
                            } else if good >= 4 && lvl > 0 {
                                state.dyn_level.store(lvl - 1, Ordering::Relaxed);
                                good = 0;
                            }
                        }
                    }
                    _ => {
                        if state.settings.lock().unwrap().allow_control {
                            apply_input(target.load(Ordering::Relaxed) as isize, &parsed);
                        }
                    }
                }
            }
        }
    }
    send_task.abort();
}

// ---- audio: system sound (WASAPI loopback) streamed to the viewer as 16-bit PCM ----

async fn audio_ws(
    State(state): State<AppState>,
    Query(q): Query<Key>,
    ws: WebSocketUpgrade,
) -> Response {
    if !ok_key(&state, &q.k) {
        return (StatusCode::FORBIDDEN, "nope").into_response();
    }
    ws.on_upgrade(move |socket| handle_audio(socket, state))
}

async fn handle_audio(socket: WebSocket, state: AppState) {
    let (mut sender, mut receiver) = socket.split();
    // Tell the viewer the PCM format up front (and again on every reconnect).
    let hello = format!("{{\"rate\":{},\"ch\":{}}}", crate::audio::AUDIO_RATE, crate::audio::AUDIO_CH);
    if sender.send(Message::Text(hello.into())).await.is_err() {
        return;
    }
    let mut rx = state.audio.subscribe();
    let send_task = tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(chunk) => {
                    if sender
                        .send(Message::Binary(Bytes::from((*chunk).clone())))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                // Lagged (viewer fell behind): skip ahead rather than die.
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    // Drain anything the viewer sends (it shouldn't send much) until it closes.
    while let Some(Ok(_)) = receiver.next().await {}
    send_task.abort();
}

// ---- file / text transfer: friend → this PC (saved to a folder, optionally pasted in) ----

#[derive(Deserialize)]
struct UploadQ {
    k: Option<String>,
    name: Option<String>,
    paste: Option<u8>,
}

/// Keep only a safe file name — no path, no illegal characters.
fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("file");
    let cleaned: String = base
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\0'))
        .collect();
    let t = cleaned.trim();
    if t.is_empty() {
        "file".into()
    } else {
        t.chars().take(150).collect()
    }
}

/// A path in `dir` that doesn't overwrite an existing file (adds " (1)", " (2)", …).
fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() {
        return p;
    }
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = Path::new(name).extension().and_then(|s| s.to_str());
    for i in 1..10_000 {
        let fname = match ext {
            Some(e) => format!("{stem} ({i}).{e}"),
            None => format!("{stem} ({i})"),
        };
        let cand = dir.join(fname);
        if !cand.exists() {
            return cand;
        }
    }
    p
}

async fn upload(State(state): State<AppState>, Query(q): Query<UploadQ>, body: Bytes) -> Response {
    if !ok_key(&state, &q.k) {
        return (StatusCode::FORBIDDEN, "nope").into_response();
    }
    let (recv_dir, default_paste, allow_files) = {
        let s = state.settings.lock().unwrap();
        (s.recv_dir.clone(), s.paste_into_window, s.allow_files)
    };
    if !allow_files {
        return (StatusCode::FORBIDDEN, "File sending is turned off.").into_response();
    }
    let name = safe_name(&q.name.unwrap_or_else(|| "file".into()));
    let _ = std::fs::create_dir_all(&recv_dir);
    let path = unique_path(&recv_dir, &name);
    if std::fs::write(&path, &body).is_err() {
        return (StatusCode::INTERNAL_SERVER_ERROR, "Couldn't save the file.").into_response();
    }
    state.recv_count.fetch_add(1, Ordering::Relaxed);
    *state.last_recv.lock().unwrap() = name.clone();
    let paste = q.paste.map(|v| v != 0).unwrap_or(default_paste);
    if paste {
        win::clipboard_files(&[path.clone()]);
        win::paste(state.target.load(Ordering::Relaxed) as isize);
    }
    (StatusCode::OK, "ok").into_response()
}

async fn text(State(state): State<AppState>, Query(q): Query<UploadQ>, body: String) -> Response {
    if !ok_key(&state, &q.k) {
        return (StatusCode::FORBIDDEN, "nope").into_response();
    }
    let (default_paste, allow_files) = {
        let s = state.settings.lock().unwrap();
        (s.paste_into_window, s.allow_files)
    };
    if !allow_files {
        return (StatusCode::FORBIDDEN, "Sending is turned off.").into_response();
    }
    win::clipboard_text(&body);
    state.recv_count.fetch_add(1, Ordering::Relaxed);
    *state.last_recv.lock().unwrap() = format!("text ({} chars)", body.chars().count());
    let paste = q.paste.map(|v| v != 0).unwrap_or(default_paste);
    if paste {
        win::paste(state.target.load(Ordering::Relaxed) as isize);
    }
    (StatusCode::OK, "ok").into_response()
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/ws", get(ws_upgrade))
        .route("/audio", get(audio_ws))
        .route("/upload", post(upload))
        .route("/text", post(text))
        .route("/health", get(|| async { "ok" }))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024)) // allow up to 64 MB uploads
        .with_state(state)
}
