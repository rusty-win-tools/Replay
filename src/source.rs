use anyhow::{Result, bail};
use pulse_ui::{Latest, Palette, egui, native};
use std::{io, sync::Arc, thread};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HWND},
    Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
    System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    UI::WindowsAndMessaging::*,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    pid: u32,
    tid: u32,
    started: u64,
}

impl Identity {
    fn get(hwnd: HWND) -> Option<Self> {
        unsafe {
            let mut pid = 0;
            let tid = GetWindowThreadProcessId(hwnd, &mut pid);
            if tid == 0 || pid == std::process::id() {
                return None;
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return None;
            }
            let mut times = [FILETIME::default(); 4];
            let ok = GetProcessTimes(
                process,
                &mut times[0],
                &mut times[1],
                &mut times[2],
                &mut times[3],
            );
            CloseHandle(process);
            (ok != 0).then_some(Self {
                pid,
                tid,
                started: (u64::from(times[0].dwHighDateTime) << 32)
                    | u64::from(times[0].dwLowDateTime),
            })
        }
    }
}

#[derive(Clone)]
pub struct Source {
    pub hwnd: isize,
    id: Identity,
    pub title: String,
    app: String,
}

fn visible(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&raw mut cloaked).cast(), 4);
        IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 && cloaked == 0
    }
}

impl Source {
    pub fn check(&self) -> Result<()> {
        let hwnd = self.hwnd as HWND;
        if Identity::get(hwnd).as_ref() != Some(&self.id) {
            bail!("The chosen window closed or changed. Choose it again.");
        }
        if !visible(hwnd) {
            bail!("The window is hidden or minimized. Restore it and start a new take.");
        }
        let mut affinity = 0;
        if unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity) } != 0 && affinity != WDA_NONE {
            bail!("That window disallows capture. Choose another window.");
        }
        Ok(())
    }

    fn identify(hwnd: HWND) -> Option<Self> {
        unsafe {
            if !visible(hwnd)
                || hwnd == GetShellWindow()
                || hwnd == GetDesktopWindow()
                || GetAncestor(hwnd, GA_ROOT) != hwnd
                || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0
            {
                return None;
            }
            let id = Identity::get(hwnd)?;
            let mut class = [0u16; 256];
            let n = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
            if matches!(
                String::from_utf16_lossy(&class[..n as usize]).as_str(),
                "" | "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return None;
            }
            let mut text = [0u16; 512];
            let n = GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32);
            let title = String::from_utf16_lossy(&text[..n as usize])
                .trim()
                .to_owned();
            if title.is_empty() {
                return None;
            }
            let app = native::executable(id.pid)
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "Application".into());
            let source = Self {
                hwnd: hwnd as isize,
                id,
                title,
                app,
            };
            source.check().ok()?;
            Some(source)
        }
    }
}

fn windows() -> io::Result<Vec<Source>> {
    unsafe extern "system" fn visit(hwnd: HWND, data: isize) -> i32 {
        if let Some(source) = Source::identify(hwnd) {
            // EnumWindows runs callbacks synchronously on this thread.
            unsafe { &mut *(data as *mut Vec<Source>) }.push(source);
        }
        1
    }
    let mut list = Vec::<Source>::new();
    if unsafe { EnumWindows(Some(visit), (&raw mut list) as isize) } == 0 {
        return Err(io::Error::last_os_error());
    }
    list.sort_by_cached_key(|s| (s.app.to_lowercase(), s.title.to_lowercase()));
    Ok(list)
}

pub struct Picker {
    inbox: Arc<Latest<io::Result<Vec<Source>>>>,
    list: Option<io::Result<Vec<Source>>>,
    search: String,
}

impl Picker {
    pub fn new(ctx: &egui::Context) -> Self {
        let mut picker = Self {
            inbox: Latest::new(ctx),
            list: None,
            search: String::new(),
        };
        picker.refresh();
        picker
    }

    fn refresh(&mut self) {
        self.list = None;
        let to = self.inbox.clone();
        if let Err(e) = thread::Builder::new()
            .name("Window picker".into())
            .spawn(move || to.post(windows()))
        {
            self.list = Some(Err(e));
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, t: Palette) -> (bool, Option<Source>) {
        if let Some(list) = self.inbox.take() {
            self.list = Some(list);
        }
        let mut chosen = None;
        let modal = egui::Modal::new("windows".into())
            .frame(pulse_ui::card(t))
            .show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 120.).min(630.));
                pulse_ui::header(ui, "Choose a window", |ui| {
                    if ui
                        .add_enabled(self.list.is_some(), egui::Button::new("Refresh"))
                        .clicked()
                    {
                        self.refresh();
                    }
                });
                ui.label(pulse_ui::small(
                    t,
                    "Restore minimized windows first. Choosing a window does not start capture.",
                ));
                pulse_ui::search(
                    ui,
                    &mut self.search,
                    "Filter title or app   Ctrl+F",
                    ui.available_width() - 22.,
                );
                match &self.list {
                    Some(Ok(windows)) => {
                        let mut filter = pulse_ui::TextFilter::new(&self.search);
                        let matches: Vec<_> = windows
                            .iter()
                            .filter(|s| filter.matches(&s.title) || filter.matches(&s.app))
                            .collect();
                        if matches.is_empty() {
                            ui.label("No matching windows. Restore the app and refresh.");
                        }
                        egui::ScrollArea::vertical()
                            .max_height((ctx.content_rect().height() - 285.).max(100.))
                            .show_rows(ui, 62., matches.len(), |ui, rows| {
                                for index in rows {
                                    let s = matches[index];
                                    let detail = format!(
                                        "{}   ·   PID {}   ·   {:X}",
                                        s.app, s.id.pid, s.hwnd
                                    );
                                    if pulse_ui::item(ui, t, &s.title, &detail, false).clicked() {
                                        chosen = Some(s.clone());
                                    }
                                }
                            });
                    }
                    Some(Err(e)) => {
                        ui.colored_label(t.danger, format!("Cannot list windows: {e}"));
                    }
                    None => {
                        ui.spinner();
                    }
                }
                ui.button("Cancel").clicked()
            });
        (
            modal.inner || modal.should_close() || chosen.is_some(),
            chosen,
        )
    }
}
