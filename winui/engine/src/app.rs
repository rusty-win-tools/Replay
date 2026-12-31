#[path = "record.rs"]
mod record;
#[path = "writer.rs"]
mod writer;

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use record::Capture;
use rusty_replay_engine::{
    avi,
    clip::{Clip, Settings},
    pixels,
    source::{self, Source},
};
use serde_json::{Value, json};
use std::{
    fs, io,
    ops::Range,
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
    sync::Arc,
};
use windows_sys::Win32::{
    Storage::FileSystem::GetDriveTypeW, System::WindowsProgramming::DRIVE_REMOTE,
};

#[derive(Default)]
pub struct Engine {
    next_id: u64,
    windows: Vec<(u64, Source)>,
    selected: Option<(u64, Source)>,
    capture: Option<Capture>,
    take: Option<Arc<Clip>>,
    unsaved: bool,
    editor: Option<Editor>,
    stopped_editor: Option<Editor>,
    writer: writer::Shared,
    problem: Option<String>,
}

struct Editor {
    id: u64,
    label: String,
    clip: Arc<Clip>,
    trim: Range<usize>,
    exported: Option<Range<usize>>,
}

impl Editor {
    fn modified(&self) -> bool {
        self.trim != (0..self.clip.len()) && self.exported.as_ref() != Some(&self.trim)
    }

    fn state(&self) -> Value {
        // Replay AVI: 224-byte header, 8-byte index prefix, padded JPEG chunks + index entries.
        let bytes = self.trim.clone().fold(232_u64, |sum, index| {
            let size = self.clip.length(index) as u64;
            sum + size + (size & 1) + 24
        });
        json!({"id":self.id,"label":self.label,"count":self.clip.len(),
            "fps":self.clip.video.fps,"size":self.clip.video.size,
            "first":self.trim.start,"last":self.trim.end-1,"modified":self.modified(),
            "bytes":bytes})
    }

    fn mark(&mut self, request: &Value) -> Result<()> {
        let frame = index(request)?;
        ensure!(frame < self.clip.len(), "Choose a frame in this video.");
        match request["side"].as_str() {
            Some("in") => {
                self.trim.start = frame;
                self.trim.end = self.trim.end.max(frame + 1);
            }
            Some("out") => {
                self.trim.end = frame + 1;
                self.trim.start = self.trim.start.min(frame);
            }
            Some("reset") => self.trim = 0..self.clip.len(),
            _ => bail!("Choose Mark in, Mark out or Reset."),
        }
        Ok(())
    }
}

fn index(request: &Value) -> Result<usize> {
    Ok(usize::try_from(
        request["index"].as_u64().context("Choose a frame.")?,
    )?)
}

fn local(path: &Path) -> Result<()> {
    ensure!(
        crate::store::local(path),
        "Choose a local drive, not a network or device path."
    );
    let root: Vec<u16> = path.to_string_lossy()[..3]
        .encode_utf16()
        .chain([0])
        .collect();
    ensure!(
        unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_REMOTE,
        "Choose a local drive."
    );
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        if matches!(component, Component::Normal(_)) {
            let attributes = fs::symlink_metadata(&current)?.file_attributes();
            ensure!(
                attributes & (0x400 | 0x1000 | 0x40000 | 0x400000) == 0,
                "Choose a local path without links or offline placeholders."
            );
        } else {
            ensure!(
                matches!(component, Component::RootDir | Component::Prefix(_)),
                "Use a full local path without parent components."
            );
        }
    }
    let resolved = fs::canonicalize(path).context("Cannot open the selected local path")?;
    ensure!(
        matches!(resolved.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_) | Prefix::Disk(_))),
        "Choose a location on a local drive."
    );
    Ok(())
}

fn input(request: &Value) -> Result<(PathBuf, Arc<Clip>)> {
    let path = if let Some(paths) = request.get("paths") {
        let list = paths.as_array().context("Choose one Replay AVI file.")?;
        ensure!(
            list.len() == 1,
            "Open exactly one indexed Replay AVI at a time."
        );
        list[0].as_str()
    } else {
        request["path"].as_str()
    };
    let path = PathBuf::from(path.context("Choose a Replay AVI.")?);
    ensure!(
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("avi")),
        "Choose an indexed AVI saved by Replay."
    );
    local(&path)?;
    let metadata = path.metadata()?;
    ensure!(
        metadata.is_file() && (224..2 * 1024_u64.pow(3)).contains(&metadata.len()),
        "Choose an indexed Replay AVI file smaller than 2 GiB."
    );
    let clip = avi::open(&path)?;
    Ok((path, clip))
}

fn folder(request: &Value) -> Result<&Path> {
    let path = Path::new(request["folder"].as_str().context("Choose a folder.")?);
    local(path)?;
    ensure!(path.is_dir(), "Choose an existing local folder.");
    Ok(path)
}

fn destination(request: &Value) -> Result<PathBuf> {
    let folder = folder(request)?;
    let name = request["name"].as_str().unwrap_or_default().trim();
    let stem = if name.to_ascii_lowercase().ends_with(".avi") {
        &name[..name.len() - 4]
    } else {
        name
    };
    ensure!(
        !stem.is_empty()
            && !matches!(
                stem.split('.')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_uppercase()
                    .as_str(),
                "CON"
                    | "PRN"
                    | "AUX"
                    | "NUL"
                    | "COM1"
                    | "COM2"
                    | "COM3"
                    | "COM4"
                    | "COM5"
                    | "COM6"
                    | "COM7"
                    | "COM8"
                    | "COM9"
                    | "LPT1"
                    | "LPT2"
                    | "LPT3"
                    | "LPT4"
                    | "LPT5"
                    | "LPT6"
                    | "LPT7"
                    | "LPT8"
                    | "LPT9"
            )
            && stem.len() <= 180
            && !stem.ends_with([' ', '.'])
            && !stem.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
            && !stem.chars().any(char::is_control),
        "Enter a new file name, not a path."
    );
    let path = folder.join(format!("{stem}.avi"));
    ensure!(
        !path.try_exists()?,
        "That file already exists. Choose a new name."
    );
    Ok(path)
}

fn settings(request: &Value) -> Result<Settings> {
    let prefs: Settings = serde_json::from_value(request["settings"].clone())?;
    ensure!(
        prefs.valid(),
        "Choose valid capture settings and JPEG quality from 55 to 95."
    );
    if let Some(folder) = &prefs.folder {
        local(folder)?;
        ensure!(folder.is_dir(), "Choose an existing save folder.");
    }
    Ok(prefs)
}

fn preferences() -> Result<Value> {
    let dir = crate::data_dir()?;
    let mut warning = None;
    let prefs = match fs::read(dir.join("settings.json")) {
        Ok(bytes) => serde_json::from_slice::<Settings>(&bytes)
            .ok()
            .filter(|p| p.valid() && p.folder.as_deref().is_none_or(crate::store::local))
            .unwrap_or_else(|| {
                warning =
                    Some("Capture settings were invalid. Review the defaults before starting.");
                Settings::default()
            }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Settings::default(),
        Err(e) => return Err(e.into()),
    };
    Ok(json!({"settings":prefs,"defaultFolder":dir.join("Clips"),"warning":warning}))
}

fn persist(prefs: &Settings) -> Result<()> {
    crate::store::save(
        &crate::data_dir()?.join("settings.json"),
        serde_json::to_vec(prefs)?,
    )
    .context("Cannot save capture settings")
}

fn window((id, source): &(u64, Source)) -> Value {
    json!({"id":id,"title":source.title,"app":source.app,"pid":source.pid()})
}

impl Engine {
    fn confirm_replace(&self, request: &Value) -> Result<()> {
        ensure!(
            self.reviewing_take()
                || self.editor.as_ref().is_none_or(|e| !e.modified())
                || request["replace"] == true,
            "Export the current selection or confirm replacing its unsaved marks."
        );
        Ok(())
    }

    fn edit(&mut self, clip: Arc<Clip>, label: String) {
        if self.reviewing_take() {
            self.stopped_editor = self.editor.take();
        }
        self.next_id += 1;
        self.editor = Some(Editor {
            id: self.next_id,
            label,
            trim: 0..clip.len(),
            exported: None,
            clip,
        });
    }

    fn reviewing_take(&self) -> bool {
        self.take
            .as_ref()
            .zip(self.editor.as_ref())
            .is_some_and(|(t, e)| Arc::ptr_eq(t, &e.clip))
    }

    fn stop(&mut self, keep: bool) {
        let Some(mut recording) = self.capture.take() else {
            return;
        };
        if let Err(error) = recording.stop() {
            self.problem = Some(format!("{error:#}"));
            self.selected = None;
        }
        if keep && let Some(clip) = recording.snapshot() {
            self.unsaved = true;
            self.take = Some(clip.clone());
            self.edit(clip, "Stopped take".into());
        }
    }

    fn status(&mut self, request: &Value) -> Value {
        if self.capture.as_ref().is_some_and(Capture::finished) {
            self.stop(true);
        }
        let live = self.capture.as_ref().map(|capture| {
            capture.report(
                request["picture"] == true,
                request["serial"].as_u64().unwrap_or(0),
            )
        });
        let mut writer = self.writer.lock().unwrap();
        writer.collect();
        if let Some((saved, range)) = writer.delivered.take()
            && let Some(saved) = saved.upgrade()
        {
            if range.len() == saved.len()
                && self
                    .take
                    .as_ref()
                    .is_some_and(|take| Arc::ptr_eq(take, &saved))
            {
                self.unsaved = false;
            }
            for editor in [&mut self.editor, &mut self.stopped_editor]
                .into_iter()
                .flatten()
            {
                if Arc::ptr_eq(&editor.clip, &saved) {
                    editor.exported = Some(range.clone());
                }
            }
        }
        let issues: Vec<_> = [self.problem.take(), writer.error.take()]
            .into_iter()
            .flatten()
            .collect();
        json!({
            "selected":self.selected.as_ref().map(window),"recording":self.capture.is_some(),"live":live,
            "take":self.take.is_some(),"unsaved":self.unsaved,"reviewing":self.reviewing_take(),
            "takeSeconds":self.take.as_ref().map_or(0.,|take| take.seconds(take.len())),
            "markedTake":self.stopped_editor.as_ref().is_some_and(Editor::modified),
            "editor":self.editor.as_ref().map(Editor::state),"saving":writer.progress(),
            "revision":writer.revision,"recent":writer.saved.front(),"problem":issues.join("\n")
        })
    }

    fn idle(&self) -> Result<()> {
        ensure!(self.capture.is_none(), "Stop capture first.");
        Ok(())
    }

    fn editable(&mut self, request: &Value) -> Result<&mut Editor> {
        self.idle()?;
        let editor = self
            .editor
            .as_mut()
            .context("Open a Replay AVI or review a stopped take.")?;
        ensure!(
            request["id"] == editor.id,
            "The current video changed. Try again."
        );
        Ok(editor)
    }

    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        match request["op"].as_str() {
            Some("preferences") => return preferences(),
            Some("check_folder") => return Ok(json!(folder(request)?)),
            Some("configure") => {
                self.idle()?;
                persist(&settings(request)?)?;
            }
            Some("windows") => {
                self.idle()?;
                let pid =
                    u32::try_from(request["host"].as_u64().context("Missing window owner.")?)?;
                self.windows = source::windows(pid)?
                    .into_iter()
                    .map(|source| {
                        self.next_id += 1;
                        (self.next_id, source)
                    })
                    .collect();
                return Ok(Value::Array(self.windows.iter().map(window).collect()));
            }
            Some("dismiss") => self.windows.clear(),
            Some("choose") => {
                self.idle()?;
                let (id, source) = self
                    .windows
                    .iter()
                    .find(|(id, _)| request["id"] == *id)
                    .context("Choose a window from the current list.")?;
                source.before_start()?;
                self.selected = Some((*id, source.clone()));
                self.windows.clear();
            }
            Some("forget") => {
                self.idle()?;
                self.selected = None;
                self.windows.clear();
            }
            Some("start") => {
                self.idle()?;
                ensure!(
                    request["confirmed"] == true,
                    "Confirm recording the chosen application window first."
                );
                self.confirm_replace(request)?;
                ensure!(
                    self.take.is_none(),
                    "Review and discard the stopped take before starting again."
                );
                let (id, source) = self.selected.clone().context("Choose a window first.")?;
                ensure!(
                    request["id"] == id,
                    "The selected window changed. Confirm it again."
                );
                source.before_start()?;
                let prefs = settings(request)?;
                let folder = match &prefs.folder {
                    Some(folder) => folder.clone(),
                    None => {
                        let path = crate::data_dir()?.join("Clips");
                        fs::create_dir_all(&path)?;
                        local(&path)?;
                        path
                    }
                };
                source.before_start()?;
                persist(&prefs)?;
                self.capture = Some(Capture::start(source, prefs, folder, self.writer.clone())?);
            }
            Some("quick") => {
                let recording = self.capture.as_ref().context("Start capture first.")?;
                let clip = recording
                    .snapshot()
                    .context("Waiting for the first frame. Try again.")?;
                self.writer.lock().unwrap().quick(clip, &recording.folder)?;
            }
            Some("stop") => self.stop(true),
            Some("review") => {
                self.idle()?;
                if !self.reviewing_take() {
                    self.confirm_replace(request)?;
                    let take = self.take.clone().context("There is no stopped take.")?;
                    if let Some(mut editor) = self.stopped_editor.take() {
                        self.next_id += 1;
                        editor.id = self.next_id;
                        self.editor = Some(editor);
                    } else {
                        self.edit(take, "Stopped take".into());
                    }
                }
            }
            Some("discard") => {
                ensure!(
                    request["confirmed"] == true,
                    "Confirm before discarding the stopped take."
                );
                ensure!(
                    self.writer.lock().unwrap().progress().is_none(),
                    "Finish or cancel the save first."
                );
                self.stop(false);
                if self.reviewing_take() {
                    self.editor = None;
                }
                self.stopped_editor = None;
                self.take = None;
                self.unsaved = false;
            }
            Some(op @ ("review_input" | "open")) => {
                self.idle()?;
                let (path, clip) = input(request)?;
                if op == "review_input" {
                    return Ok(
                        json!({"path":path,"frames":clip.len(),"fps":clip.video.fps,"size":clip.video.size}),
                    );
                }
                self.confirm_replace(request)?;
                self.edit(
                    clip,
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            Some("mark") => self.editable(request)?.mark(request)?,
            Some("frame") => {
                let clip = &self.editable(request)?.clip;
                let jpeg = clip.jpeg(index(request)?)?;
                pixels::check_picture(&jpeg, clip.video.size)?;
                return Ok(Value::String(STANDARD.encode(&*jpeg)));
            }
            Some("export") => {
                let editor = self.editable(request)?;
                let (clip, range) = (editor.clip.clone(), editor.trim.clone());
                let path = destination(request)?;
                self.writer.lock().unwrap().start(clip, range, path)?;
            }
            Some("cancel") => self.writer.lock().unwrap().cancel(),
            Some("saved") => return Ok(json!(self.writer.lock().unwrap().saved)),
            Some("locate") => {
                let file = Path::new(
                    request["path"]
                        .as_str()
                        .context("Select a saved clip first.")?,
                );
                ensure!(
                    self.writer
                        .lock()
                        .unwrap()
                        .saved
                        .iter()
                        .any(|s| s.path == file),
                    "Select a saved clip from this session."
                );
                local(file)?;
                ensure!(file.is_file(), "The saved clip was moved or removed.");
                return Ok(json!(file));
            }
            Some("status") => {}
            _ => bail!("Unknown Replay operation."),
        }
        Ok(self.status(request))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_replay_engine::{
        clip::{Ring, Video},
        pixels::Encoder,
        wgc::Apartment,
    };
    use std::{
        thread,
        time::{Duration, Instant},
    };

    fn synthetic_take() -> Result<Engine> {
        let _apartment = Apartment::enter()?;
        let encoder = Encoder::new()?;
        let size = [80, 48];
        let mut ring = Ring::new(Video { size, fps: 15 }, 30);
        for (n, color) in [[0, 0, 255], [0, 255, 0], [255, 0, 0]].iter().enumerate() {
            let jpeg = encoder.encode(size, &color.repeat(80 * 48), 85)?;
            ring.push(Duration::from_millis(n as u64 * 200), Some(jpeg));
        }
        Ok(Engine {
            take: ring.clip(),
            unsaved: true,
            ..Default::default()
        })
    }

    fn finish(engine: &mut Engine) -> Result<Value> {
        let limit = Instant::now() + Duration::from_secs(10);
        loop {
            let state = engine.handle(&json!({"op":"status"}))?;
            ensure!(state["problem"] == "", "{}", state["problem"]);
            if state["saving"].is_null() {
                return Ok(state);
            }
            ensure!(Instant::now() < limit, "Writer timed out");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn inclusive_marks_export_original_jpegs_and_preserve_unsaved_take() -> Result<()> {
        let folder = tempfile::tempdir_in(std::env::current_dir()?)?;
        let mut engine = synthetic_take()?;
        let state = engine.handle(&json!({"op":"review"}))?;
        let id = &state["editor"]["id"];
        assert_eq!(state["editor"]["count"], 7);
        engine.handle(&json!({"op":"mark","side":"in","index":3,"id":id}))?;
        engine.handle(&json!({"op":"mark","side":"out","index":5,"id":id}))?;
        let picture = engine.handle(&json!({"op":"frame","index":3,"id":id}))?;
        let request = json!({"op":"export","id":id,"folder":folder.path(),"name":"Keep"});
        engine.handle(&request)?;
        let saved = finish(&mut engine)?;
        assert_eq!(saved["unsaved"], true);
        assert_eq!(saved["editor"]["modified"], false);
        assert_eq!(saved["editor"]["bytes"], saved["recent"]["bytes"]);
        assert!(engine.handle(&request).is_err());
        let state = engine.handle(&json!({"op":"open","path":folder.path().join("Keep.avi")}))?;
        assert_eq!(state["editor"]["count"], 3);
        assert_eq!(
            engine.handle(&json!({"op":"frame","index":0,"id":state["editor"]["id"]}))?,
            picture
        );
        assert!(
            engine
                .handle(&json!({"op":"frame","index":0,"id":id}))
                .is_err()
        );
        let state = engine.handle(&json!({"op":"review"}))?;
        assert_eq!(state["editor"]["first"], 3);
        assert_eq!(state["editor"]["last"], 5);
        engine.handle(&json!({"op":"mark","id":state["editor"]["id"],"side":"reset","index":0}))?;
        engine.handle(&json!({"op":"export","id":state["editor"]["id"],"folder":folder.path(),"name":"All.avi"}))?;
        assert_eq!(finish(&mut engine)?["unsaved"], false);
        assert_eq!(engine.handle(&json!({"op":"saved"}))?[0]["frames"], 7);
        Ok(())
    }

    #[test]
    fn reviewed_avi_intake_is_atomic_and_keeps_stopped_marks() -> Result<()> {
        let dir = tempfile::tempdir_in(std::env::current_dir()?)?;
        let good = dir.path().join("Local.avi");
        let bad = dir.path().join("Damaged.avi");
        fs::write(&bad, [0; 512])?;
        let mut app = synthetic_take()?;
        let clip = app.take.clone().unwrap();
        avi::save(&clip, 0..clip.len(), &good, &avi::Progress::default())?;
        let id = app.handle(&json!({"op":"review"}))?["editor"]["id"].clone();
        let marked = app.handle(&json!({"op":"mark","id":id,"side":"in","index":4}))?;
        for paths in [
            json!([]),
            json!([good, bad]),
            json!([good, good]),
            json!([bad]),
            json!([dir.path()]),
            json!([r"\\server\other.avi"]),
        ] {
            assert!(
                app.handle(&json!({"op":"review_input","paths":paths}))
                    .is_err()
            );
        }
        let planned = app.handle(&json!({"op":"review_input","paths":[good]}))?;
        assert_eq!(planned["frames"], 7);
        assert_eq!(marked, app.handle(&json!({"op":"status"}))?);
        let opened = app.handle(&json!({"op":"open","paths":[good]}))?;
        assert_eq!(opened["markedTake"], true);
        let disk =
            app.handle(&json!({"op":"mark","id":opened["editor"]["id"],"side":"out","index":2}))?;
        assert!(app.handle(&json!({"op":"open","paths":[good]})).is_err());
        assert!(
            app.handle(&json!({"op":"open","paths":[bad],"replace":true}))
                .is_err()
        );
        assert!(app.handle(&json!({"op":"review"})).is_err());
        assert_eq!(disk, app.handle(&json!({"op":"status"}))?);
        let restored = app.handle(&json!({"op":"review","replace":true}))?;
        assert_eq!(restored["editor"]["first"], 4);
        assert_eq!(restored["recording"], false);
        assert_eq!(restored["unsaved"], true);
        Ok(())
    }

    #[test]
    fn rejects_implicit_capture_unconfirmed_loss_and_invalid_output() -> Result<()> {
        let mut engine = Engine::default();
        for request in [
            json!({"op":"start","hwnd":1}),
            json!({"op":"start","id":1,"confirmed":true}),
            json!({"op":"choose","id":1}),
            json!({"op":"open","path":r"\\server\clips\item.avi"}),
        ] {
            assert!(engine.handle(&request).is_err());
        }
        let mut engine = synthetic_take()?;
        let state = engine.handle(&json!({"op":"review"}))?;
        let id = &state["editor"]["id"];
        assert!(engine.handle(&json!({"op":"discard"})).is_err());
        assert!(
            engine
                .handle(&json!({"op":"mark","index":7,"side":"out","id":id}))
                .is_err()
        );
        assert!(engine.handle(&json!({"op":"export","folder":std::env::current_dir()?,"name":r"..\elsewhere","id":id})).is_err());
        assert!(
            engine
                .handle(
                    &json!({"op":"export","folder":std::env::current_dir()?,"name":"NUL","id":id})
                )
                .is_err()
        );
        let state = engine.handle(&json!({"op":"discard","confirmed":true}))?;
        assert_eq!(state["take"], false);
        assert!(state["editor"].is_null());
        Ok(())
    }
}
