use super::writer::Shared;
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rusty_replay_engine::{
    clip::{CAPACITY, Clip, Jpeg, Ring, Settings, Video},
    pixels::Encoder,
    source::Source,
    wgc::{Apartment, Stream},
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    ptr::null_mut,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::UI::{
    Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
    },
    WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_HOTKEY},
};

struct QuickKey(bool);

impl QuickKey {
    fn register() -> Self {
        let mods = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
        Self(unsafe { RegisterHotKey(null_mut(), 1, mods, b'S'.into()) } != 0)
    }

    fn pressed(&self) -> bool {
        let mut message = MSG::default();
        let mut pressed = false;
        while self.0
            && unsafe { PeekMessageW(&mut message, null_mut(), WM_HOTKEY, WM_HOTKEY, PM_REMOVE) }
                != 0
        {
            pressed |= message.wParam == 1;
        }
        pressed
    }
}

impl Drop for QuickKey {
    fn drop(&mut self) {
        if self.0 {
            unsafe { UnregisterHotKey(null_mut(), 1) };
        }
    }
}

struct Live {
    ring: Ring,
    video: Video,
    shortcut: bool,
    fps: f32,
    first: Option<Instant>,
    last: Option<Instant>,
    image: Option<Jpeg>,
    serial: u64,
}

impl Live {
    fn push(&mut self, at: Instant, jpeg: Option<Jpeg>) {
        if let Some(frame) = &jpeg {
            self.image = Some(frame.clone());
            self.serial += 1;
            self.first.get_or_insert(at);
            self.last = Some(at);
        }
        if let Some(first) = self.first {
            self.ring.push(at.duration_since(first), jpeg);
        }
    }
}

#[derive(Default)]
struct Control {
    stop: AtomicBool,
    live: Mutex<Option<Live>>,
}

impl Control {
    fn snapshot(&self) -> Option<Arc<Clip>> {
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()?
            .ring
            .clip()
    }
}

pub struct Capture {
    control: Arc<Control>,
    task: Option<JoinHandle<Result<()>>>,
    pub folder: PathBuf,
}

impl Capture {
    pub fn start(
        source: Source,
        settings: Settings,
        folder: PathBuf,
        writer: Shared,
    ) -> Result<Self> {
        source.before_start()?;
        let control = Arc::new(Control::default());
        let shared = control.clone();
        let output = folder.clone();
        let task = thread::Builder::new()
            .name("Replay window capture".into())
            .spawn(move || capture(&shared, source, settings, output, writer))?;
        Ok(Self {
            control,
            task: Some(task),
            folder,
        })
    }

    pub fn finished(&self) -> bool {
        self.task.as_ref().is_none_or(|t| t.is_finished())
    }

    pub fn snapshot(&self) -> Option<Arc<Clip>> {
        self.control.snapshot()
    }

    pub fn stop(&mut self) -> Result<()> {
        self.control.stop.store(true, Relaxed);
        if let Some(task) = self.task.take() {
            task.thread().unpark();
            task.join()
                .map_err(|_| anyhow::anyhow!("The capture worker stopped unexpectedly."))??;
        }
        Ok(())
    }

    pub fn report(&self, picture: bool, serial: u64) -> Value {
        let (mut data, jpeg) = {
            let guard = self.control.live.lock().unwrap_or_else(|e| e.into_inner());
            let Some(live) = guard.as_ref() else {
                return Value::Null;
            };
            let data = json!({
                "size":live.video.size, "seconds":live.ring.frames() as f64 / live.video.fps as f64,
                "elapsed":live.first.map_or(0., |first| first.elapsed().as_secs_f64()),
                "bytes":live.ring.bytes, "limit":CAPACITY, "short":live.ring.shortened,
                "fps":live.fps, "shortcut":live.shortcut, "serial":live.serial,
                "idle":live.last.map_or(0, |last| last.elapsed().as_secs())
            });
            (
                data,
                if picture && serial != live.serial {
                    live.image.clone()
                } else {
                    None
                },
            )
        };
        if let Some(jpeg) = jpeg {
            data["picture"] = Value::String(STANDARD.encode(&*jpeg));
        }
        data
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn capture(
    control: &Control,
    source: Source,
    settings: Settings,
    folder: PathBuf,
    writer: Shared,
) -> Result<()> {
    let _apartment = Apartment::enter()?;
    let encoder = Encoder::new().context("Windows JPEG encoding is unavailable")?;
    if control.stop.load(Relaxed) {
        return Ok(());
    }
    let mut stream =
        Stream::start(source, &settings).context("Cannot capture the selected window")?;
    let video = Video {
        size: stream.canvas,
        fps: settings.fps,
    };
    let key = QuickKey::register();
    *control.live.lock().unwrap() = Some(Live {
        video,
        ring: Ring::new(video, settings.seconds),
        shortcut: key.0,
        fps: 0.,
        first: None,
        last: None,
        image: None,
        serial: 0,
    });
    let epoch = Instant::now();
    let period = Duration::from_secs_f64(1. / video.fps as f64);
    let (mut next, mut meter, mut fresh) = (epoch, epoch, 0);
    while !control.stop.load(Relaxed) {
        if key.pressed() {
            let snapshot = control
                .snapshot()
                .context("Waiting for the first frame. Try Save clip again.");
            let mut writer = writer.lock().unwrap();
            if let Err(error) = snapshot.and_then(|clip| writer.quick(clip, &folder)) {
                writer.error = Some(format!("{error:#}"));
            }
        }
        let now = Instant::now();
        if now < next {
            thread::park_timeout(next - now);
            continue;
        }
        ensure!(
            now.duration_since(next) < Duration::from_secs(3),
            "Capture was interrupted. Review the retained take."
        );
        next += period;
        if next <= now {
            next = now + period;
        }
        let jpeg = stream
            .poll()
            .context("Capture stopped")?
            .map(|bgr| encoder.encode(video.size, &bgr, settings.quality))
            .transpose()?;
        fresh += u32::from(jpeg.is_some());
        let mut guard = control.live.lock().unwrap();
        let live = guard.as_mut().unwrap();
        live.push(now, jpeg);
        ensure!(
            live.first.is_some() || epoch.elapsed().as_secs() < 8,
            "No pictures arrived. Restore the chosen window and check Windows capture permissions."
        );
        if now.duration_since(meter).as_secs() >= 1 {
            live.fps = fresh as f32 / now.duration_since(meter).as_secs_f32();
            meter = now;
            fresh = 0;
        }
    }
    Ok(())
}

#[test]
fn a_saved_snapshot_does_not_change_as_live_history_rolls() {
    let video = Video {
        size: [16, 16],
        fps: 15,
    };
    let mut live = Live {
        video,
        ring: Ring::new(video, 30),
        shortcut: false,
        fps: 0.,
        first: None,
        last: None,
        image: None,
        serial: 0,
    };
    let start = Instant::now();
    live.push(start, Some(Arc::from([11u8; 5])));
    live.push(start + Duration::from_secs(1), None);
    let saved = live.ring.clip().unwrap();
    live.push(start + Duration::from_secs(32), Some(Arc::from([22u8; 7])));
    assert_eq!(saved.len(), 16);
    assert_eq!(saved.length(15), 5);
    assert_eq!(live.ring.bytes, 7);
    assert_eq!(live.ring.frames(), 1);
}
