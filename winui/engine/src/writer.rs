use super::local;
use anyhow::{Context, Result, ensure};
use rusty_replay_engine::{avi, clip::Clip};
use serde::Serialize;
use std::{
    collections::VecDeque,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak, atomic::Ordering::Relaxed},
    thread::{self, JoinHandle},
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

pub type Shared = Arc<Mutex<Writer>>;

#[derive(Serialize)]
pub struct Receipt {
    pub path: PathBuf,
    pub seconds: f64,
    pub frames: usize,
    pub bytes: u64,
}

struct Job {
    task: JoinHandle<Result<Receipt>>,
    progress: Arc<avi::Progress>,
    total: usize,
    selection: (Weak<Clip>, Range<usize>),
}

#[derive(Default)]
pub struct Writer {
    job: Option<Job>,
    pub saved: VecDeque<Receipt>,
    pub delivered: Option<(Weak<Clip>, Range<usize>)>,
    pub error: Option<String>,
    pub revision: u64,
}

impl Drop for Writer {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.progress.cancel.store(true, Relaxed);
            let _ = job.task.join();
        }
    }
}

impl Writer {
    pub fn progress(&self) -> Option<f64> {
        self.job
            .as_ref()
            .map(|j| j.progress.frames.load(Relaxed) as f64 / j.total as f64)
    }

    pub fn cancel(&self) {
        if let Some(job) = &self.job {
            job.progress.cancel.store(true, Relaxed);
        }
    }

    pub fn collect(&mut self) {
        if !self.job.as_ref().is_some_and(|j| j.task.is_finished()) {
            return;
        }
        let job = self.job.take().unwrap();
        match job.task.join() {
            Ok(Ok(receipt)) => {
                self.delivered = Some(job.selection);
                self.revision += 1;
                self.saved.push_front(receipt);
                self.saved.truncate(64);
            }
            Ok(Err(e)) => self.error = Some(format!("{e:#}")),
            Err(_) => self.error = Some("The video writer stopped unexpectedly.".into()),
        }
    }

    pub fn quick(&mut self, clip: Arc<Clip>, folder: &Path) -> Result<()> {
        let mut now = Default::default();
        unsafe { GetLocalTime(&mut now) };
        let name = format!(
            "Replay-{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}.avi",
            now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond, now.wMilliseconds,
        );
        let range = 0..clip.len();
        self.start(clip, range, folder.join(name))
    }

    pub fn start(&mut self, clip: Arc<Clip>, range: Range<usize>, path: PathBuf) -> Result<()> {
        self.collect();
        ensure!(self.job.is_none(), "Wait for the current save to finish.");
        ensure!(
            !range.is_empty() && range.end <= clip.len(),
            "Select a nonempty range."
        );
        let progress = Arc::new(avi::Progress::default());
        let shared = progress.clone();
        let total = range.len();
        let selection = (Arc::downgrade(&clip), range.clone());
        let task = thread::Builder::new()
            .name("Save Replay AVI".into())
            .spawn(move || {
                local(path.parent().context("Choose an output folder.")?)?;
                avi::save(&clip, range, &path, &shared)
                    .with_context(|| format!("Cannot save {}", path.display()))?;
                let bytes = path.metadata().map_or(0, |m| m.len());
                Ok(Receipt {
                    path,
                    seconds: clip.seconds(total),
                    frames: total,
                    bytes,
                })
            })?;
        self.job = Some(Job {
            task,
            progress,
            total,
            selection,
        });
        Ok(())
    }
}
