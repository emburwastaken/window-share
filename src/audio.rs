// System-audio capture. We grab whatever is playing on the default output device
// (WASAPI loopback) and stream it to the viewer as raw 16-bit PCM, so your friend
// hears the game you're playing for them. Only runs while a window is actually being
// shared with audio turned on and someone watching — never captures sound otherwise.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::broadcast;
use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};

use crate::settings::Settings;

pub const AUDIO_RATE: u32 = 48_000;
pub const AUDIO_CH: u16 = 2;
// ~20 ms of 16-bit stereo at 48 kHz (960 frames × 2 ch × 2 bytes).
const CHUNK: usize = 3_840;

fn should_run(
    settings: &Arc<Mutex<Settings>>,
    viewers: &Arc<AtomicUsize>,
    target: &Arc<AtomicI64>,
) -> bool {
    let on = settings.lock().map(|s| s.share_audio).unwrap_or(false);
    on && viewers.load(Ordering::Relaxed) > 0 && target.load(Ordering::Relaxed) != 0
}

/// Runs for the life of the process. Blocks cheaply until there's an active share
/// with audio enabled, then captures until that stops, then waits again.
pub fn audio_loop(
    settings: Arc<Mutex<Settings>>,
    viewers: Arc<AtomicUsize>,
    target: Arc<AtomicI64>,
    tx: broadcast::Sender<Arc<Vec<u8>>>,
) {
    // Audio capture needs COM on this thread.
    if windows_core::init_mta().is_err() {
        return;
    }
    loop {
        while !should_run(&settings, &viewers, &target) {
            std::thread::sleep(Duration::from_millis(200));
        }
        if run_capture(&settings, &viewers, &target, &tx).is_err() {
            // Device changed, format shifted, service restarted — back off and re-init.
            std::thread::sleep(Duration::from_millis(800));
        }
    }
}

fn run_capture(
    settings: &Arc<Mutex<Settings>>,
    viewers: &Arc<AtomicUsize>,
    target: &Arc<AtomicI64>,
    tx: &broadcast::Sender<Arc<Vec<u8>>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let enumerator = DeviceEnumerator::new()?;
    // The *render* (output) device, captured in loopback — that's what's playing.
    let device = enumerator.get_default_device(Direction::Render)?;
    let mut client = device.get_iaudioclient()?;
    // Ask WASAPI for 16-bit stereo at 48 kHz; autoconvert bridges the device's own format.
    let format = WaveFormat::new(16, 16, SampleType::Int, AUDIO_RATE as usize, AUDIO_CH as usize, None);
    let (def_period, _min) = client.get_device_period()?;
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: def_period };
    // Render device + Capture direction + shared = loopback capture.
    client.initialize_client(&format, Direction::Capture, mode, None)?;
    let h_event = client.set_get_eventhandle()?;
    let capture = client.get_audiocaptureclient()?;
    client.start_stream()?;

    let mut q: VecDeque<u8> = VecDeque::with_capacity(CHUNK * 16);
    while should_run(settings, viewers, target) {
        // Block until the device has data, or wake every 200 ms during silence.
        let _ = h_event.wait_for_event(200);
        capture.read_from_device_to_deque(&mut q)?;
        while q.len() >= CHUNK {
            let mut chunk = vec![0u8; CHUNK];
            for b in chunk.iter_mut() {
                *b = q.pop_front().unwrap();
            }
            // Err just means nobody is subscribed right now — ignore.
            let _ = tx.send(Arc::new(chunk));
        }
        // Never let a backlog build without bound if a reader stalls.
        if q.len() > CHUNK * 32 {
            let keep = CHUNK * 8;
            let drop = q.len() - keep;
            q.drain(0..drop);
        }
    }
    let _ = client.stop_stream();
    Ok(())
}
