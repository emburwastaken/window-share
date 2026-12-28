// The app window. Two things a person can do: share one of their windows, or connect
// to a window a friend is sharing. Everything here runs in-process — none of these
// controls are ever on the network, only the view + input the share server exposes.
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Color32, RichText, Vec2};

use crate::tunnel::{self, Tunnel, TunnelState};
use crate::{win, Shared};

const BG: Color32 = Color32::from_rgb(0x11, 0x14, 0x1b);
const INK: Color32 = Color32::from_rgb(0xe9, 0xec, 0xf2);
const MUTED: Color32 = Color32::from_rgb(0x8b, 0x93, 0xa6);
const ACCENT: Color32 = Color32::from_rgb(0x56, 0x9c, 0xff);
const GOOD: Color32 = Color32::from_rgb(0x44, 0xd2, 0x8f);
const BAD: Color32 = Color32::from_rgb(0xff, 0x7a, 0x7a);
const SURFACE: Color32 = Color32::from_rgb(0x1b, 0x20, 0x2b);

// --- window/taskbar icon, drawn in code: two overlapping rounded squares (a window
// being shared onto another screen) ---
pub fn app_icon() -> egui::IconData {
    let s = 256usize;
    let mut rgba = vec![0u8; s * s * 4];
    round_rect(&mut rgba, s, 40, 52, 196, 208, 34, [0x30, 0x39, 0x4d, 0xff]); // back "screen"
    round_rect(&mut rgba, s, 66, 48, 222, 204, 34, [0x56, 0x9c, 0xff, 0xff]); // front "window"
    round_rect(&mut rgba, s, 92, 86, 196, 176, 12, [0xff, 0xff, 0xff, 0xff]); // inner pane
    fill_rect(&mut rgba, s, 92, 86, 196, 104, [0xcf, 0xdf, 0xff, 0xff]); // title strip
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
    let (left, right) = (x0 as i32 + r, x1 as i32 - 1 - r);
    let (top, bot) = (y0 as i32 + r, y1 as i32 - 1 - r);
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
    v.panel_fill = BG;
    v.window_fill = BG;
    v.extreme_bg_color = SURFACE;
    v.override_text_color = Some(INK);
    v.widgets.inactive.rounding = 10.0.into();
    v.widgets.hovered.rounding = 10.0.into();
    v.widgets.active.rounding = 10.0.into();
    v.widgets.inactive.weak_bg_fill = SURFACE;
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
    Home,
    Pick,
    Share,
    Connect,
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
}

impl App {
    pub fn new(shared: Shared) -> Self {
        Self {
            shared,
            screen: Screen::Home,
            windows: Vec::new(),
            tunnel: None,
            tstate: Arc::new(Mutex::new(TunnelState::Starting)),
            active_token: String::new(),
            active_label: String::new(),
            connect_code: String::new(),
            connect_msg: None,
            copied: false,
        }
    }

    fn start_share(&mut self, idx: usize) {
        let w = self.windows[idx].clone();
        let token = gen_token();
        *self.shared.token.lock().unwrap() = token.clone();
        *self.shared.label.lock().unwrap() = w.title.clone();
        self.shared.target.store(w.handle as i64, Ordering::Relaxed);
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
        egui::TopBottomPanel::bottom("footer")
            .frame(
                egui::Frame::none()
                    .fill(BG)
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
                            .color(MUTED),
                    );
                });
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG).inner_margin(22.0))
            .show(ctx, |ui| match self.screen {
                Screen::Home => self.home(ui),
                Screen::Pick => self.pick(ui),
                Screen::Share => self.share(ui),
                Screen::Connect => self.connect(ui),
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
            p.rect_filled(front, 4.0, ACCENT);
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
                .color(MUTED),
        );
        ui.add_space(22.0);

        let w = ui.available_width();
        let share = ui.add_sized(
            [w, 58.0],
            egui::Button::new(RichText::new("Share a window").size(18.0).strong().color(Color32::WHITE))
                .fill(ACCENT),
        );
        ui.add_space(3.0);
        ui.label(RichText::new("Let a friend see and control one of your windows.").small().color(MUTED));
        if share.clicked() {
            self.windows = win::list_windows();
            self.screen = Screen::Pick;
        }

        ui.add_space(18.0);
        let conn = ui.add_sized([w, 58.0], egui::Button::new(RichText::new("Connect to a friend").size(18.0)));
        ui.add_space(3.0);
        ui.label(RichText::new("Open a window a friend is sharing with you.").small().color(MUTED));
        if conn.clicked() {
            self.connect_msg = None;
            self.screen = Screen::Connect;
        }

        ui.add_space(26.0);
        ui.label(RichText::new("No account, no setup — the connection is made for you.").small().color(MUTED));
        ui.add_space(2.0);
        ui.label(RichText::new("Open source · nothing is installed · nothing runs in the background.").small().color(MUTED));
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
        ui.label(RichText::new("Open the program first if you don't see it, then Refresh.").small().color(MUTED));
        ui.add_space(12.0);

        let titles: Vec<String> = self.windows.iter().map(|w| w.title.clone()).collect();
        let mut chosen = None;
        let w = ui.available_width();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if titles.is_empty() {
                    ui.add_space(20.0);
                    ui.label(RichText::new("No open windows found. Open a program and press Refresh.").color(MUTED));
                }
                for (i, t) in titles.iter().enumerate() {
                    if ui
                        .add_sized(
                            [w, 42.0],
                            egui::Button::new(RichText::new(truncate(t, 52)).size(14.0)),
                        )
                        .clicked()
                    {
                        chosen = Some(i);
                    }
                    ui.add_space(2.0);
                }
            });
        if let Some(i) = chosen {
            self.start_share(i);
        }
    }

    fn share(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("←  Back").clicked() {
                self.stop_share();
                return;
            }
        });
        ui.add_space(6.0);
        ui.label(RichText::new("Sharing").size(14.0).color(MUTED));
        ui.label(RichText::new(truncate(&self.active_label, 46)).size(20.0).strong());
        ui.add_space(16.0);

        match self.code() {
            Some(code) => {
                ui.label(RichText::new("Send this code to your friend:").strong());
                ui.add_space(6.0);
                egui::Frame::none()
                    .fill(SURFACE)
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
                    .add_sized([w, 44.0], egui::Button::new(RichText::new("Copy code").size(16.0).color(Color32::WHITE)).fill(ACCENT))
                    .clicked()
                {
                    ui.ctx().copy_text(code.clone());
                    self.copied = true;
                }
                if self.copied {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Copied — paste it to your friend.").small().color(GOOD));
                }
            }
            None => {
                if let Some(m) = self.fail_msg() {
                    ui.colored_label(BAD, m);
                    ui.add_space(4.0);
                    ui.label(RichText::new("Unzip the whole folder and keep both files together (window-share.exe and cloudflared.exe), then open it again.").small().color(MUTED));
                } else {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().color(ACCENT));
                        ui.label("Setting up a secure link…");
                    });
                    ui.label(RichText::new("This takes a few seconds.").small().color(MUTED));
                }
            }
        }

        ui.add_space(22.0);
        let viewing = self.shared.viewers.load(Ordering::Relaxed) > 0;
        if viewing {
            ui.colored_label(GOOD, RichText::new("● Connected — your friend is viewing").strong());
        } else {
            ui.label(RichText::new("○ Waiting for your friend to connect…").color(MUTED));
        }

        ui.add_space(22.0);
        let w = ui.available_width();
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
        ui.label(RichText::new("Paste the code they sent you.").color(MUTED));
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
            egui::Button::new(RichText::new("Connect").size(16.0).color(Color32::WHITE)).fill(ACCENT),
        );
        if go.clicked() {
            let code = self.connect_code.trim();
            if code.is_empty() {
                self.connect_msg = Some(("Paste the code first.".into(), true));
            } else {
                let url = normalize_code(code);
                match open::that(&url) {
                    Ok(_) => self.connect_msg = Some(("Opening in your browser…".into(), false)),
                    Err(_) => self.connect_msg = Some(("Couldn't open that — check the code.".into(), true)),
                }
            }
        }
        if let Some((m, err)) = &self.connect_msg {
            ui.add_space(8.0);
            ui.colored_label(if *err { BAD } else { GOOD }, m);
        }
        ui.add_space(20.0);
        ui.label(RichText::new("It opens in your normal browser, where you can click and type into their window.").small().color(MUTED));
    }
}
