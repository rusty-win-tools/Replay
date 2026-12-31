#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod avi;
mod clip;
mod pixels;
mod player;
mod record;
mod save;
mod source;
mod wgc;

use anyhow::{Context as _, Result};
use clip::{Clip, Settings, Size};
use player::Player;
use pulse_ui::{self as ui, Shell, eframe, egui::*, native};
use record::{Recording, Report};
use save::{Receipt, Saver};
use source::{Picker, Source};
use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

fn main() {
    ui::run("Replay", Replay::new);
}

fn pressed(ctx: &Context, modifiers: Modifiers, key: Key) -> bool {
    ctx.input_mut(|i| {
        let mut pressed = false;
        i.events.retain(|event| {
            if let Event::Key {
                key: k,
                pressed: true,
                modifiers: m,
                repeat,
                ..
            } = event
                && *k == key
                && m.matches_exact(modifiers)
            {
                pressed |= !repeat;
                return false;
            }
            true
        });
        pressed
    })
}

enum Confirm {
    Discard,
    Quit,
}

struct Take {
    clip: Arc<Clip>,
    saved: bool,
}

type Loading = JoinHandle<Result<(Arc<Clip>, String)>>;

struct Replay {
    shell: Shell,
    page: usize,
    settings: Settings,
    changed: Option<Instant>,
    source: Option<Source>,
    picker: Option<Picker>,
    recording: Option<Recording>,
    report: Option<Report>,
    preview: Option<TextureHandle>,
    take: Option<Take>,
    player: Option<Player>,
    loading: Option<Loading>,
    saver: Saver,
    saved: VecDeque<Receipt>,
    issue: Option<String>,
    confirm: Option<Confirm>,
    discard_on_stop: bool,
    closing: bool,
    allow_close: bool,
}

impl Replay {
    fn new(cc: &eframe::CreationContext<'_>, shell: Shell) -> Self {
        let mut issue = None;
        let settings = match fs::read(shell.dir.join("settings.json")) {
            Ok(bytes) => serde_json::from_slice::<Settings>(&bytes)
                .ok()
                .filter(Settings::valid)
                .unwrap_or_else(|| {
                    issue = Some(
                        "Capture settings were invalid. Check the defaults before starting.".into(),
                    );
                    Settings::default()
                }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => {
                issue = Some(format!("Could not load capture settings: {e}"));
                Settings::default()
            }
        };
        Self {
            shell,
            page: 0,
            settings,
            changed: None,
            source: None,
            picker: None,
            recording: None,
            report: None,
            preview: None,
            take: None,
            player: None,
            loading: None,
            saver: Saver::new(&cc.egui_ctx),
            saved: VecDeque::new(),
            issue,
            confirm: None,
            discard_on_stop: false,
            closing: false,
            allow_close: false,
        }
    }

    fn persist(&mut self) {
        if self.changed.take().is_some() {
            match serde_json::to_vec(&self.settings)
                .map_err(std::io::Error::other)
                .and_then(|bytes| ui::save(&self.shell.dir.join("settings.json"), bytes))
            {
                Ok(()) => {}
                Err(e) => self.issue = Some(format!("Could not save settings: {e}")),
            }
        }
    }

    fn folder(&self) -> PathBuf {
        self.settings
            .folder
            .clone()
            .unwrap_or_else(|| self.shell.dir.join("Clips"))
    }

    fn start(&mut self, ctx: &Context) {
        let Some(source) = self.source.clone() else {
            return;
        };
        if self.recording.is_some() || self.take.is_some() || self.closing {
            return;
        }
        match Recording::start(
            ctx,
            source,
            self.settings.clone(),
            self.folder(),
            self.saver.clone(),
        ) {
            Ok(recording) => {
                self.issue = None;
                self.recording = Some(recording);
                ctx.send_viewport_cmd(ViewportCommand::Title("Recording  •  Rusty Replay".into()));
            }
            Err(e) => self.issue = Some(format!("Cannot start: {e:#}")),
        }
    }

    fn discard(&mut self) {
        if let Some(recording) = &self.recording {
            self.discard_on_stop = true;
            recording.stop();
        }
        if let Some(take) = self.take.take() {
            if self
                .player
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(&p.clip, &take.clip))
            {
                self.player = None;
            }
            self.page = 0;
        }
    }

    fn edit(&mut self, ctx: &Context, clip: Arc<Clip>, name: String) {
        match Player::new(ctx, clip, name) {
            Ok(player) => {
                self.player = Some(player);
                self.page = 1;
            }
            Err(e) => {
                self.issue = Some(format!(
                    "Cannot start playback. The clip is still available: {e:#}"
                ))
            }
        }
    }

    fn review(&mut self, ctx: &Context) {
        if let Some(take) = &self.take {
            if self
                .player
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(&p.clip, &take.clip))
            {
                self.page = 1;
            } else {
                self.edit(ctx, take.clip.clone(), "Stopped take".into());
            }
        }
    }

    fn open(&mut self, path: PathBuf) {
        if self.loading.is_some() || self.closing {
            return;
        }
        if let Some(player) = &mut self.player {
            player.pause();
        }
        match thread::Builder::new()
            .name("Open clip".into())
            .spawn(move || {
                let clip =
                    avi::open(&path).with_context(|| format!("Cannot play {}", path.display()))?;
                let label = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                Ok((clip, label))
            }) {
            Ok(handle) => self.loading = Some(handle),
            Err(e) => self.issue = Some(format!("Cannot open video: {e}")),
        }
    }

    fn choose_file(&mut self, frame: &eframe::Frame) {
        if self.loading.is_none()
            && let Some(path) = rfd::FileDialog::new()
                .set_parent(frame)
                .add_filter("Replay video", &["avi"])
                .set_title("Open a Replay clip")
                .pick_file()
        {
            self.open(path);
        }
    }

    fn export(&mut self, frame: &eframe::Frame) {
        if self.saver.job().is_some() {
            return;
        }
        let Some(player) = &mut self.player else {
            return;
        };
        player.pause();
        if let Some(mut path) = rfd::FileDialog::new()
            .set_parent(frame)
            .set_title("Export to a new video")
            .add_filter("Motion JPEG video", &["avi"])
            .set_file_name(save::name())
            .save_file()
        {
            if path.extension().is_none() {
                path.set_extension("avi");
            }
            if let Err(e) = self
                .saver
                .start(player.clip.clone(), player.range(), path, false)
            {
                self.issue = Some(format!("{e:#}"));
            }
        }
    }

    fn reveal(&mut self, path: &Path) {
        if let Err(e) = native::reveal(path) {
            self.issue = Some(format!(
                "Cannot show {}. Check that it still exists: {e}",
                path.display()
            ));
        }
    }

    fn poll(&mut self, ctx: &Context) {
        if let Some(recording) = &mut self.recording {
            ctx.request_repaint_after(Duration::from_millis(100));
            if let Some(report) = recording.report() {
                self.report = Some(report);
            }
            if self.page == 0
                && let Some(picture) = recording.picture()
            {
                player::upload(ctx, &mut self.preview, picture);
            }
            if let Some(message) = recording.notice() {
                self.issue = Some(message);
            }
            if let Some(end) = recording.finished() {
                self.recording = None;
                self.preview = None;
                self.report = None;
                ctx.send_viewport_cmd(ViewportCommand::Title("Rusty Replay".into()));
                if let Some(e) = end.error {
                    self.issue = Some(e);
                }
                if !std::mem::take(&mut self.discard_on_stop)
                    && let Some(clip) = end.retained
                {
                    self.take = Some(Take { clip, saved: false });
                    self.review(ctx);
                }
            }
        }
        if let Some(handle) = &self.loading {
            if handle.is_finished() {
                let handle = self.loading.take().unwrap();
                match handle.join() {
                    Ok(Ok((clip, label))) => self.edit(ctx, clip, label),
                    Ok(Err(e)) => self.issue = Some(format!("{e:#}")),
                    Err(_) => self.issue = Some("Clip reader stopped. Try another file.".into()),
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(75));
            }
        }
        for result in self.saver.outcomes() {
            match result {
                Ok(receipt) => {
                    if let Some(take) = &mut self.take
                        && let Some(whole) = receipt.whole.as_ref().and_then(|clip| clip.upgrade())
                        && Arc::ptr_eq(&whole, &take.clip)
                    {
                        take.saved = true;
                    }
                    self.shell.notice(format!(
                        "Saved {:.1} s  ·  {}",
                        receipt.duration,
                        receipt.path.display()
                    ));
                    self.saved.push_front(receipt);
                    self.saved.truncate(64);
                }
                Err(e) => {
                    self.issue = Some(format!("{e:#}"));
                    self.closing = false;
                }
            }
        }
    }

    fn handle_close(&mut self, ctx: &Context) {
        if self.allow_close {
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.closing = true;
            self.picker = None;
            self.confirm = None;
            if let Some(capture) = &self.recording {
                capture.stop();
            }
        }
        if self.closing && self.recording.is_none() && self.saver.job().is_none() {
            self.closing = false;
            if self.take.as_ref().is_some_and(|take| !take.saved) {
                self.confirm = Some(Confirm::Quit);
            } else {
                self.allow_close = true;
                self.persist();
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn modals(&mut self, ctx: &Context) {
        let t = self.shell.t;
        if let Some(picker) = &mut self.picker {
            let (closed, selected) = picker.show(ctx, t);
            if closed {
                self.picker = None;
            }
            if let Some(source) = selected {
                self.source = Some(source);
                self.issue = None;
            }
        }
        if let Some(confirm) = &self.confirm {
            let quit = matches!(confirm, Confirm::Quit);
            let title = if quit {
                "Leave the stopped take?"
            } else {
                "Discard the buffer?"
            };
            let close = ui::dialog(ctx, t, title, |ui| {
                ui.label("The in-memory take will be lost. Already saved files are not affected.");
                ui.horizontal(|ui| {
                    if ui::primary(ui, t, if quit { "Return to editor" } else { "Keep" }).clicked()
                    {
                        if quit {
                            self.review(ctx);
                        }
                        return true;
                    }
                    let label = if quit { "Discard and exit" } else { "Discard" };
                    if ui.button(RichText::new(label).color(t.danger)).clicked() {
                        self.discard();
                        if quit {
                            self.closing = true;
                        }
                        return true;
                    }
                    false
                })
                .inner
            });
            if close {
                self.confirm = None;
                ctx.request_repaint();
            }
        }
    }

    fn shortcuts(&mut self, ctx: &Context, frame: &eframe::Frame) {
        let ctrl = |key| pressed(ctx, Modifiers::CTRL, key);
        if ctrl(Key::Num1) {
            self.page = 0;
        }
        if ctrl(Key::Num2) {
            self.page = 1;
        }
        if ctrl(Key::Num3) {
            self.page = 2;
        }
        if ctrl(Key::O) {
            self.choose_file(frame);
        }
        if self.page == 1 && ctrl(Key::E) {
            self.export(frame);
        }
        if ctrl(Key::S) {
            if let Some(recording) = &self.recording {
                recording.save();
            } else if self.page == 1 {
                self.export(frame);
            }
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
            && let Some(recording) = &self.recording
        {
            recording.stop();
        }
        match ui::dropped(ctx).as_slice() {
            [] => {}
            [_] if self.loading.is_some() => {
                self.shell.notice("Wait for the clip to finish opening.")
            }
            [path] => self.open(path.clone()),
            _ => self.shell.notice("Open one Replay clip at a time."),
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let t = self.shell.t;
        let title = ["Replay buffer", "Clip editor", "Saved clips"][self.page];
        let job = self.saver.job();
        ui::header(ui, title, |ui| {
            if let Some(recording) = &self.recording {
                let seconds = self.report.as_ref().map_or(0., |r| r.seconds);
                if ui
                    .button("Stop")
                    .on_hover_text("Keep the buffer for editing   Esc")
                    .clicked()
                {
                    recording.stop();
                }
                if ui
                    .add_enabled_ui(
                        seconds > 0. && job.is_none() && !recording.stopping(),
                        |ui| ui::primary(ui, t, "Save clip"),
                    )
                    .inner
                    .on_hover_text("Keep rolling after saving   Ctrl+S")
                    .clicked()
                {
                    recording.save();
                }
                let label = if recording.stopping() {
                    "Stopping…".into()
                } else if seconds == 0. {
                    "Starting…".into()
                } else {
                    format!("●  REC  {seconds:.1} s")
                };
                ui.label(RichText::new(label).color(t.danger).font(ui::bold(15.)));
            } else if self.page == 0 {
                if self.take.is_some() {
                    if ui::primary(ui, t, "Review take").clicked() {
                        self.review(ui.ctx());
                    }
                } else if ui
                    .add_enabled_ui(self.source.is_some() && !self.closing, |ui| {
                        ui::primary(ui, t, "Start capture")
                    })
                    .inner
                    .clicked()
                {
                    self.start(ui.ctx());
                }
                ui::badge(ui, t, "Capture off");
            } else if ui
                .add_enabled(self.loading.is_none(), Button::new("Open AVI…"))
                .on_hover_text("Ctrl+O")
                .clicked()
            {
                self.choose_file(frame);
            }
        });
        if let Some(job) = job {
            ui.horizontal(|ui| {
                if ui.button("Cancel save").clicked() {
                    job.cancel();
                }
                ui.label(format!("Writing AVI   {:.0}%", job.fraction() * 100.));
                ui::meter(ui, t, job.fraction(), t.accent);
            });
            ui.ctx().request_repaint_after(Duration::from_millis(75));
        }
        if self.loading.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Reading the clip index…");
            });
        }
        if let Some(message) = &self.issue {
            let dismiss = ui
                .horizontal(|ui| {
                    let close = ui::glyph_button(ui, "\u{e711}", "Dismiss").clicked();
                    ui.add(Label::new(RichText::new(message).color(t.danger)).wrap());
                    close
                })
                .inner;
            if dismiss {
                self.issue = None;
            }
        }
    }

    fn options(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        let settings = &mut self.settings;
        ui::panel(ui, t, |ui| {
            ui.spacing_mut().item_spacing.y = 7.;
            ui.label(ui::section("Capture profile"));
            ui.add_enabled_ui(self.recording.is_none(), |ui| {
                ui.horizontal(|ui| {
                    ui.label("Keep");
                    ui.selectable_value(&mut settings.seconds, 30, "30 s");
                    ui.selectable_value(&mut settings.seconds, 60, "60 s");
                });
                ui.label(ui::small(t, "Maximum size  ·  fits the window"));
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut settings.size, Size::Small, "480p");
                    ui.selectable_value(&mut settings.size, Size::Hd, "720p");
                    ui.selectable_value(&mut settings.size, Size::Full, "1080p");
                });
                ui.horizontal(|ui| {
                    ui.label("FPS");
                    for rate in [15, 24, 30] {
                        ui.selectable_value(&mut settings.fps, rate, rate.to_string());
                    }
                });
                ui.label(ui::small(t, "JPEG quality   ·   detail vs memory"));
                ui.spacing_mut().slider_width = (ui.available_width() - 66.).max(110.);
                ui.add(Slider::new(&mut settings.quality, 55..=95).suffix("%"));
                ui.checkbox(&mut settings.cursor, "Include cursor");
            });
            ui.label(ui::small(t, "Video only. No sound or desktop capture."));
        });
    }

    fn buffer(&mut self, ui: &mut Ui, frame: &eframe::Frame, height: f32) {
        let t = self.shell.t;
        let active = self.recording.is_some();
        let side = 265.;
        let left = ui.available_width() - side - ui.spacing().item_spacing.x;
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(left);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!active, Button::new(if self.source.is_some() { "Change…" } else { "Choose window…" })).clicked() {
                        self.picker = Some(Picker::new(ui.ctx()));
                    }
                    let title = self.source.as_ref().map_or("No window selected", |s| s.title.as_str());
                    ui.add(Label::new(title).truncate()).on_hover_text(title);
                });
                let empty = if active {
                    ("Waiting for frames", "Keep your chosen window restored")
                } else if self.take.is_some() {
                    ("Take in memory", "Click here to review and trim")
                } else if self.source.is_none() {
                    ("Choose one window", "Nothing is captured until you press Start")
                } else {
                    ("Ready to roll", "Start capture for a live preview")
                };
                let response = player::monitor(ui, t, self.preview.as_ref(), (height - 238.).clamp(155., 560.), empty);
                if response.clicked() && !active {
                    if self.take.is_some() { self.review(ui.ctx()); }
                    else { self.picker = Some(Picker::new(ui.ctx())); }
                }
                if let Some(info) = &self.report {
                    let [w, h] = info.size;
                    ui::meter(ui, t, info.seconds / self.settings.seconds as f32, t.accent);
                    ui.label(ui::small(t, format!("{w} × {h}   ·   {:.0} fresh fps   ·   {} of 256 MiB", info.fps, ui::bytes(info.bytes as u64))));
                    if info.shortcut {
                        ui.label("Ctrl+Alt+S saves while you keep working.");
                    } else {
                        ui.colored_label(t.warning, "Ctrl+Alt+S is in use. Use Save clip or Ctrl+S here.");
                    }
                    if info.shortened {
                        ui.colored_label(t.warning, "Memory limit reached. Reduce size, quality or fps for a longer take.");
                    }
                    if info.idle.as_secs() >= 2 {
                        ui.colored_label(t.warning, format!("Holding the last picture for {} s. Check the source if you expect motion.", info.idle.as_secs()));
                    }
                } else if let Some(take) = &self.take {
                    let seconds = take.clip.seconds(take.clip.len());
                    ui.label(format!("{seconds:.2} s  ·  {}", if take.saved { "Full take saved" } else { "Not saved in full" }));
                    ui.label(ui::small(t, "Clear the stopped take before starting another."));
                } else if !active {
                    ui.label("Keep recent action, not the whole session.");
                    ui.label(ui::small(t, "Ctrl+Alt+S writes a clip while rolling. Stop keeps the last take for editing. Older frames expire automatically."));
                }
                if (active || self.take.is_some()) && ui.button("Discard buffer…").clicked() {
                    self.confirm = Some(Confirm::Discard);
                }
            });
            ui.vertical(|ui| { ui.set_width(side); self.options(ui); });
        });
        ui::panel(ui, t, |ui| {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!active, Button::new("Save folder…"))
                    .clicked()
                    && let Some(folder) = rfd::FileDialog::new().set_parent(frame).pick_folder()
                {
                    self.settings.folder = Some(folder);
                }
                let folder = self.folder();
                let path = folder.to_string_lossy();
                ui.add(Label::new(ui::small(t, &*path)).truncate())
                    .on_hover_text(&*path);
            });
        });
    }

    fn editor(&mut self, ui: &mut Ui, frame: &eframe::Frame, height: f32, keys: bool) {
        let t = self.shell.t;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled_ui(self.player.is_some() && self.saver.job().is_none(), |ui| {
                    ui::primary(ui, t, "Export cut…")
                })
                .inner
                .on_hover_text("Save selection as a new AVI   Ctrl+E")
                .clicked()
            {
                self.export(frame);
            }
            if self.take.is_some() {
                if ui.button("Stopped take").clicked() {
                    self.review(ui.ctx());
                }
                if ui.button("Clear take…").clicked() {
                    self.confirm = Some(Confirm::Discard);
                }
            }
            if let Some(player) = &self.player
                && self
                    .take
                    .as_ref()
                    .is_some_and(|take| Arc::ptr_eq(&take.clip, &player.clip) && !take.saved)
            {
                ui::badge(ui, t, "In memory");
            }
        });
        if let Some(player) = &mut self.player {
            player.show(ui, t, (height - 241.).clamp(135., 850.), keys);
        } else {
            ui::empty(
                ui,
                t,
                "\u{e714}",
                "Cut a highlight",
                "Stop capture or open a Replay AVI. Drag the playhead, mark the first and last frames, then export the cut without recompression.",
            );
            if ui.button("Open Replay AVI…").clicked() {
                self.choose_file(frame);
            }
        }
    }

    fn library(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let t = self.shell.t;
        ui.horizontal_wrapped(|ui| {
            if ui.button("Quick-save folder").clicked() {
                let path = self.folder();
                if path.exists() {
                    self.reveal(&path);
                } else {
                    self.shell
                        .notice("The folder is created on your first quick save.");
                }
            }
            if ui.button("Browse AVI…").clicked() {
                self.choose_file(frame);
            }
        });
        ui.label(ui::small(
            t,
            "Recent saves this session. Drop a Replay AVI anywhere to open an earlier clip.",
        ));
        if self.saved.is_empty() {
            ui::empty(
                ui,
                t,
                "\u{e8b7}",
                "No saves yet",
                "While rolling, press Ctrl+Alt+S to write a clip. To trim before saving, stop the buffer and use Export cut.",
            );
        }
        let mut open = None;
        let mut reveal = None;
        for entry in &self.saved {
            ui.horizontal(|ui| {
                if ui
                    .button("Show")
                    .on_hover_text("Show in Explorer")
                    .clicked()
                {
                    reveal = Some(entry.path.clone());
                }
                let title = entry.path.file_name().unwrap_or_default().to_string_lossy();
                let detail = format!("{:.2} s   ·   {}", entry.duration, entry.path.display());
                if ui::item(ui, t, &title, &detail, false)
                    .on_hover_text(entry.path.display().to_string())
                    .clicked()
                {
                    open = Some(entry.path.clone());
                }
            });
        }
        if let Some(path) = open {
            self.open(path);
        }
        if let Some(path) = reveal {
            self.reveal(&path);
        }
    }
}

impl eframe::App for Replay {
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        self.poll(ctx);
        self.handle_close(ctx);
        let keys = self.confirm.is_none() && self.picker.is_none() && !self.closing;
        if keys {
            self.shortcuts(ctx, frame);
        }
        self.shell.nav(
            ctx,
            &mut self.page,
            &[
                ("\u{e7c8}", "Buffer"),
                ("\u{e8c6}", "Clip editor"),
                ("\u{e8b7}", "Saved clips"),
            ],
            "Ctrl+Alt+S   Save clip\nEsc   Stop and review",
        );
        if self.page != 1
            && let Some(player) = &mut self.player
        {
            player.pause();
        }
        let before = self.settings.clone();
        ui::body(self.shell.t).show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 7.;
            self.toolbar(ui, frame);
            let height = ui.available_height();
            ScrollArea::vertical()
                .id_salt(("view", self.page))
                .auto_shrink([false, false])
                .show(ui, |ui| match self.page {
                    0 => self.buffer(ui, frame, height),
                    1 => self.editor(ui, frame, height, keys),
                    _ => self.library(ui, frame),
                });
        });
        if self.settings != before {
            self.changed = Some(Instant::now());
        }
        if let Some(last) = self.changed {
            if last.elapsed().as_millis() > 350 {
                self.persist();
            } else {
                ctx.request_repaint_after(Duration::from_millis(375));
            }
        }
        self.modals(ctx);
        self.shell.finish(ctx);
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        self.persist();
    }
}
