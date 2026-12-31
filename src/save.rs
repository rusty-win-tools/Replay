use crate::{avi, clip::Clip};
use anyhow::{Context, Result, ensure};
use pulse_ui::egui;
use std::{
    collections::VecDeque,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak, atomic::Ordering::Relaxed},
    thread,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

pub fn name() -> String {
    let mut t = Default::default();
    unsafe { GetLocalTime(&mut t) };
    format!(
        "Replay-{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}.avi",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds,
    )
}

pub struct Receipt {
    pub path: PathBuf,
    pub duration: f64,
    pub whole: Option<Weak<Clip>>,
}

#[derive(Clone)]
pub struct Job {
    total: usize,
    pub progress: Arc<avi::Progress>,
}

impl Job {
    pub fn fraction(&self) -> f32 {
        self.progress.frames.load(Relaxed) as f32 / self.total as f32
    }

    pub fn cancel(&self) {
        self.progress.cancel.store(true, Relaxed);
    }
}

#[derive(Default)]
struct State {
    job: Option<Job>,
    outcomes: VecDeque<Result<Receipt>>,
}

#[derive(Clone)]
pub struct Saver {
    shared: Arc<Mutex<State>>,
    ctx: egui::Context,
}

impl Saver {
    pub fn new(ctx: &egui::Context) -> Self {
        Self {
            shared: Arc::default(),
            ctx: ctx.clone(),
        }
    }

    pub fn job(&self) -> Option<Job> {
        self.shared.lock().unwrap().job.clone()
    }

    pub fn outcomes(&self) -> VecDeque<Result<Receipt>> {
        std::mem::take(&mut self.shared.lock().unwrap().outcomes)
    }

    pub fn quick(&self, clip: Arc<Clip>, folder: &Path) -> Result<()> {
        let range = 0..clip.len();
        self.start(clip, range, folder.join(name()), true)
    }

    pub fn start(
        &self,
        clip: Arc<Clip>,
        range: Range<usize>,
        path: PathBuf,
        quick: bool,
    ) -> Result<()> {
        let mut state = self.shared.lock().unwrap();
        ensure!(
            state.job.is_none(),
            "Save already in progress. Try again when it finishes."
        );
        let progress = Arc::new(avi::Progress::default());
        let job = Job {
            total: range.len(),
            progress: progress.clone(),
        };
        let saver = self.clone();
        thread::Builder::new()
            .name("Write video".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| -> Result<Receipt> {
                    if quick {
                        let folder = path.parent().context("Choose a save folder")?;
                        std::fs::create_dir_all(folder)
                            .context("Cannot open the quick-save folder. Choose another one")?;
                    }
                    avi::save(&clip, range.clone(), &path, &progress)
                        .with_context(|| format!("Could not save {}", path.display()))?;
                    Ok(Receipt {
                        duration: clip.seconds(range.len()),
                        whole: (range.len() == clip.len()).then(|| Arc::downgrade(&clip)),
                        path,
                    })
                })
                .unwrap_or_else(|_| {
                    Err(anyhow::anyhow!(
                        "The video writer stopped unexpectedly. Try a new location."
                    ))
                });
                let mut state = saver.shared.lock().unwrap();
                state.job = None;
                if state.outcomes.len() >= 32 {
                    state.outcomes.pop_front();
                }
                state.outcomes.push_back(result);
                drop(state);
                saver.ctx.request_repaint();
            })?;
        state.job = Some(job);
        self.ctx.request_repaint();
        Ok(())
    }
}
