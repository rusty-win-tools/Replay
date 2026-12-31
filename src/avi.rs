use crate::{
    clip::{Clip, MAX_JPEG, Video},
    pixels,
};
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
};

#[derive(Default)]
pub struct Progress {
    pub cancel: AtomicBool,
    pub frames: AtomicUsize,
}

impl Progress {
    fn check(&self) -> Result<()> {
        ensure!(!self.cancel.load(Relaxed), "Export cancelled.");
        Ok(())
    }
}

const HEADER: usize = 224;
const MAX_SIZE: u64 = 2 * 1024 * 1024 * 1024;

fn tag(name: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*name)
}

fn words(out: &mut impl Write, values: &[u32]) -> std::io::Result<()> {
    for value in values {
        out.write_all(&value.to_le_bytes())?;
    }
    Ok(())
}

// One indexed, intra-frame MJPEG stream. Offsets in idx1 refer to the
// beginning of the 'movi' FourCC, not the beginning of the RIFF file.
fn header(out: &mut impl Write, video: Video, count: u32, movi: u32, max: u32) -> Result<()> {
    let [w, h] = video.size.map(|v| v as u32);
    let fps = video.fps as u32;
    let riff = HEADER as u32 - 4 + movi + count * 16;
    words(
        out,
        &[
            tag(b"RIFF"),
            riff,
            tag(b"AVI "),
            tag(b"LIST"),
            192,
            tag(b"hdrl"),
        ],
    )?;
    words(
        out,
        &[
            tag(b"avih"),
            56,
            1_000_000 / fps,
            max * fps,
            0,
            0x10,
            count,
            0,
            1,
            max,
            w,
            h,
            0,
            0,
            0,
            0,
        ],
    )?;
    words(out, &[tag(b"LIST"), 116, tag(b"strl")])?;
    words(
        out,
        &[
            tag(b"strh"),
            56,
            tag(b"vids"),
            tag(b"MJPG"),
            0,
            0,
            0,
            1,
            fps,
            0,
            count,
            max,
            u32::MAX,
            0,
            0,
            w | (h << 16),
        ],
    )?;
    words(
        out,
        &[
            tag(b"strf"),
            40,
            40,
            w,
            h,
            1 | (24 << 16),
            tag(b"MJPG"),
            w * h * 3,
            0,
            0,
            0,
            0,
        ],
    )?;
    words(out, &[tag(b"LIST"), movi, tag(b"movi")])?;
    Ok(())
}

pub fn save(clip: &Clip, trim: Range<usize>, path: &Path, progress: &Progress) -> Result<()> {
    ensure!(
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("avi")),
        "Choose a file ending in .avi."
    );
    ensure!(
        !trim.is_empty() && trim.end <= clip.len(),
        "Choose a non-empty trim range."
    );
    ensure!(
        !path.try_exists()?,
        "That file already exists. Choose a new name."
    );
    progress.check()?;
    let count = trim.len() as u32;
    let mut movi = 4_u64;
    let mut max = 0;
    let mut index = Vec::with_capacity(trim.len());
    for i in trim.clone() {
        let n = clip.length(i) as u32;
        index.push([tag(b"00dc"), 0x10, movi as u32, n]);
        max = max.max(n);
        movi += u64::from(8 + n + (n & 1));
        ensure!(
            movi + HEADER as u64 + 4 + u64::from(count) * 16 < MAX_SIZE,
            "AVI would exceed 2 GiB. Shorten this selection or use a smaller size next time."
        );
    }
    let mut pending = tempfile::Builder::new()
        .prefix(".replay-")
        .tempfile_in(path.parent().context("Choose a destination folder")?)
        .context("Cannot create a new file here. Check folder permissions")?;
    {
        let mut out = BufWriter::with_capacity(256 * 1024, pending.as_file_mut());
        header(&mut out, clip.video, count, movi as u32, max)?;
        for (n, i) in trim.enumerate() {
            progress.check()?;
            let jpeg = clip.jpeg(i)?;
            words(&mut out, &[tag(b"00dc"), jpeg.len() as u32])?;
            out.write_all(&jpeg)?;
            if jpeg.len() % 2 == 1 {
                out.write_all(&[0])?;
            }
            progress.frames.store(n + 1, Relaxed);
        }
        words(&mut out, &[tag(b"idx1"), count * 16])?;
        for entry in index {
            words(&mut out, &entry)?;
        }
        out.flush()?;
        out.get_ref().sync_all()?;
    }
    progress.check()?;
    pending
        .persist_noclobber(path)
        .context("Could not publish the video. Choose a new name or folder")?;
    Ok(())
}

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

pub fn open(path: &Path) -> Result<Arc<Clip>> {
    let mut file = File::open(path).context("Cannot open this file")?;
    let len = file.metadata()?.len();
    ensure!(
        (HEADER as u64..MAX_SIZE).contains(&len),
        "Invalid or oversized AVI file."
    );
    let mut header = [0; HEADER];
    file.read_exact(&mut header)?;
    let get = |at| word(&header, at) as usize;
    let count = get(48);
    let fps = get(132);
    let size = [get(64), get(68)];
    let index = 220 + get(216);
    ensure!(
        &header[0..4] == b"RIFF"
            && &header[8..12] == b"AVI "
            && &header[108..116] == b"vidsMJPG"
            && &header[220..224] == b"movi"
            && get(4) + 8 == len as usize
            && get(56) == 1
            && get(128) == 1
            && matches!(fps, 15 | 24 | 30)
            && (1..=fps * 60).contains(&count)
            && size.iter().all(|s| (2..=1920).contains(s))
            && size[0] * size[1] <= 1920 * 1080
            && index + 8 + count * 16 == len as usize,
        "Open an indexed Motion JPEG AVI saved by Replay (up to 60 seconds)."
    );
    file.seek(SeekFrom::Start(index as u64))?;
    let mut table = vec![0; count * 16 + 8];
    file.read_exact(&mut table)?;
    ensure!(
        &table[0..4] == b"idx1" && word(&table, 4) as usize == count * 16,
        "Missing AVI seek index"
    );
    let mut entries = Vec::with_capacity(count);
    let mut offset = HEADER;
    for chunk in table[8..].as_chunks::<16>().0 {
        let n = word(chunk, 12) as usize;
        ensure!(
            &chunk[0..4] == b"00dc"
                && 220 + word(chunk, 8) as usize == offset
                && (4..=MAX_JPEG).contains(&n)
                && offset + 8 + n <= index,
            "Damaged AVI seek index."
        );
        entries.push(((offset + 8) as u64, n));
        offset += 8 + n + (n & 1);
    }
    ensure!(offset == index, "Incomplete AVI data.");
    let clip = Arc::new(Clip::indexed(Video { size, fps }, file, entries));
    pixels::decode(&clip.jpeg(0)?, size).context("Cannot decode the first picture")?;
    Ok(clip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{clip::Ring, pixels::Encoder, wgc::Apartment};
    use std::{fs, os::windows::ffi::OsStrExt, time::Duration};
    use windows::{Win32::Media::MediaFoundation::*, core::PCWSTR};

    fn movie() -> Result<Arc<Clip>> {
        let size = [160, 90];
        let mut ring = Ring::new(Video { size, fps: 15 }, 30);
        let encoder = Encoder::new()?;
        for (i, color) in [[255, 0, 0], [0, 255, 0], [0, 0, 255]]
            .into_iter()
            .enumerate()
        {
            let frame = encoder.encode(size, &color.repeat(size[0] * size[1]), 88)?;
            ring.push(Duration::from_millis(i as u64 * 200), Some(frame));
        }
        Ok(ring.clip().unwrap())
    }

    fn destination() -> Result<tempfile::TempPath> {
        let path = tempfile::Builder::new()
            .suffix(".avi")
            .tempfile_in(".")?
            .into_temp_path();
        fs::remove_file(&path)?;
        Ok(path)
    }

    #[test]
    fn trim_and_reopen_preserves_duration_color_and_original_bytes() -> Result<()> {
        let _apartment = Apartment::enter()?;
        let path = destination()?;
        let source = movie()?;
        save(&source, 3..7, &path, &Progress::default())?;
        let clip = open(&path)?;
        assert_eq!(clip.video, source.video);
        assert_eq!(clip.len(), 4);
        for i in 0..4 {
            assert_eq!(clip.jpeg(i)?, source.jpeg(i + 3)?);
        }
        assert!(pixels::decode(&clip.jpeg(0)?, clip.video.size)?[(10, 10)].g() > 245);
        assert!(pixels::decode(&clip.jpeg(3)?, clip.video.size)?[(10, 10)].r() > 245);
        let path2 = destination()?;
        save(&clip, 1..3, &path2, &Progress::default())?;
        assert_eq!(open(&path2)?.len(), 2);
        Ok(())
    }

    #[test]
    fn windows_media_foundation_reads_the_avi_as_video() -> Result<()> {
        struct Shutdown;
        impl Drop for Shutdown {
            fn drop(&mut self) {
                let _ = unsafe { MFShutdown() };
            }
        }
        let _apartment = Apartment::enter()?;
        let path = destination()?;
        let source = movie()?;
        save(&source, 0..source.len(), &path, &Progress::default())?;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)?;
            let _guard = Shutdown;
            let reader = MFCreateSourceReaderFromURL(PCWSTR(wide.as_ptr()), None)?;
            let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            let media = reader.GetCurrentMediaType(video)?;
            assert_eq!(media.GetGUID(&MF_MT_SUBTYPE)?, MFVideoFormat_MJPG);
            let mut seen = 0;
            for _ in 0..20 {
                let (mut flags, mut sample) = (0, None);
                reader.ReadSample(video, 0, None, Some(&mut flags), None, Some(&mut sample))?;
                if let Some(sample) = sample {
                    assert!(sample.GetTotalLength()? > 0);
                    seen += 1;
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
            }
            assert_eq!(seen, source.len());
        }
        Ok(())
    }

    #[test]
    fn cancellation_existing_files_and_corrupt_indices_are_safe() -> Result<()> {
        let _apartment = Apartment::enter()?;
        let path = destination()?;
        let source = movie()?;
        let progress = Progress::default();
        progress.cancel.store(true, Relaxed);
        assert!(save(&source, 0..1, &path, &progress).is_err());
        assert!(!path.exists());
        save(&source, 0..2, &path, &Progress::default())?;
        let mut data = fs::read(&path)?;
        assert!(save(&source, 0..7, &path, &Progress::default()).is_err());
        assert_eq!(fs::read(&path)?, data);
        *data.last_mut().unwrap() = 0xff;
        fs::write(&path, data)?;
        assert!(open(&path).is_err());
        Ok(())
    }
}
