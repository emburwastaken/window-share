// The "share" server: serves the live view of the shared window and injects the
// viewer's clicks/keystrokes into it. It only ever exposes the view + input over a
// random key, so it's safe to put behind a public tunnel. The app's own controls are
// NOT here — they live in-process in the GUI, never on the network.
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::watch;

use crate::win;

#[derive(Clone)]
pub struct AppState {
    pub token: Arc<Mutex<String>>,
    pub target: Arc<AtomicI64>,
    pub frames: watch::Receiver<Arc<Vec<u8>>>,
    pub label: Arc<Mutex<String>>,
    pub viewers: Arc<AtomicUsize>,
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
    let page = VIEWER.replace("__LABEL__", &label);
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

    let send_task = tokio::spawn(async move {
        {
            let cur = frames.borrow().clone();
            if !cur.is_empty() {
                let _ = sender
                    .send(Message::Binary(Bytes::from((*cur).clone())))
                    .await;
            }
        }
        while frames.changed().await.is_ok() {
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
    });

    while let Some(Ok(msg)) = receiver.next().await {
        if let Message::Text(t) = msg {
            if let Ok(parsed) = serde_json::from_str::<InputMsg>(&t) {
                apply_input(target.load(Ordering::Relaxed) as isize, &parsed);
            }
        }
    }
    send_task.abort();
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/ws", get(ws_upgrade))
        .route("/health", get(|| async { "ok" }))
        .with_state(state)
}
