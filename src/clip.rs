use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

pub const CAPACITY: usize = 256 * 1024 * 1024;
pub const MAX_JPEG: usize = 8 * 1024 * 1024;
pub type Jpeg = Arc<[u8]>;

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub enum Size {
    Small,
    #[default]
    Hd,
    Full,
}

impl Size {
    pub fn canvas(self, [w, h]: [usize; 2]) -> [usize; 2] {
        let (long, short) = match self {
            Self::Small => (854, 480),
            Self::Hd => (1280, 720),
            Self::Full => (1920, 1080),
        };
        let scale = (long as f64 / w.max(h) as f64)
            .min(short as f64 / w.min(h) as f64)
            .min(1.);
        [w, h].map(|v| ((v as f64 * scale).floor() as usize & !1).max(2))
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub seconds: usize,
    pub fps: usize,
    pub size: Size,
    pub quality: u8,
    pub cursor: bool,
    pub folder: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            seconds: 30,
            fps: 24,
            size: Size::Hd,
            quality: 80,
            cursor: true,
            folder: None,
        }
    }
}

impl Settings {
    pub fn valid(&self) -> bool {
        matches!(self.seconds, 30 | 60)
            && matches!(self.fps, 15 | 24 | 30)
            && (55..=95).contains(&self.quality)
            && self.folder.as_ref().is_none_or(|p| p.is_absolute())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Video {
    pub size: [usize; 2],
    pub fps: usize,
}

pub struct Clip {
    pub video: Video,
    frames: Frames,
}

enum Frames {
    Memory(Vec<Jpeg>),
    Disk {
        file: Mutex<File>,
        entries: Vec<(u64, usize)>,
    },
}

impl Clip {
    pub fn indexed(video: Video, file: File, entries: Vec<(u64, usize)>) -> Self {
        Self {
            video,
            frames: Frames::Disk {
                file: Mutex::new(file),
                entries,
            },
        }
    }

    pub fn len(&self) -> usize {
        match &self.frames {
            Frames::Memory(v) => v.len(),
            Frames::Disk { entries, .. } => entries.len(),
        }
    }

    pub fn seconds(&self, frame: usize) -> f64 {
        frame as f64 / self.video.fps as f64
    }

    pub fn length(&self, index: usize) -> usize {
        match &self.frames {
            Frames::Memory(v) => v[index].len(),
            Frames::Disk { entries, .. } => entries[index].1,
        }
    }

    pub fn jpeg(&self, index: usize) -> Result<Jpeg> {
        ensure!(index < self.len(), "This frame is outside the clip.");
        match &self.frames {
            Frames::Memory(v) => Ok(v[index].clone()),
            Frames::Disk { file, entries } => {
                let (offset, size) = entries[index];
                let mut file = file.lock().unwrap_or_else(|e| e.into_inner());
                let mut data = vec![0; size];
                file.seek(SeekFrom::Start(offset))?;
                file.read_exact(&mut data).context("Clip is incomplete")?;
                ensure!(
                    data.starts_with(&[0xff, 0xd8]) && data.ends_with(&[0xff, 0xd9]),
                    "Damaged JPEG at frame {}",
                    index + 1
                );
                Ok(data.into())
            }
        }
    }
}

struct Sample {
    tick: u64,
    jpeg: Jpeg,
}

pub struct Ring {
    video: Video,
    span: u64,
    samples: VecDeque<Sample>,
    budget: usize,
    pub bytes: usize,
    pub shortened: bool,
}

impl Ring {
    pub fn new(video: Video, seconds: usize) -> Self {
        Self {
            video,
            span: (seconds * video.fps) as u64,
            samples: VecDeque::new(),
            budget: CAPACITY,
            bytes: 0,
            shortened: false,
        }
    }

    // Use elapsed time, never the number of callbacks. Missing samples hold the
    // previous picture and do not speed up playback on slower machines.
    fn tick(&self, time: Duration) -> u64 {
        (time.as_nanos() * self.video.fps as u128 / 1_000_000_000) as u64
    }

    pub fn push(&mut self, at: Duration, jpeg: Option<Jpeg>) {
        let tick = self.tick(at);
        while let Some(first) = self.samples.front()
            && tick >= first.tick + self.span
        {
            self.evict();
        }
        let Some(jpeg) = jpeg.or_else(|| self.samples.back().map(|s| s.jpeg.clone())) else {
            return;
        };
        if let Some(last) = self.samples.back() {
            if tick < last.tick {
                return;
            }
            if last.tick == tick {
                let old = self.samples.pop_back().unwrap();
                if self
                    .samples
                    .back()
                    .is_none_or(|s| !Arc::ptr_eq(&s.jpeg, &old.jpeg))
                {
                    self.bytes -= old.jpeg.len();
                }
            }
        }
        if self
            .samples
            .back()
            .is_none_or(|s| !Arc::ptr_eq(&s.jpeg, &jpeg))
        {
            self.bytes += jpeg.len();
        }
        self.samples.push_back(Sample { tick, jpeg });
        while self.bytes > self.budget {
            self.shortened = true;
            self.evict();
        }
        if self.frames() == self.span as usize {
            self.shortened = false;
        }
    }

    fn evict(&mut self) {
        let old = self.samples.pop_front().unwrap();
        if self
            .samples
            .front()
            .is_none_or(|s| !Arc::ptr_eq(&s.jpeg, &old.jpeg))
        {
            self.bytes -= old.jpeg.len();
        }
    }

    pub fn frames(&self) -> usize {
        match (self.samples.front(), self.samples.back()) {
            (Some(first), Some(last)) => (last.tick - first.tick + 1) as usize,
            _ => 0,
        }
    }

    pub fn clip(&self) -> Option<Arc<Clip>> {
        let start = self.samples.front()?.tick;
        let mut frames = Vec::with_capacity(self.frames());
        for s in &self.samples {
            if let Some(previous) = frames.last().cloned() {
                frames.resize((s.tick - start) as usize, previous);
            }
            frames.push(s.jpeg.clone());
        }
        Some(Arc::new(Clip {
            video: self.video,
            frames: Frames::Memory(frames),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_not_callbacks_bound_the_buffer_and_reconstruct_holds() {
        for seconds in [30, 60] {
            let mut ring = Ring::new(
                Video {
                    size: [16, 16],
                    fps: 15,
                },
                seconds,
            );
            ring.push(Duration::ZERO, Some(Arc::from([1])));
            ring.push(Duration::from_millis(20), Some(Arc::from([2])));
            ring.push(Duration::from_millis(1000), Some(Arc::from([3])));
            let saved = ring.clip().unwrap();
            assert_eq!(saved.len(), 16);
            assert_eq!(&*saved.jpeg(14).unwrap(), &[2]);
            assert_eq!(&*saved.jpeg(15).unwrap(), &[3]);
            ring.push(Duration::from_secs(seconds as u64), Some(Arc::from([4])));
            let now = ring.clip().unwrap();
            assert_eq!(now.len(), (seconds - 1) * 15 + 1);
            assert_eq!(&*now.jpeg(0).unwrap(), &[3]);
            ring.push(Duration::from_secs(seconds as u64 * 3), None);
            assert_eq!(ring.bytes, 0);
            assert!(ring.clip().is_none());
            assert_eq!(&*saved.jpeg(0).unwrap(), &[2]);
        }
    }

    #[test]
    fn memory_pressure_trims_old_images_but_not_shared_static_samples() {
        let mut ring = Ring::new(
            Video {
                size: [16, 16],
                fps: 30,
            },
            30,
        );
        ring.budget = 7;
        ring.push(Duration::ZERO, Some(Arc::from([1; 4])));
        for ms in 1..=200 {
            ring.push(Duration::from_millis(ms * 50), None);
        }
        assert_eq!(ring.bytes, 4);
        assert_eq!(ring.frames(), 301);
        ring.push(Duration::from_secs(11), Some(Arc::from([2; 4])));
        assert!(ring.shortened);
        assert_eq!(ring.bytes, 4);
        assert_eq!(ring.frames(), 1);
    }
}
