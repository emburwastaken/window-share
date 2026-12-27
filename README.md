# Window Share

**Share one window of your PC so a trusted friend can see and control just that window — from their browser.**

Not your whole screen. Not your files. Not the rest of your desktop. One window.

It runs as a tiny background helper with a system-tray icon, starts with Windows, and streams the chosen window over a private connection. Your friend opens a link and sees it live — and can click and type inside it. Open source, no account, no cloud service in the middle.

---

## Why this exists

Screen-sharing tools (Zoom, TeamViewer, …) share your *whole screen* or need accounts and sign-ups. This shares exactly **one window** and nothing else, which is the right amount of access when a friend just needs to help with one app. It's also always-on: set it up once, and the window is reachable whenever the PC is on — even if the other person boots up first.

## How it works

```
  friend's PC                                   your PC (browser)
  ┌───────────────────────────┐                 ┌────────────────────┐
  │ window-share.exe (agent)  │                 │                    │
  │  • finds the chosen window│   Tailscale     │  http://<ip>:47900 │
  │  • streams it as JPEG  ───┼───(private)────► │  live view + click │
  │  • injects your clicks ◄──┼─────────────────┼──  & keyboard      │
  │  • tray icon = on/off     │                 │                    │
  └───────────────────────────┘                 └────────────────────┘
```

- **Capture** uses `PrintWindow`, so it grabs the window's *own* content — it works even when the window is behind other windows (including Chromium/Electron apps like VS Code and Discord).
- **Input** is injected only into that window, and the on-screen pointer is clamped to the window's rectangle, so a viewer can't wander onto the rest of the desktop.
- **Transport** is [Tailscale](https://tailscale.com) — a free, private, peer-to-peer link between the two machines. The agent binds to all interfaces, so any transport that reaches the port works; Tailscale is recommended because its address is stable across reboots.
- **Access** is gated by a random key baked into the link. No key, no connection.

## Two sides

**You (viewer/controller):** build an installer for your friend, then open the link they send back.

**Your friend (sharer):** installs Tailscale once, double-clicks `install.bat`, sends you the link. After that it's automatic on every boot.

## Quick start

### 1. Build the binary

Requires [Rust](https://rustup.rs) on Windows.

```powershell
cargo build --release
```

The binary is `target/release/window-share.exe`.

### 2. Make your friend's bundle

```powershell
# copy the exe next to the scripts, then:
.\dist\build-for-friend.ps1
```

It asks which app your friend should share (e.g. `Code`), bakes a private key, and drops `WindowShare-for-friend.zip` on your Desktop. Send that to your friend.

### 3. Your friend installs it

They unzip, read `READ ME FIRST.txt`, set up Tailscale once, and **double-click `window-share.exe`**. It installs itself (copies into place, enables auto-start at logon, starts in the tray — no script to run) and shows a link like:

```
http://100.x.y.z:47900/?k=<key>
```

They send you that link. Open it in any browser — you're in.

## Commands

```
window-share agent     run the background agent (reads %LOCALAPPDATA%\WindowShare\config.json)
window-share url       print the link to share (Tailscale IP + key)
window-share list      list shareable window titles
```

## Config

`%LOCALAPPDATA%\WindowShare\config.json`:

```json
{ "token": "…", "target": "Code", "port": 47900 }
```

`target` is matched against window titles (case-insensitive substring), so the share reconnects whenever that app is open — even after the app, or the whole PC, restarts.

## Privacy & safety

- Only the one configured window is ever captured. Nothing else on the machine is read or shared.
- The sharer always sees the tray icon and can **Quit (stop sharing)** or run `uninstall.bat` at any time. It is never hidden.
- The connection is a direct, private link between the two PCs. There is no server collecting anything.
- No passwords, cookies, tokens, or files are transmitted — just pixels of the window, and the clicks/keystrokes sent back to it.

Only install a build you trust, from someone you trust. This grants real control of one window; treat the link like a key.

## Limitations

- Windows only (uses the Win32 capture/input APIs).
- Minimized windows can't be captured until restored (the viewer shows "window not visible").
- The two PCs must be on the same Tailscale network (or otherwise able to reach the port).

## License

MIT — see [LICENSE](LICENSE).
