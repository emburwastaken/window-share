// The app window. Two things a person can do: share one of their windows, or connect
// to a window a friend is sharing. Everything here runs in-process — none of these
// controls are ever on the network, only the view + input the share server exposes.
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Color32, RichText, Vec2};

use crate::tunnel::{self, Tunnel, TunnelState};
use crate::{settings, win, Shared};

// Live palette (packed 0xRRGGBB), swapped at runtime by the theme picker.
// Order: bg, ink, muted, accent, good, bad, surface.
static PAL: [AtomicU32; 7] = [
    AtomicU32::new(0x11_14_1b),
    AtomicU32::new(0xe9_ec_f2),
    AtomicU32::new(0x8b_93_a6),
    AtomicU32::new(0x56_9c_ff),
    AtomicU32::new(0x44_d2_8f),
    AtomicU32::new(0xff_7a_7a),
    AtomicU32::new(0x1b_20_2b),
];
fn pc(i: usize) -> Color32 {
    let v = PAL[i].load(Ordering::Relaxed);
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}
fn bg() -> Color32 { pc(0) }
fn ink() -> Color32 { pc(1) }
fn muted() -> Color32 { pc(2) }
fn accent() -> Color32 { pc(3) }
fn good() -> Color32 { pc(4) }
fn bad() -> Color32 { pc(5) }
fn surface() -> Color32 { pc(6) }

pub const THEMES: &[&str] = &[
    "Midnight", "Slate", "Graphite", "Violet", "Emerald", "Rose", "Ember", "Daylight",
];

fn theme_palette(name: &str) -> [u32; 7] {
    match name {
        "Slate" => [0x14181f, 0xe7ebf2, 0x8a93a3, 0x6ea0ff, 0x4cd090, 0xff7a7a, 0x1d232e],
        "Graphite" => [0x121212, 0xededed, 0x8e8e8e, 0x9aa0a6, 0x56c98a, 0xff7a7a, 0x1c1c1c],
        "Violet" => [0x14121d, 0xece9f5, 0x948da8, 0x9b7bff, 0x4cd090, 0xff7a9a, 0x1f1b2b],
        "Emerald" => [0x0f1714, 0xe7f2ec, 0x86a398, 0x2fbf82, 0x5ad0a0, 0xff7a7a, 0x16211c],
        "Rose" => [0x1a1216, 0xf5e9ef, 0xa88d98, 0xff6b9d, 0x4cd090, 0xff8a8a, 0x251a20],
        "Ember" => [0x17120e, 0xf3ece4, 0xa89584, 0xf2a33c, 0x4cd090, 0xff7a7a, 0x231b14],
        "Daylight" => [0xf4f6fa, 0x1a1f29, 0x5a6475, 0x2f6fe0, 0x1f9d63, 0xd23b3b, 0xffffff],
        _ => [0x11141b, 0xe9ecf2, 0x8b93a6, 0x569cff, 0x44d28f, 0xff7a7a, 0x1b202b],
    }
}

pub fn set_theme(name: &str) {
    let p = theme_palette(name);
    for (i, v) in p.iter().enumerate() {
        PAL[i].store(*v, Ordering::Relaxed);
    }
}

// --- window/taskbar icon, drawn in code: two overlapping rounded squares (a window
// being shared onto another screen) ---
pub fn app_icon() -> egui::IconData {
    let s = 256usize;
    let mut rgba = vec![0u8; s * s * 4];
    round_rect(&mut rgba, s, 24, 24, 232, 232, 50, [0x3b, 0x7b, 0xff, 0xff]); // blue tile
    round_rect(&mut rgba, s, 24, 24, 232, 122, 50, [0x5a, 0x92, 0xff, 0x55]); // top sheen
    round_rect(&mut rgba, s, 72, 82, 184, 174, 16, [0xff, 0xff, 0xff, 0xff]); // window
    fill_rect(&mut rgba, s, 72, 82, 184, 104, [0xd4, 0xe3, 0xff, 0xff]); // title bar
    round_rect(&mut rgba, s, 82, 88, 94, 100, 6, [0x3b, 0x7b, 0xff, 0xff]); // control dot
    round_rect(&mut rgba, s, 90, 120, 168, 128, 4, [0xcb, 0xd4, 0xe0, 0xff]); // content line
    round_rect(&mut rgba, s, 90, 138, 150, 146, 4, [0xcb, 0xd4, 0xe0, 0xff]); // content line
    egui::IconData {
        rgba,
        width: s as u32,
        height: s as u32,
    }
}

fn blend(buf: &mut [u8], s: usize, x: usize, y: usize, c: [u8; 4]) {
    if x >= s || y >= s {
        return;
    }
    let i = (y * s + x) * 4;
    let a = c[3] as f32 / 255.0;
    for k in 0..3 {
        buf[i + k] = (c[k] as f32 * a + buf[i + k] as f32 * (1.0 - a)) as u8;
    }
    buf[i + 3] = (c[3] as f32 + buf[i + 3] as f32 * (1.0 - a)).min(255.0) as u8;
}

fn fill_rect(buf: &mut [u8], s: usize, x0: usize, y0: usize, x1: usize, y1: usize, c: [u8; 4]) {
    for y in y0..y1 {
        for x in x0..x1 {
            blend(buf, s, x, y, c);
        }
    }
}

fn round_rect(buf: &mut [u8], s: usize, x0: usize, y0: usize, x1: usize, y1: usize, r: i32, c: [u8; 4]) {
    // Clamp the corner radius so it can never exceed half the box, which would make the
    // clamp ranges below invalid (min > max) and panic.
    let r = r
        .min((x1 as i32 - x0 as i32) / 2)
        .min((y1 as i32 - y0 as i32) / 2)
        .max(0);
    let left = x0 as i32 + r;
    let right = (x1 as i32 - 1 - r).max(left);
    let top = y0 as i32 + r;
    let bot = (y1 as i32 - 1 - r).max(top);
    for y in y0..y1 {
        for x in x0..x1 {
            let (fx, fy) = (x as i32, y as i32);
            let cx = fx.clamp(left, right);
            let cy = fy.clamp(top, bot);
            let (dx, dy) = (fx - cx, fy - cy);
            if dx * dx + dy * dy <= r * r {
                blend(buf, s, x, y, c);
            }
        }
    }
}

pub fn style(ctx: &egui::Context) {
    use egui::{FontFamily, FontId, TextStyle};
    let mut v = egui::Visuals::dark();
    v.panel_fill = bg();
    v.window_fill = bg();
    v.extreme_bg_color = surface();
    v.override_text_color = Some(ink());
    v.widgets.inactive.rounding = 10.0.into();
    v.widgets.hovered.rounding = 10.0.into();
    v.widgets.active.rounding = 10.0.into();
    v.widgets.inactive.weak_bg_fill = surface();
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x25, 0x2c, 0x3a);
    ctx.set_visuals(v);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(10.0, 10.0);
    style.spacing.button_padding = Vec2::new(14.0, 10.0);
    style.text_styles = [
        (TextStyle::Heading, FontId::new(24.0, FontFamily::Proportional)),
        (TextStyle::Body, FontId::new(15.0, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(16.0, FontFamily::Proportional)),
        (
            TextStyle::Monospace,
            FontId::new(13.0, FontFamily::Monospace),
        ),
        (TextStyle::Small, FontId::new(12.5, FontFamily::Proportional)),
    ]
    .into();
    ctx.set_style(style);
}

enum Screen {
    Onboarding,
    Home,
    Pick,
    Share,
    Connect,
    Options,
}

pub struct App {
    shared: Shared,
    screen: Screen,
    windows: Vec<win::WinInfo>,
    tunnel: Option<Tunnel>,
    tstate: Arc<Mutex<TunnelState>>,
    active_token: String,
    active_label: String,
    connect_code: String,
    connect_msg: Option<(String, bool)>, // (text, is_error)
    copied: bool,
    confirm_close: bool,
    allow_close: bool,
}

impl App {
    pub fn new(shared: Shared) -> Self {
        let first_run = !shared.settings.lock().unwrap().seen_onboarding;
        Self {
            shared,
            screen: if first_run { Screen::Onboarding } else { Screen::Home },
            windows: Vec::new(),
            tunnel: None,
            tstate: Arc::new(Mutex::new(TunnelState::Starting)),
            active_token: String::new(),
            active_label: String::new(),
            connect_code: String::new(),
            connect_msg: None,
            copied: false,
            confirm_close: false,
            allow_close: false,
        }
    }

    fn save_settings(&self) {
        settings::save(&self.shared.settings.lock().unwrap());
    }

    fn is_sharing(&self) -> bool {
        self.shared.target.load(Ordering::Relaxed) != 0
    }

    fn start_share(&mut self, idx: usize) {
        let w = self.windows[idx].clone();
        let token = gen_token();
        *self.shared.token.lock().unwrap() = token.clone();
        *self.shared.label.lock().unwrap() = w.title.clone();
        *self.shared.kind.lock().unwrap() = w.kind.to_string();
        self.shared.target.store(w.handle as i64, Ordering::Relaxed);
        self.shared.paused.store(false, Ordering::Relaxed);
        self.shared.recv_count.store(0, Ordering::Relaxed);
        *self.shared.last_recv.lock().unwrap() = String::new();
        self.active_token = token;
        self.active_label = w.title.clone();
        self.copied = false;
        self.tstate = Arc::new(Mutex::new(TunnelState::Starting));
        self.tunnel = tunnel::start(self.shared.port, self.tstate.clone());
        if self.tunnel.is_none() {
            *self.tstate.lock().unwrap() =
                TunnelState::Failed("Couldn't start the private connection.".into());
        }
        self.screen = Screen::Share;
    }

    fn stop_share(&mut self) {
        self.tunnel = None; // dropping kills cloudflared → the public link dies
        self.shared.paused.store(false, Ordering::Relaxed);
        self.shared.target.store(0, Ordering::Relaxed);
        *self.shared.token.lock().unwrap() = String::new();
        self.screen = Screen::Home;
    }

    fn code(&self) -> Option<String> {
        match &*self.tstate.lock().unwrap() {
            TunnelState::Ready(url) => Some(format!("{url}/?k={}", self.active_token)),
            _ => None,
        }
    }

    fn fail_msg(&self) -> Option<String> {
        match &*self.tstate.lock().unwrap() {
            TunnelState::Failed(m) => Some(m.clone()),
            _ => None,
        }
    }

    /// Fallback link for a friend on the same network, used when the public tunnel
    /// can't start. No tunnel needed — it reaches this PC directly over the LAN.
    fn lan_code(&self) -> Option<String> {
        lan_ip().map(|ip| format!("http://{ip}:{}/?k={}", self.shared.port, self.active_token))
    }
}

/// This machine's address on the local network. Opens a UDP socket toward a public
/// address to learn which interface would be used; no packets are actually sent.
fn lan_ip() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?;
    s.local_addr().ok().map(|a| a.ip().to_string())
}

fn gen_token() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let t: String = s.chars().take(n).collect();
        format!("{t}…")
    }
}

fn normalize_code(raw: &str) -> String {
    let t = raw.trim();
    if t.starts_with("http://") || t.starts_with("https://") {
        t.to_string()
    } else {
        format!("https://{t}")
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(500)); // keep status live

        // Don't let a live share be closed by accident: confirm first.
        if ctx.input(|i| i.viewport().close_requested()) && self.is_sharing() && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_close = true;
        }
        if self.confirm_close {
            egui::Window::new("Still sharing")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("You're sharing a window right now.")
                            .size(15.0)
                            .strong(),
                    );
                    ui.label(
                        RichText::new("Quitting ends the connection and your friend loses control.")
                            .color(muted()),
                    );
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::Button::new(RichText::new("Keep sharing").color(Color32::WHITE)).fill(accent()))
                            .clicked()
                        {
                            self.confirm_close = false;
                        }
                        if ui.button("Stop & quit").clicked() {
                            self.allow_close = true;
                            self.confirm_close = false;
                            self.stop_share();
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                });
        }

        egui::TopBottomPanel::bottom("footer")
            .frame(
                egui::Frame::none()
                    .fill(bg())
                    .inner_margin(egui::Margin {
                        left: 22.0,
                        right: 22.0,
                        top: 8.0,
                        bottom: 12.0,
                    }),
            )
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("One window only — the rest of your screen stays hidden.")
                            .small()
                            .color(muted()),
                    );
                });
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(bg()).inner_margin(22.0))
            .show(ctx, |ui| match self.screen {
                Screen::Onboarding => self.onboarding(ui),
                Screen::Home => self.home(ui),
                Screen::Pick => self.pick(ui),
                Screen::Share => self.share(ui),
                Screen::Connect => self.connect(ui),
                Screen::Options => self.options(ui, ctx),
            });
    }
}

impl App {
    fn brand(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(26.0, 24.0), egui::Sense::hover());
            let p = ui.painter();
            let back = egui::Rect::from_min_size(rect.min + Vec2::new(0.0, 6.0), Vec2::splat(16.0));
            let front = egui::Rect::from_min_size(rect.min + Vec2::new(8.0, 0.0), Vec2::splat(16.0));
            p.rect_filled(back, 4.0, Color32::from_rgb(0x34, 0x3e, 0x53));
            p.rect_filled(front, 4.0, accent());
            ui.add_space(8.0);
            ui.label(RichText::new("Window Share").size(16.0).strong());
        });
    }

    fn home(&mut self, ui: &mut egui::Ui) {
        self.brand(ui);
        ui.add_space(26.0);
        ui.label(RichText::new("What do you want to do?").size(20.0).strong());
        ui.label(
            RichText::new("Just one window gets shared — never your whole screen.")
                .color(muted()),
        );
        ui.add_space(22.0);

        let w = ui.available_width();
        let share = ui.add_sized(
            [w, 58.0],
            egui::Button::new(RichText::new("Share a window").size(18.0).strong().color(Color32::WHITE))
                .fill(accent()),
        );
        ui.add_space(3.0);
        ui.label(RichText::new("Let a friend see and control one of your windows.").small().color(muted()));
        if share.clicked() {
            self.windows = win::list_windows();
            self.screen = Screen::Pick;
        }

        ui.add_space(18.0);
        let conn = ui.add_sized([w, 58.0], egui::Button::new(RichText::new("Connect to a friend").size(18.0)));
        ui.add_space(3.0);
        ui.label(RichText::new("Open a window a friend is sharing with you.").small().color(muted()));
        if conn.clicked() {
            self.connect_msg = None;
            self.screen = Screen::Connect;
        }

        ui.add_space(20.0);
        if ui.add_sized([w, 40.0], egui::Button::new("⚙  Settings")).clicked() {
            self.screen = Screen::Options;
        }
        ui.add_space(14.0);
        ui.label(RichText::new("No account, no setup — the connection is made for you.").small().color(muted()));
        ui.add_space(2.0);
        ui.label(RichText::new("Open source · nothing is installed · nothing runs in the background.").small().color(muted()));
    }

    fn onboarding(&mut self, ui: &mut egui::Ui) {
        ui.add_space(18.0);
        self.brand(ui);
        ui.add_space(24.0);
        ui.label(RichText::new("Share one window.\nLet a friend take over.").size(26.0).strong());
        ui.add_space(6.0);
        ui.label(
            RichText::new("Window Share streams just one window of your PC to a friend over a private link — and lets them click and type in it, like they're sitting at your desk. The rest of your screen stays yours.")
                .size(15.0)
                .color(muted()),
        );
        ui.add_space(20.0);
        for (title, body) in [
            ("One window only", "You pick exactly what they see. Never your whole screen."),
            ("Great for games", "60 fps, mouse-look and real key-holds — play together, or hand over the controls."),
            ("Send files & text", "Drop a file onto their view and it lands on your PC, ready to paste in."),
            ("Nothing installed", "No account, no setup, nothing left running. Close it and it's gone."),
        ] {
            egui::Frame::none()
                .fill(surface())
                .rounding(10.0)
                .inner_margin(12.0)
                .show(ui, |ui| {
                    ui.label(RichText::new(title).strong().color(ink()));
                    ui.label(RichText::new(body).small().color(muted()));
                });
            ui.add_space(8.0);
        }
        ui.add_space(8.0);
        let w = ui.available_width();
        if ui
            .add_sized(
                [w, 52.0],
                egui::Button::new(RichText::new("Get started").size(18.0).strong().color(Color32::WHITE)).fill(accent()),
            )
            .clicked()
        {
            self.shared.settings.lock().unwrap().seen_onboarding = true;
            self.save_settings();
            self.screen = Screen::Home;
        }
    }

    fn options(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if ui.button("←  Back").clicked() {
            self.screen = if self.is_sharing() { Screen::Share } else { Screen::Home };
        }
        ui.add_space(8.0);
        ui.label(RichText::new("Settings").size(20.0).strong());
        ui.add_space(14.0);

        let mut changed = false;
        let mut theme_change: Option<String> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let mut s = self.shared.settings.lock().unwrap();

            ui.label(RichText::new("Theme").strong());
            ui.horizontal_wrapped(|ui| {
                for t in THEMES {
                    let selected = s.theme == *t;
                    if ui.selectable_label(selected, *t).clicked() && !selected {
                        s.theme = t.to_string();
                        theme_change = Some(t.to_string());
                        changed = true;
                    }
                }
            });
            ui.add_space(16.0);

            ui.label(RichText::new("What your friend can do").strong());
            changed |= ui
                .checkbox(&mut s.allow_control, "Click and type (turn off for view-only)")
                .changed();
            changed |= ui
                .checkbox(&mut s.allow_files, "Send files and text to this PC")
                .changed();
            changed |= ui
                .checkbox(&mut s.paste_into_window, "Paste what they send into the window automatically")
                .changed();
            ui.add_space(16.0);

            ui.label(RichText::new("Video").strong());
            changed |= ui.add(egui::Slider::new(&mut s.fps_cap, 15..=120).text("max fps")).changed();
            changed |= ui.add(egui::Slider::new(&mut s.quality, 25..=90).text("quality")).changed();
            changed |= ui.add(egui::Slider::new(&mut s.max_width, 720..=2560).text("max width")).changed();
            changed |= ui
                .checkbox(&mut s.auto_quality, "Auto-adjust quality to the connection speed")
                .changed();
            ui.label(
                RichText::new("Lower these if the link is slow; raise them on a fast or same-network connection.")
                    .small()
                    .color(muted()),
            );
            ui.add_space(16.0);

            ui.label(RichText::new("Sound").strong());
            changed |= ui
                .checkbox(&mut s.share_audio, "Send this PC's sound to your friend")
                .changed();
            ui.label(
                RichText::new("Your friend turns sound on from their side. It's this PC's whole audio.")
                    .small()
                    .color(muted()),
            );
            ui.add_space(16.0);

            ui.label(RichText::new("Received files go to").strong());
            ui.label(RichText::new(s.recv_dir.display().to_string()).small().color(muted()));
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Open folder").clicked() {
                let dir = self.shared.settings.lock().unwrap().recv_dir.clone();
                let _ = std::fs::create_dir_all(&dir);
                let _ = open::that(dir);
            }
            if ui.button("Reset to Desktop").clicked() {
                self.shared.settings.lock().unwrap().recv_dir = settings::default_recv_dir();
                changed = true;
            }
        });

        if let Some(t) = theme_change {
            set_theme(&t);
            style(ctx);
        }
        if changed {
            self.save_settings();
        }
    }

    fn pick(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("←  Back").clicked() {
                self.screen = Screen::Home;
            }
            if ui.button("↻  Refresh").clicked() {
                self.windows = win::list_windows();
            }
        });
        ui.add_space(8.0);
        ui.label(RichText::new("Pick a window to share").size(20.0).strong());
        ui.label(RichText::new("Open the program first if you don't see it, then Refresh.").small().color(muted()));
        ui.add_space(12.0);

        let items: Vec<(String, bool)> = self
            .windows
            .iter()
            .map(|w| (w.title.clone(), w.kind == "game"))
            .collect();
        let mut chosen = None;
        let w = ui.available_width();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if items.is_empty() {
                    ui.add_space(20.0);
                    ui.label(RichText::new("No open windows found. Open a program and press Refresh.").color(muted()));
                }
                for (i, (t, is_game)) in items.iter().enumerate() {
                    let tag = if *is_game { "GAME" } else { "APP" };
                    let tag_color = if *is_game { accent() } else { muted() };
                    let resp = ui.add_sized([w, 44.0], egui::Button::new(""));
                    let r = resp.rect;
                    ui.painter().text(
                        egui::pos2(r.left() + 12.0, r.center().y),
                        egui::Align2::LEFT_CENTER,
                        tag,
                        egui::FontId::proportional(11.0),
                        tag_color,
                    );
                    ui.painter().text(
                        egui::pos2(r.left() + 58.0, r.center().y),
                        egui::Align2::LEFT_CENTER,
                        truncate(t, 46),
                        egui::FontId::proportional(14.0),
                        ink(),
                    );
                    if resp.clicked() {
                        chosen = Some(i);
                    }
                    ui.add_space(3.0);
                }
            });
        if let Some(i) = chosen {
            self.start_share(i);
        }
    }

    fn share(&mut self, ui: &mut egui::Ui) {
        let mut go_options = false;
        ui.horizontal(|ui| {
            if ui.button("←  Back").clicked() {
                self.stop_share();
                return;
            }
            if ui.button("⚙  Settings").clicked() {
                go_options = true;
            }
        });
        if go_options {
            self.screen = Screen::Options;
            return;
        }
        ui.add_space(6.0);
        ui.label(RichText::new("Sharing").size(14.0).color(muted()));
        ui.label(RichText::new(truncate(&self.active_label, 46)).size(20.0).strong());
        ui.add_space(16.0);

        match self.code() {
            Some(code) => {
                ui.label(RichText::new("Send this code to your friend:").strong());
                ui.add_space(6.0);
                egui::Frame::none()
                    .fill(surface())
                    .rounding(10.0)
                    .inner_margin(12.0)
                    .show(ui, |ui| {
                        let mut shown = code.clone();
                        ui.add(
                            egui::TextEdit::multiline(&mut shown)
                                .desired_rows(2)
                                .desired_width(f32::INFINITY)
                                .font(egui::TextStyle::Monospace)
                                .interactive(false),
                        );
                    });
                ui.add_space(8.0);
                let w = ui.available_width();
                if ui
                    .add_sized([w, 44.0], egui::Button::new(RichText::new("Copy code").size(16.0).color(Color32::WHITE)).fill(accent()))
                    .clicked()
                {
                    ui.ctx().copy_text(code.clone());
                    self.copied = true;
                }
                if self.copied {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Copied — paste it to your friend.").small().color(good()));
                }
            }
            None => {
                if let Some(m) = self.fail_msg() {
                    ui.colored_label(bad(), m);
                    ui.add_space(4.0);
                    ui.label(RichText::new("Unzip the whole folder and keep both files together (window-share.exe and cloudflared.exe), then open it again.").small().color(muted()));
                    if let Some(lan) = self.lan_code() {
                        ui.add_space(14.0);
                        ui.separator();
                        ui.add_space(8.0);
                        ui.label(RichText::new("On the same Wi‑Fi as your friend?").strong());
                        ui.label(RichText::new("Send them this link instead — it connects straight to this PC.").small().color(muted()));
                        ui.add_space(6.0);
                        egui::Frame::none()
                            .fill(surface())
                            .rounding(10.0)
                            .inner_margin(12.0)
                            .show(ui, |ui| {
                                let mut shown = lan.clone();
                                ui.add(
                                    egui::TextEdit::singleline(&mut shown)
                                        .desired_width(f32::INFINITY)
                                        .font(egui::TextStyle::Monospace)
                                        .interactive(false),
                                );
                            });
                        ui.add_space(6.0);
                        let w = ui.available_width();
                        if ui
                            .add_sized([w, 40.0], egui::Button::new("Copy same‑network link"))
                            .clicked()
                        {
                            ui.ctx().copy_text(lan);
                            self.copied = true;
                        }
                        if self.copied {
                            ui.add_space(4.0);
                            ui.label(RichText::new("Copied.").small().color(good()));
                        }
                    }
                } else {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().color(accent()));
                        ui.label("Setting up a secure link…");
                    });
                    ui.label(RichText::new("This takes a few seconds.").small().color(muted()));
                }
            }
        }

        ui.add_space(22.0);
        let viewing = self.shared.viewers.load(Ordering::Relaxed) > 0;
        let paused = self.shared.paused.load(Ordering::Relaxed);
        if paused {
            ui.colored_label(accent(), RichText::new("⏸ Paused — your friend's view is frozen").strong());
        } else if viewing {
            ui.colored_label(good(), RichText::new("● Connected — your friend is viewing").strong());
        } else {
            ui.label(RichText::new("○ Waiting for your friend to connect…").color(muted()));
        }

        // Notify when the friend has sent files/text.
        let recv = self.shared.recv_count.load(Ordering::Relaxed);
        if recv > 0 {
            let last = self.shared.last_recv.lock().unwrap().clone();
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("↓ Received {recv} from your friend — last: {}", truncate(&last, 32)))
                    .small()
                    .color(good()),
            );
            ui.label(RichText::new("Saved to your Window Share folder (Settings → Open folder).").small().color(muted()));
        }

        ui.add_space(18.0);
        let w = ui.available_width();
        let pause_label = if paused { "▶  Resume sharing" } else { "⏸  Pause (freeze their view)" };
        if ui.add_sized([w, 42.0], egui::Button::new(pause_label)).clicked() {
            self.shared.paused.store(!paused, Ordering::Relaxed);
        }

        ui.add_space(10.0);
        if ui.add_sized([w, 42.0], egui::Button::new("Stop sharing")).clicked() {
            self.stop_share();
        }
    }

    fn connect(&mut self, ui: &mut egui::Ui) {
        if ui.button("←  Back").clicked() {
            self.screen = Screen::Home;
        }
        ui.add_space(8.0);
        ui.label(RichText::new("Connect to a friend").size(20.0).strong());
        ui.label(RichText::new("Paste the code they sent you.").color(muted()));
        ui.add_space(14.0);

        ui.add(
            egui::TextEdit::singleline(&mut self.connect_code)
                .hint_text("https://….trycloudflare.com/?k=…")
                .desired_width(f32::INFINITY)
                .font(egui::TextStyle::Monospace),
        );
        ui.add_space(10.0);

        let w = ui.available_width();
        let go = ui.add_sized(
            [w, 46.0],
            egui::Button::new(RichText::new("Connect").size(16.0).color(Color32::WHITE)).fill(accent()),
        );
        if go.clicked() {
            let code = self.connect_code.trim();
            if code.is_empty() {
                self.connect_msg = Some(("Paste the code first.".into(), true));
            } else {
                let url = normalize_code(code);
                match open::that(&url) {
                    Ok(_) => self.connect_msg = Some(("Opening in your browser…".into(), false)),
                    Err(_) => {
                        // Fallback: couldn't launch a browser — hand them the link to paste.
                        ui.ctx().copy_text(url.clone());
                        self.connect_msg = Some((
                            "Couldn't open your browser automatically. The link is copied — paste it into any browser.".into(),
                            true,
                        ));
                    }
                }
            }
        }
        if let Some((m, err)) = &self.connect_msg {
            ui.add_space(8.0);
            ui.colored_label(if *err { bad() } else { good() }, m);
        }
        ui.add_space(20.0);
        ui.label(RichText::new("It opens in your normal browser, where you can click and type into their window.").small().color(muted()));
    }
}
