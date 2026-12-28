// Starts a free Cloudflare "quick tunnel" so a friend can reach the share with no
// account and no network setup on either side. We bundle cloudflared.exe next to the
// app; this just runs it and reads back the public https URL it prints.
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone)]
pub enum TunnelState {
    Starting,
    Ready(String), // public https URL, e.g. https://foo-bar.trycloudflare.com
    Failed(String),
}

/// A running tunnel. Dropping it kills cloudflared, which tears the public URL down.
pub struct Tunnel {
    child: Child,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Find cloudflared.exe next to our own exe, then in the working directory, else PATH.
pub fn cloudflared_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("cloudflared.exe");
            if p.exists() {
                return p;
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let p = cwd.join("cloudflared.exe");
        if p.exists() {
            return p;
        }
    }
    PathBuf::from("cloudflared.exe")
}

fn extract_url(line: &str) -> Option<String> {
    let i = line.find("https://")?;
    let rest = &line[i..];
    let end = rest
        .find(".trycloudflare.com")
        .map(|e| e + ".trycloudflare.com".len())?;
    Some(rest[..end].to_string())
}

/// Spawn a quick tunnel to http://localhost:`port`. Writes the result into `state`.
pub fn start(port: u16, state: Arc<Mutex<TunnelState>>) -> Option<Tunnel> {
    let exe = cloudflared_path();
    let mut child = Command::new(&exe)
        .args([
            "tunnel",
            "--url",
            &format!("http://localhost:{port}"),
            "--no-autoupdate",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|_| {
            *state.lock().unwrap() =
                TunnelState::Failed("Couldn't start the connection helper.".into());
        })
        .ok()?;

    // cloudflared prints the URL on stderr; watch both streams to be safe.
    for stream in [child.stderr.take().map(as_boxed), child.stdout.take().map(as_boxed)]
        .into_iter()
        .flatten()
    {
        let st = state.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(stream);
            for line in reader.lines().map_while(Result::ok) {
                if let Some(url) = extract_url(&line) {
                    let mut g = st.lock().unwrap();
                    if !matches!(*g, TunnelState::Ready(_)) {
                        *g = TunnelState::Ready(url);
                    }
                }
            }
        });
    }

    Some(Tunnel { child })
}

fn as_boxed<R: std::io::Read + Send + 'static>(r: R) -> Box<dyn std::io::Read + Send> {
    Box::new(r)
}
