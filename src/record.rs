use crate::{
    clip::{Clip, Ring, Settings, Video},
    pixels::{Encoder, preview},
    save::Saver,
    source::Source,
    wgc::{Apartment, Stream},
};
use anyhow::{Context, Result, ensure};
use pulse_ui::{Latest, egui};
use std::{
    path::PathBuf,
    ptr::null_mut,
    sync::{
        Arc,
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

struct Shortcut(bool);

impl Shortcut {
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

impl Drop for Shortcut {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                UnregisterHotKey(null_mut(), 1);
            }
        }
    }
}

pub struct Report {
    pub size: [usize; 2],
    pub seconds: f32,
    pub bytes: usize,
    pub shortened: bool,
    pub shortcut: bool,
    pub idle: Duration,
    pub fps: f32,
}

pub struct End {
    pub retained: Option<Arc<Clip>>,
    pub error: Option<String>,
}

struct Control {
    stop: AtomicBool,
    save: AtomicBool,
    folder: PathBuf,
    saver: Saver,
    report: Arc<Latest<Report>>,
    preview: Arc<Latest<egui::ColorImage>>,
    notice: Arc<Latest<String>>,
}

pub struct Recording {
    control: Arc<Control>,
    thread: Option<JoinHandle<End>>,
}

impl Recording {
    pub fn start(
        ctx: &egui::Context,
        source: Source,
        settings: Settings,
        folder: PathBuf,
        saver: Saver,
    ) -> Result<Self> {
        ensure!(
            settings.valid(),
            "Reset the capture settings and try again."
        );
        let control = Arc::new(Control {
            stop: AtomicBool::new(false),
            save: AtomicBool::new(false),
            folder,
            saver,
            report: Latest::new(ctx),
            preview: Latest::new(ctx),
            notice: Latest::new(ctx),
        });
        let shared = control.clone();
        let ctx = ctx.clone();
        let thread = thread::Builder::new()
            .name("Window replay".into())
            .spawn(move || {
                let mut ring = None;
                let result = capture(&shared, source, settings, &mut ring);
                let end = End {
                    retained: ring.and_then(|r| r.clip()),
                    error: result.err().map(|e| format!("{e:#}")),
                };
                ctx.request_repaint();
                end
            })?;
        Ok(Self {
            control,
            thread: Some(thread),
        })
    }

    pub fn stop(&self) {
        self.control.stop.store(true, Relaxed);
        if let Some(handle) = &self.thread {
            handle.thread().unpark();
        }
    }

    pub fn stopping(&self) -> bool {
        self.control.stop.load(Relaxed)
    }

    pub fn save(&self) {
        self.control.save.store(true, Relaxed);
        if let Some(handle) = &self.thread {
            handle.thread().unpark();
        }
    }

    pub fn report(&self) -> Option<Report> {
        self.control.report.take()
    }

    pub fn picture(&self) -> Option<egui::ColorImage> {
        self.control.preview.take()
    }

    pub fn notice(&self) -> Option<String> {
        self.control.notice.take()
    }

    pub fn finished(&mut self) -> Option<End> {
        if !self.thread.as_ref()?.is_finished() {
            return None;
        }
        Some(self.thread.take()?.join().unwrap_or_else(|_| End {
            retained: None,
            error: Some("The capture worker stopped unexpectedly. Choose the window again.".into()),
        }))
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn capture(
    control: &Control,
    source: Source,
    settings: Settings,
    retained: &mut Option<Ring>,
) -> Result<()> {
    let _apartment = Apartment::enter()?;
    let encoder = Encoder::new().context("Windows Imaging Component is unavailable")?;
    if control.stop.load(Relaxed) {
        return Ok(());
    }
    let mut stream = Stream::start(source, &settings)
        .context("Cannot capture this window. Restore it or choose a different app")?;
    let video = Video {
        size: stream.canvas,
        fps: settings.fps,
    };
    let ring = retained.insert(Ring::new(video, settings.seconds));
    let shortcut = Shortcut::register();
    let period = Duration::from_secs_f64(1. / settings.fps as f64);
    let epoch = Instant::now();
    let mut last_picture = epoch;
    let mut last_preview = None::<Instant>;
    let mut last_report = None::<Instant>;
    let mut next = epoch;
    let mut first = None;
    let mut meter = epoch;
    let mut fresh = 0;
    let mut fps = 0.;
    loop {
        let requested = control.save.swap(false, Relaxed);
        if shortcut.pressed() || requested {
            let save = ring
                .clip()
                .context("Waiting for the first frame. Press Save again in a moment.")
                .and_then(|clip| control.saver.quick(clip, &control.folder));
            if let Err(e) = save {
                control.notice.post(format!("{e:#}"));
            }
        }
        if control.stop.load(Relaxed) {
            return Ok(());
        }
        let now = Instant::now();
        if now < next {
            thread::park_timeout(next - now);
            continue;
        }
        ensure!(
            now.duration_since(next) < Duration::from_secs(3),
            "Capture was interrupted. Review the take, then restart."
        );
        next += period;
        if next <= now {
            next = now + period;
        }
        let frame = stream.poll().context("Capture stopped")?;
        let jpeg = if let Some(frame) = frame {
            first.get_or_insert(now);
            last_picture = now;
            fresh += 1;
            let encoded = encoder
                .encode(video.size, &frame, settings.quality)
                .context("JPEG encoding failed. Try lowering resolution")?;
            if last_preview.is_none_or(|at| now.duration_since(at).as_millis() >= 90) {
                control.preview.post(preview(&frame, video.size));
                last_preview = Some(now);
            }
            Some(encoded)
        } else {
            ensure!(
                first.is_some() || epoch.elapsed().as_secs() < 8,
                "No frames arrived. Restore the window, check Windows capture permissions or choose another app."
            );
            None
        };
        if let Some(first) = first {
            ring.push(now.duration_since(first), jpeg);
        }
        if now.duration_since(meter).as_secs() >= 1 {
            fps = fresh as f32 / now.duration_since(meter).as_secs_f32();
            fresh = 0;
            meter = now;
        }
        if last_report.is_none_or(|at| now.duration_since(at).as_millis() >= 100) {
            control.report.post(Report {
                size: video.size,
                seconds: ring.frames() as f32 / video.fps as f32,
                bytes: ring.bytes,
                shortened: ring.shortened,
                shortcut: shortcut.0,
                idle: now.duration_since(last_picture),
                fps,
            });
            last_report = Some(now);
        }
    }
}
