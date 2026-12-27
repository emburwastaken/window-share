// System-tray presence so the share is never hidden: the person sharing always sees
// it running, can read the link to send, and can quit (stop sharing) with one click.
#![allow(non_snake_case)]

use std::ptr;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetCursorPos, GetMessageW, LoadIconW, MessageBoxW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, TrackPopupMenu, TranslateMessage, HWND_MESSAGE, IDI_APPLICATION, MB_OK,
    MB_ICONINFORMATION, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON,
    WM_APP, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_RBUTTONUP, WNDCLASSW,
};

use std::os::windows::process::CommandExt;
use std::process::Command;

const CB_MSG: u32 = WM_APP + 1;
const UID: u32 = 1;
const ID_LINK: usize = 101;
const ID_QUIT: usize = 102;
const ID_OFF: usize = 103;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RUN_KEY: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";

/// Stop auto-starting at logon (script-free "remove" from the tray).
fn disable_autostart() {
    let _ = Command::new("reg")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["delete", RUN_KEY, "/v", "WindowShare", "/f"])
        .status();
}

static URL: OnceLock<Vec<u16>> = OnceLock::new();
static TITLE: OnceLock<Vec<u16>> = OnceLock::new();
static HEADER: OnceLock<Vec<u16>> = OnceLock::new();
static HWNDV: AtomicIsize = AtomicIsize::new(0);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn remove_icon(hwnd: HWND) {
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = UID;
        Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn show_link(hwnd: HWND) {
    unsafe {
        MessageBoxW(
            hwnd,
            URL.get().map(|v| v.as_ptr()).unwrap_or(ptr::null()),
            TITLE.get().map(|v| v.as_ptr()).unwrap_or(ptr::null()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

fn show_menu(hwnd: HWND) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        AppendMenuW(
            menu,
            MF_STRING | MF_GRAYED,
            0,
            HEADER.get().map(|v| v.as_ptr()).unwrap_or(ptr::null()),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
        let link = wide("Show the link to send my friend");
        AppendMenuW(menu, MF_STRING, ID_LINK, link.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
        let quit = wide("Quit (stop sharing until next login)");
        AppendMenuW(menu, MF_STRING, ID_QUIT, quit.as_ptr());
        let off = wide("Turn off (stop and don't restart)");
        AppendMenuW(menu, MF_STRING, ID_OFF, off.as_ptr());

        let mut pt: POINT = std::mem::zeroed();
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            ptr::null(),
        );
        DestroyMenu(menu);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        CB_MSG => {
            let ev = (lp as u32) & 0xFFFF;
            if ev == WM_RBUTTONUP {
                show_menu(hwnd);
            } else if ev == WM_LBUTTONDBLCLK {
                show_link(hwnd);
            }
            0
        }
        WM_COMMAND => {
            let id = wp & 0xFFFF;
            if id == ID_LINK {
                show_link(hwnd);
            } else if id == ID_QUIT {
                remove_icon(hwnd);
                unsafe { PostQuitMessage(0) };
            } else if id == ID_OFF {
                disable_autostart();
                remove_icon(hwnd);
                unsafe { PostQuitMessage(0) };
            }
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// Show a simple info dialog (used for first-run setup feedback).
pub fn alert(title: &str, text: &str) {
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            wide(text).as_ptr(),
            wide(title).as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// Create the tray icon and pump messages until the user picks Quit. Blocks.
pub fn run(label: &str, url: &str) {
    let _ = TITLE.set(wide("Window Share"));
    let _ = URL.set(wide(url));
    let _ = HEADER.set(wide(&format!("Sharing: {label}")));

    unsafe {
        let hinst = GetModuleHandleW(ptr::null());
        let cls = wide("WindowShareTrayWnd");
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = hinst;
        wc.lpszClassName = cls.as_ptr();
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            cls.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            ptr::null_mut(),
            hinst,
            ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        HWNDV.store(hwnd as isize, Ordering::SeqCst);

        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = UID;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = CB_MSG;
        nid.hIcon = LoadIconW(ptr::null_mut(), IDI_APPLICATION);
        let tip = wide(&format!("Window Share — sharing {label} with a friend"));
        let n = tip.len().min(nid.szTip.len());
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        Shell_NotifyIconW(NIM_ADD, &nid);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        remove_icon(hwnd);
    }
}
