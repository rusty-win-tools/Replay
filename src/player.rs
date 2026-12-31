use crate::{clip::Clip, pixels};
use anyhow::{Context as _, Result};
use pulse_ui::{Palette, egui::*};
use std::{
    ops::Range,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

pub fn clock(seconds: f64) -> String {
    let ms = (seconds * 1000.).round() as u64;
    format!("{}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
}

pub fn upload(ctx: &Context, slot: &mut Option<TextureHandle>, image: ColorImage) {
    if let Some(texture) = slot {
        texture.set(image, TextureOptions::LINEAR);
    } else {
        *slot = Some(ctx.load_texture("Video", image, TextureOptions::LINEAR));
    }
}

pub fn monitor(
    ui: &mut Ui,
    t: Palette,
    texture: Option<&TextureHandle>,
    height: f32,
    empty: (&str, &str),
) -> Response {
    let (area, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let draw = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
    draw.rect_filled(
        area,
        10,
        if texture.is_some() {
            Color32::BLACK
        } else {
            t.panel
        },
    );
    if let Some(texture) = texture {
        let src = texture.size_vec2();
        let ratio = (area.width() / src.x).min(area.height() / src.y);
        let rect = Rect::from_center_size(area.center(), src * ratio);
        draw.image(
            texture.id(),
            rect,
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            Color32::WHITE,
        );
    } else {
        draw.text(
            area.center() - vec2(0., 34.),
            Align2::CENTER_CENTER,
            "\u{e768}",
            pulse_ui::symbol(26.),
            t.accent,
        );
        draw.text(
            area.center(),
            Align2::CENTER_CENTER,
            empty.0,
            pulse_ui::bold(17.),
            t.ink,
        );
        draw.text(
            area.center() + vec2(0., 26.),
            Align2::CENTER_CENTER,
            empty.1,
            FontId::proportional(13.),
            t.sub,
        );
    }
    let line = if response.has_focus() {
        t.accent
    } else {
        t.line
    };
    draw.rect_stroke(area, 10, Stroke::new(1_f32, line), StrokeKind::Inside);
    response
}

struct Decoder {
    request: mpsc::SyncSender<usize>,
    output: mpsc::Receiver<(usize, Result<ColorImage>)>,
    pending: bool,
    shown: Option<usize>,
    texture: Option<TextureHandle>,
}

impl Decoder {
    fn new(ctx: &Context, clip: Arc<Clip>) -> Result<Self> {
        let (request, frames) = mpsc::sync_channel::<usize>(1);
        let (send, output) = mpsc::sync_channel(1);
        let repaint = ctx.clone();
        thread::Builder::new()
            .name("Replay decoder".into())
            .spawn(move || {
                for frame in frames {
                    let result = clip
                        .jpeg(frame)
                        .and_then(|jpeg| pixels::decode(&jpeg, clip.video.size));
                    if send.send((frame, result)).is_err() {
                        break;
                    }
                    repaint.request_repaint();
                }
            })?;
        Ok(Self {
            request,
            output,
            pending: false,
            shown: None,
            texture: None,
        })
    }

    fn update(&mut self, ctx: &Context, target: usize) -> Result<()> {
        if self.pending {
            match self.output.try_recv() {
                Ok((index, result)) => {
                    self.pending = false;
                    self.shown = Some(index);
                    let image = result.with_context(|| {
                        format!("Cannot play frame {}. Try reopening this video", index + 1)
                    })?;
                    upload(ctx, &mut self.texture, image);
                }
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => {
                    anyhow::bail!("Decoder stopped. Reopen the video.")
                }
            }
        }
        if self.shown != Some(target) {
            self.request
                .send(target)
                .context("Decoder stopped. Reopen the video")?;
            self.pending = true;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Cut {
    playhead: usize,
    trim: Range<usize>,
    length: usize,
}

impl Cut {
    fn new(length: usize) -> Self {
        Self {
            playhead: 0,
            trim: 0..length,
            length,
        }
    }

    fn mark(&mut self, start: bool) {
        if start {
            self.trim.start = self.playhead;
            self.trim.end = self.trim.end.max(self.playhead + 1);
        } else {
            self.trim.end = self.playhead + 1;
            self.trim.start = self.trim.start.min(self.playhead);
        }
    }

    fn advance(&mut self, from: usize, elapsed: Duration, fps: usize, looping: bool) -> bool {
        let frames = (elapsed.as_secs_f64() * fps as f64) as usize;
        let position = from.saturating_add(frames);
        if position >= self.trim.end && !looping {
            self.playhead = self.trim.end - 1;
            return false;
        }
        self.playhead = self.trim.start + (position - self.trim.start) % self.trim.len();
        true
    }
}

pub struct Player {
    pub label: String,
    pub clip: Arc<Clip>,
    decoder: Decoder,
    cut: Cut,
    playing: Option<(Instant, usize)>,
    looping: bool,
    problem: Option<String>,
}

impl Player {
    pub fn new(ctx: &Context, clip: Arc<Clip>, label: String) -> Result<Self> {
        Ok(Self {
            label,
            decoder: Decoder::new(ctx, clip.clone())?,
            cut: Cut::new(clip.len()),
            clip,
            playing: None,
            looping: false,
            problem: None,
        })
    }

    pub fn range(&self) -> Range<usize> {
        self.cut.trim.clone()
    }

    pub fn pause(&mut self) {
        self.playing = None;
    }

    fn toggle(&mut self) {
        if self.playing.take().is_none() {
            if !self.cut.trim.contains(&self.cut.playhead)
                || self.cut.playhead + 1 == self.cut.trim.end
            {
                self.cut.playhead = self.cut.trim.start;
            }
            self.playing = Some((Instant::now(), self.cut.playhead));
        }
    }

    fn step(&mut self, by: isize) {
        self.pause();
        self.cut.playhead = self
            .cut
            .playhead
            .saturating_add_signed(by)
            .min(self.cut.length - 1);
    }

    fn keys(&mut self, ctx: &Context) {
        let hit = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        if crate::pressed(ctx, Modifiers::NONE, Key::Space) {
            self.toggle();
        }
        if hit(Key::ArrowLeft) {
            self.step(-1);
        }
        if hit(Key::ArrowRight) {
            self.step(1);
        }
        if hit(Key::I) {
            self.pause();
            self.cut.mark(true);
        }
        if hit(Key::O) {
            self.pause();
            self.cut.mark(false);
        }
        if hit(Key::Home) {
            self.pause();
            self.cut.playhead = self.cut.trim.start;
        }
        if hit(Key::End) {
            self.pause();
            self.cut.playhead = self.cut.trim.end - 1;
        }
    }

    fn timeline(&mut self, ui: &mut Ui, t: Palette) {
        let (area, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 42.), Sense::click_and_drag());
        let bar = area.shrink2(vec2(7., 8.));
        if (response.dragged() || response.clicked())
            && let Some(pos) = response.interact_pointer_pos()
        {
            self.pause();
            let ratio = ((pos.x - bar.left()) / bar.width()).clamp(0., 1.);
            self.cut.playhead =
                ((ratio * self.cut.length as f32) as usize).min(self.cut.length - 1);
        }
        let p = ui.painter();
        let x = |frame: f32| bar.left() + bar.width() * frame / self.cut.length as f32;
        p.rect_filled(bar, 5, t.line);
        let first = x(self.cut.trim.start as f32);
        let last = x(self.cut.trim.end as f32);
        p.rect_filled(
            Rect::from_min_max(pos2(first, bar.top()), pos2(last, bar.bottom())),
            3,
            t.hover,
        );
        for sec in 1..self.cut.length.div_ceil(self.clip.video.fps) {
            let at = x((sec * self.clip.video.fps) as f32);
            let len = if sec % 5 == 0 { 12. } else { 5. };
            p.vline(
                at,
                bar.bottom() - len..=bar.bottom(),
                Stroke::new(1_f32, t.sub),
            );
        }
        for at in [first, last] {
            p.vline(at, bar.top()..=bar.bottom(), Stroke::new(3_f32, t.accent));
        }
        let head = x(self.cut.playhead as f32 + 0.5);
        p.vline(head, area.y_range(), Stroke::new(2_f32, t.ink));
        p.circle_filled(pos2(head, bar.top() - 3.), 5., t.ink);
        if response.has_focus() {
            p.rect_stroke(area, 5, Stroke::new(1_f32, t.accent), StrokeKind::Inside);
        }
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Slider, true, "Seek in video"));
        response
            .on_hover_cursor(CursorIcon::ResizeHorizontal)
            .on_hover_text("Click or drag to seek. Use Left / Right to step one frame.");
    }

    pub fn show(&mut self, ui: &mut Ui, t: Palette, height: f32, keys: bool) {
        let ctx = ui.ctx().clone();
        if keys {
            self.keys(&ctx);
        }
        if let Some((time, from)) = self.playing {
            if self
                .cut
                .advance(from, time.elapsed(), self.clip.video.fps, self.looping)
            {
                ctx.request_repaint_after(Duration::from_millis(15));
            } else {
                self.pause();
            }
        }
        if let Err(e) = self.decoder.update(&ctx, self.cut.playhead) {
            self.problem = Some(format!("{e:#}"));
            self.pause();
            self.decoder.texture = None;
        }
        if self.decoder.texture.is_some() {
            self.problem = None;
        }
        let [w, h] = self.clip.video.size;
        ui.horizontal(|ui| {
            ui.label(pulse_ui::small(
                t,
                format!("{w} × {h}   ·   {} fps", self.clip.video.fps),
            ));
            ui.add(Label::new(&self.label).truncate())
                .on_hover_text(&self.label);
        });
        if monitor(
            ui,
            t,
            self.decoder.texture.as_ref(),
            height,
            ("Reading frame", "Motion JPEG"),
        )
        .clicked()
        {
            self.toggle();
        }
        if let Some(e) = &self.problem {
            ui.colored_label(t.danger, e);
        }
        self.timeline(ui, t);
        ui.horizontal_wrapped(|ui| {
            if pulse_ui::primary(
                ui,
                t,
                if self.playing.is_some() {
                    "Pause"
                } else {
                    "Play"
                },
            )
            .on_hover_text("Space")
            .clicked()
            {
                self.toggle();
            }
            if ui
                .button("−1")
                .on_hover_text("Previous frame   Left")
                .clicked()
            {
                self.step(-1);
            }
            if ui
                .button("+1")
                .on_hover_text("Next frame   Right")
                .clicked()
            {
                self.step(1);
            }
            ui.monospace(format!(
                "{} / {}",
                clock(self.clip.seconds(self.cut.playhead)),
                clock(self.clip.seconds(self.cut.length))
            ));
            ui.checkbox(&mut self.looping, "Loop cut");
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button("Mark in  I").clicked() {
                self.pause();
                self.cut.mark(true);
            }
            if ui.button("Mark out  O").clicked() {
                self.pause();
                self.cut.mark(false);
            }
            if ui.button("Reset").clicked() {
                self.pause();
                self.cut.trim = 0..self.cut.length;
            }
            ui.label(pulse_ui::small(
                t,
                format!(
                    "{} – {}   ·   {:.2} s selected",
                    clock(self.clip.seconds(self.cut.trim.start)),
                    clock(self.clip.seconds(self.cut.trim.end)),
                    self.clip.seconds(self.cut.trim.len())
                ),
            ));
        });
    }
}

#[test]
fn crossing_marks_never_make_an_empty_selection_and_playback_respects_the_cut() {
    let mut cut = Cut::new(100);
    cut.playhead = 13;
    cut.mark(false);
    cut.playhead = 22;
    cut.mark(true);
    assert_eq!(cut.trim, 22..23);
    cut.playhead = 41;
    cut.mark(false);
    assert!(cut.advance(22, Duration::from_millis(250), 24, false));
    assert_eq!(cut.playhead, 28);
    assert!(!cut.advance(22, Duration::from_secs(1), 24, false));
    assert_eq!(cut.playhead, 41);
    assert!(cut.advance(22, Duration::from_secs(1), 24, true));
    assert_eq!(cut.playhead, 26);
}
