# Window Share

**Share one window of your PC so a trusted friend can see and control just that window — and nothing else.**

Not your whole screen. Not your files. Not the rest of your desktop. One window.

Open the app, click **Share a window**, pick one, and send the code it shows. Your friend pastes that code and sees the window live in their browser — and can click and type inside it. No account, no network setup, no scripts. The private connection is made for you.

---

## Why this exists

Screen-sharing tools (Zoom, TeamViewer, …) share your *whole screen* or need accounts and sign-ups. This shares exactly **one window** and nothing else — the right amount of access when a friend just needs to help with one app. It's open source, and the connection is a private link that only works for whoever holds the code.

## How it works

```
   sharer's PC                                    friend's PC (browser)
  ┌────────────────────────────┐                 ┌──────────────────────┐
  │ Window Share (the app)     │   Cloudflare    │  the code link       │
  │  • captures the one window │   quick tunnel  │  live view + click   │
  │  • streams it as JPEG   ───┼───(private)────► │   & keyboard         │
  │  • injects clicks/keys  ◄──┼─────────────────┼──                    │
  └────────────────────────────┘                 └──────────────────────┘
```

- **Pick-and-share.** A real window lists your open windows; you choose exactly one. Only that window's pixels are ever captured — it works for Chromium/Electron apps (Claude, VS Code, Discord) too.
- **Zero setup.** The app runs a bundled [cloudflared](https://github.com/cloudflare/cloudflared) quick tunnel, so the two PCs connect with no account and no Tailscale/port-forwarding on either side.
- **Input** goes only into that window, and the pointer is clamped to its rectangle, so a viewer can't wander onto the rest of the desktop.
- **Access** is gated by a random key in the code. No code, no connection. A fresh key is generated every time you start sharing and discarded when you stop.

## Use it

Both people run the **same app**. One shares, the other connects.

**To share a window:** Share a window → pick it → **Copy code** → send the code to your friend. Leave the app open while they're connected; **Stop sharing** ends it.

**To connect to a friend's window:** Connect to a friend → paste their code → **Connect**. It opens in your browser, where you can click and type in their window.

> The tunnel takes a few seconds to warm up right after a code is made. If the first open shows a Cloudflare error, wait a moment and refresh.

## Build from source

Requires [Rust](https://rustup.rs) on Windows.

```powershell
cargo build --release
```

Put [`cloudflared.exe`](https://github.com/cloudflare/cloudflared/releases/latest) in the same folder as `target/release/window-share.exe` (the release download already bundles it). Then just run the exe.

```
window-share           open the app (default)
window-share list      print shareable window titles (debug)
```

## Privacy & safety

- Only the one window you pick is ever captured. Nothing else on the machine is read or shared.
- No passwords, cookies, tokens, or files are transmitted — just pixels of the window, and the clicks/keystrokes sent back to it.
- The link only works for whoever has the code, and only while you're sharing. There is no always-on background service and no server collecting anything.

Only share with, and connect to, someone you trust. This grants real control of one window; treat the code like a key.

## Limitations

- Windows only (uses the Win32 capture/input APIs).
- Minimized windows can't be captured until restored.
- Quick tunnels run over Cloudflare's free edge; fine for two friends, not meant for heavy/continuous production use.

## License

MIT — see [LICENSE](LICENSE).
