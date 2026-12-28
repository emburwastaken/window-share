// Windows interop: list windows, capture one window's pixels, inject input into it.
// Capture reads the on-screen rectangle of the chosen window (works for Electron / GPU
// apps, unlike PrintWindow). Only that one window's rectangle is ever read.
#![allow(non_snake_case)]

use std::ffi::c_void;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HWND, LPARAM, RECT, TRUE};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, SRCCOPY,
};
use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwareness, PROCESS_PER_MONITOR_DPI_AWARE};
use windows_sys::Win32::System::Threading::{
    GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, SetFocus, INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC,
    KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetForegroundWindow, GetSystemMetrics, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    SetForegroundWindow, ShowWindow, GWL_EXSTYLE, GetWindowLongW, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_RESTORE, WS_EX_TOOLWINDOW,
};

// Render even DirectComposition / Chromium (Electron) windows, occluded or not.
const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(hwnd: *mut c_void, hdc: *mut c_void, flags: u32) -> i32;
    fn AttachThreadInput(id_attach: u32, id_attach_to: u32, f_attach: i32) -> i32;
}

pub fn init_dpi() {
    unsafe {
        SetProcessDpiAwareness(PROCESS_PER_MONITOR_DPI_AWARE);
    }
}

#[derive(Clone)]
pub struct WinInfo {
    pub handle: isize,
    pub title: String,
    pub kind: &'static str, // "game" or "app"
}

/// Executable file name (lowercased, no path) that owns a window.
fn process_exe(hwnd: HWND) -> String {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return String::new();
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 || len == 0 {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase()
    }
}

// Popular games and apps, matched against the executable name or window title.
const GAMES: &[&str] = &[
    "fortnite", "minecraft", "javaw", "robloxplayer", "roblox", "valorant", "csgo", "cs2",
    "league of legends", "leagueoflegends", "gta5", "grand theft", "eldenring", "elden ring",
    "cyberpunk", "dota2", "overwatch", "r5apex", "apex legends", "rocketleague", "rocket league",
    "terraria", "among us", "amongus", "geometrydash", "geometry dash", "bonelab", "boneworks",
    "half-life", "halflife", "hello neighbor", "palworld", "helldivers", "dead by daylight",
    "deadbydaylight", "phasmophobia", "stardew", "ark", "forza", "call of duty", "callofduty",
    "warzone", "pubg", "genshin", "starfield", "baldur", "sekiro", "hades", "celeste", "valheim",
    "factorio", "satisfactory", "skydive", "retilted", "minecraft dungeons",
];
const APPS: &[&str] = &[
    "claude", "chrome", "msedge", "firefox", "brave", "waterfox", "opera", "discord", "vesktop",
    "code.exe", "cursor", "steam", "obs", "spotify", "slack", "notepad", "explorer", "vlc", "gimp",
    "photoshop", "blender", "unity", "unreal", "winword", "excel", "powerpnt", "outlook",
    "telegram", "whatsapp", "zoom", "teams", "audacity", "blockbench", "libreoffice",
];

/// Best guess at whether a window is a game or a regular app, by exe/title.
fn classify(exe: &str, title: &str) -> &'static str {
    let t = title.to_lowercase();
    if GAMES.iter().any(|g| exe.contains(g) || t.contains(g)) {
        return "game";
    }
    if APPS.iter().any(|a| exe.contains(a) || t.contains(a)) {
        return "app";
    }
    "app" // unknown → treat as an app; the viewer can still switch to Game mode
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
    let list = unsafe { &mut *(lparam as *mut Vec<WinInfo>) };
    unsafe {
        if IsWindowVisible(hwnd) != TRUE {
            return TRUE;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW != 0 {
            return TRUE;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return TRUE;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if got <= 0 {
            return TRUE;
        }
        buf.truncate(got as usize);
        let title = String::from_utf16_lossy(&buf);
        if title.trim().is_empty() {
            return TRUE;
        }
        // Skip our own console window.
        if title.contains("window-share") {
            return TRUE;
        }
        let kind = classify(&process_exe(hwnd), &title);
        list.push(WinInfo {
            handle: hwnd as isize,
            title,
            kind,
        });
    }
    TRUE
}

pub fn list_windows() -> Vec<WinInfo> {
    let mut list: Vec<WinInfo> = Vec::new();
    unsafe {
        EnumWindows(Some(enum_cb), &mut list as *mut _ as LPARAM);
    }
    list
}

/// On-screen rectangle of the window as (x, y, w, h). Capture and input mapping both
/// use this one rectangle, so what the viewer clicks lines up with the pixels shown.
fn window_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut r) == 0 {
            return None;
        }
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        if w <= 0 || h <= 0 {
            return None;
        }
        Some((r.left, r.top, w, h))
    }
}

/// True if the frame is (almost) entirely black — PrintWindow sometimes yields this
/// for GPU surfaces, in which case we fall back to grabbing the screen region.
fn is_black(f: &Frame) -> bool {
    for &b in f.rgb.iter() {
        if b > 12 {
            return false;
        }
    }
    true
}

fn bgra_to_rgb(src: &[u8], w: i32, h: i32) -> Vec<u8> {
    let mut rgb = vec![0u8; (w as usize) * (h as usize) * 3];
    let mut di = 0usize;
    let mut si = 0usize;
    let count = src.len();
    while si + 3 < count && di + 2 < rgb.len() {
        rgb[di] = src[si + 2];
        rgb[di + 1] = src[si + 1];
        rgb[di + 2] = src[si];
        di += 3;
        si += 4;
    }
    rgb
}

/// Render the window's own content with PrintWindow — works when the window is
/// behind other windows, which is the whole point of an always-on share.
fn printwindow_capture(handle: isize) -> Option<Frame> {
    let hwnd = handle as HWND;
    unsafe {
        if IsIconic(hwnd) == TRUE {
            return None;
        }
    }
    let (_x, _y, w, h) = window_rect(hwnd)?;
    unsafe {
        let screen = GetDC(ptr::null_mut());
        if screen.is_null() {
            return None;
        }
        let mem = CreateCompatibleDC(screen);
        if mem.is_null() {
            ReleaseDC(ptr::null_mut(), screen);
            return None;
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut c_void = ptr::null_mut();
        let hbm = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if hbm.is_null() || bits.is_null() {
            DeleteDC(mem);
            ReleaseDC(ptr::null_mut(), screen);
            return None;
        }
        let old = SelectObject(mem, hbm);
        let ok = PrintWindow(hwnd, mem, PW_RENDERFULLCONTENT);
        let mut frame = None;
        if ok != 0 {
            let count = (w as usize) * (h as usize) * 4;
            let src = std::slice::from_raw_parts(bits as *const u8, count);
            frame = Some(Frame {
                rgb: bgra_to_rgb(src, w, h),
                w: w as u32,
                h: h as u32,
            });
        }
        SelectObject(mem, old);
        DeleteObject(hbm);
        DeleteDC(mem);
        ReleaseDC(ptr::null_mut(), screen);
        frame
    }
}

pub struct Frame {
    pub rgb: Vec<u8>,
    pub w: u32,
    pub h: u32,
}

/// The window's current on-screen position and size (physical pixels).
pub fn target_rect(handle: isize) -> Option<(i32, i32, i32, i32)> {
    let hwnd = handle as HWND;
    unsafe {
        if IsIconic(hwnd) == TRUE {
            return None;
        }
    }
    window_rect(hwnd)
}

/// Prefer the window's own content (works when covered); fall back to the screen region.
pub fn capture(handle: isize) -> Option<Frame> {
    if let Some(f) = printwindow_capture(handle) {
        if !is_black(&f) {
            return Some(f);
        }
    }
    screen_capture(handle)
}

/// Grab the window's rectangle off the screen and return top-down RGB pixels.
fn screen_capture(handle: isize) -> Option<Frame> {
    let (x, y, w, h) = target_rect(handle)?;
    unsafe {
        let screen = GetDC(ptr::null_mut());
        if screen.is_null() {
            return None;
        }
        let mem = CreateCompatibleDC(screen);
        if mem.is_null() {
            ReleaseDC(ptr::null_mut(), screen);
            return None;
        }

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut c_void = ptr::null_mut();
        let hbm = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if hbm.is_null() || bits.is_null() {
            DeleteDC(mem);
            ReleaseDC(ptr::null_mut(), screen);
            return None;
        }
        let old = SelectObject(mem, hbm);

        let ok = BitBlt(mem, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT);
        let mut frame = None;
        if ok != 0 {
            let count = (w as usize) * (h as usize) * 4;
            let src = std::slice::from_raw_parts(bits as *const u8, count);
            let mut rgb = vec![0u8; (w as usize) * (h as usize) * 3];
            // BGRA -> RGB
            let mut di = 0usize;
            let mut si = 0usize;
            while si < count {
                rgb[di] = src[si + 2];
                rgb[di + 1] = src[si + 1];
                rgb[di + 2] = src[si];
                di += 3;
                si += 4;
            }
            frame = Some(Frame {
                rgb,
                w: w as u32,
                h: h as u32,
            });
        }

        SelectObject(mem, old);
        DeleteObject(hbm);
        DeleteDC(mem);
        ReleaseDC(ptr::null_mut(), screen);
        frame
    }
}

/// Bring the target window to the front so it receives keystrokes.
pub fn focus(handle: isize) {
    let hwnd = handle as HWND;
    unsafe {
        if IsIconic(hwnd) == TRUE {
            ShowWindow(hwnd, SW_RESTORE);
        }
        let fg = GetForegroundWindow();
        if fg == hwnd {
            SetFocus(hwnd);
            return;
        }
        // Windows blocks a background process from stealing the foreground unless its
        // input queue is attached to the current foreground window's. Attach, raise,
        // then detach — so injected keystrokes actually land in the shared window.
        let cur = GetCurrentThreadId();
        let fg_tid = if fg.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, ptr::null_mut())
        };
        let tgt_tid = GetWindowThreadProcessId(hwnd, ptr::null_mut());
        if fg_tid != 0 {
            AttachThreadInput(cur, fg_tid, TRUE);
        }
        AttachThreadInput(cur, tgt_tid, TRUE);
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        AttachThreadInput(cur, tgt_tid, FALSE);
        if fg_tid != 0 {
            AttachThreadInput(cur, fg_tid, FALSE);
        }
    }
}

fn virtual_screen() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

fn send_mouse(flags: u32, dx: i32, dy: i32, data: i32) {
    unsafe {
        let mut input: INPUT = std::mem::zeroed();
        input.r#type = INPUT_MOUSE;
        input.Anonymous.mi = MOUSEINPUT {
            dx,
            dy,
            mouseData: data as u32,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        };
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Move the system cursor to an absolute screen pixel.
pub fn mouse_move(screen_x: i32, screen_y: i32) {
    let (vx, vy, vw, vh) = virtual_screen();
    if vw <= 1 || vh <= 1 {
        return;
    }
    let nx = (((screen_x - vx) as i64 * 65535) / (vw as i64 - 1)) as i32;
    let ny = (((screen_y - vy) as i64 * 65535) / (vh as i64 - 1)) as i32;
    send_mouse(
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        nx,
        ny,
        0,
    );
}

pub fn mouse_button(button: u8, down: bool) {
    let flag = match (button, down) {
        (0, true) => MOUSEEVENTF_LEFTDOWN,
        (0, false) => MOUSEEVENTF_LEFTUP,
        (1, true) => MOUSEEVENTF_MIDDLEDOWN,
        (1, false) => MOUSEEVENTF_MIDDLEUP,
        (2, true) => MOUSEEVENTF_RIGHTDOWN,
        (2, false) => MOUSEEVENTF_RIGHTUP,
        _ => return,
    };
    send_mouse(flag, 0, 0, 0);
}

pub fn mouse_wheel(delta: i32) {
    send_mouse(MOUSEEVENTF_WHEEL, 0, 0, delta);
}

/// Move the cursor by a relative delta — used for mouse-look / aiming in games,
/// where the pointer is locked and the game reads motion, not an absolute position.
pub fn mouse_move_rel(dx: i32, dy: i32) {
    send_mouse(MOUSEEVENTF_MOVE, dx, dy, 0);
}

/// Keys that must carry the extended-key flag (arrows, nav cluster, right ctrl/alt…).
fn is_extended(vk: u16) -> bool {
    matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x5B | 0x5C | 0x90 | 0xA3 | 0xA5)
}

fn send_key(vk: u16, scan: u16, flags: u32) {
    unsafe {
        let mut input: INPUT = std::mem::zeroed();
        input.r#type = INPUT_KEYBOARD;
        input.Anonymous.ki = KEYBDINPUT {
            wVk: vk,
            wScan: scan,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        };
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Press/release a Windows virtual-key code (Enter, Tab, arrows, WASD, Ctrl, etc.).
/// Sends the scan code alongside the VK so games that read scan codes (most do) see
/// the key — and the key stays held until release, so movement keys work.
pub fn key_vk(vk: u16, down: bool) {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
    if is_extended(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    send_key(vk, scan, flags);
}

/// Type a Unicode code unit (one UTF-16 unit) as a keypress.
pub fn key_unicode(unit: u16, down: bool) {
    let mut flags = KEYEVENTF_UNICODE;
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    send_key(0, unit, flags);
    let _ = KEYEVENTF_SCANCODE; // reserved for future scan-code path
}

// ---- clipboard + paste, for sending files/text into the shared window ----

const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;

unsafe fn set_clipboard(format: u32, data: &[u8]) -> bool {
    unsafe {
        if OpenClipboard(ptr::null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let h = GlobalAlloc(GMEM_MOVEABLE, data.len());
        if h.is_null() {
            CloseClipboard();
            return false;
        }
        let p = GlobalLock(h);
        if p.is_null() {
            CloseClipboard();
            return false;
        }
        ptr::copy_nonoverlapping(data.as_ptr(), p as *mut u8, data.len());
        GlobalUnlock(h);
        // On success the system owns the handle; don't free it.
        let ok = !SetClipboardData(format, h as *mut c_void).is_null();
        CloseClipboard();
        ok
    }
}

/// Put text on the clipboard (so the controller can paste it into the window).
pub fn clipboard_text(s: &str) {
    let mut u: Vec<u16> = s.encode_utf16().collect();
    u.push(0);
    let bytes = unsafe { std::slice::from_raw_parts(u.as_ptr() as *const u8, u.len() * 2) };
    unsafe {
        set_clipboard(CF_UNICODETEXT, bytes);
    }
}

/// Put a list of files on the clipboard as CF_HDROP, so a Ctrl+V pastes/attaches them
/// in apps that accept pasted files (chat apps, file fields, Explorer, and many more).
pub fn clipboard_files(paths: &[std::path::PathBuf]) {
    use std::os::windows::ffi::OsStrExt;
    let mut list: Vec<u16> = Vec::new();
    for p in paths {
        list.extend(p.as_os_str().encode_wide());
        list.push(0);
    }
    list.push(0); // double-null terminates the list
    let mut buf = vec![0u8; 20 + list.len() * 2];
    buf[0..4].copy_from_slice(&20u32.to_le_bytes()); // DROPFILES.pFiles = offset to the list
    buf[16..20].copy_from_slice(&1u32.to_le_bytes()); // DROPFILES.fWide = 1 (wide chars)
    let list_bytes = unsafe { std::slice::from_raw_parts(list.as_ptr() as *const u8, list.len() * 2) };
    buf[20..].copy_from_slice(list_bytes);
    unsafe {
        set_clipboard(CF_HDROP, &buf);
    }
}

/// Focus the shared window and send Ctrl+V, so whatever's on the clipboard drops in.
pub fn paste(handle: isize) {
    focus(handle);
    std::thread::sleep(std::time::Duration::from_millis(40));
    key_vk(0x11, true); // Ctrl down
    key_vk(0x56, true); // V down
    std::thread::sleep(std::time::Duration::from_millis(15));
    key_vk(0x56, false);
    key_vk(0x11, false);
}
