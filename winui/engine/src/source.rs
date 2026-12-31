use anyhow::{Result, ensure};
use std::{io, path::Path};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HWND},
    Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
    System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    },
    UI::WindowsAndMessaging::*,
};

#[derive(Clone, PartialEq)]
struct Identity {
    pid: u32,
    thread: u32,
    created: u64,
}

impl Identity {
    fn read(hwnd: HWND, name: Option<&mut String>) -> Option<Self> {
        unsafe {
            let mut pid = 0;
            let thread = GetWindowThreadProcessId(hwnd, &mut pid);
            if thread == 0 || pid == std::process::id() {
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
            if let Some(name) = name {
                let mut path = [0u16; 1024];
                let mut len = path.len() as u32;
                if QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len) != 0 {
                    let path = String::from_utf16_lossy(&path[..len as usize]);
                    if let Some(file) = Path::new(&path).file_name() {
                        *name = file.to_string_lossy().into_owned();
                    }
                }
            }
            CloseHandle(process);
            (ok != 0).then_some(Self {
                pid,
                thread,
                created: (u64::from(times[0].dwHighDateTime) << 32)
                    | u64::from(times[0].dwLowDateTime),
            })
        }
    }
}

#[derive(Clone)]
pub struct Source {
    pub hwnd: isize,
    pub app: String,
    pub title: String,
    identity: Identity,
}

fn title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n as usize])
        .trim()
        .to_owned()
}

impl Source {
    pub fn pid(&self) -> u32 {
        self.identity.pid
    }

    pub fn check(&self) -> Result<()> {
        let hwnd = self.hwnd as HWND;
        ensure!(
            Identity::read(hwnd, None).as_ref() == Some(&self.identity),
            "The selected window closed or changed. Choose it again."
        );
        unsafe {
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&raw mut cloaked).cast(), 4);
            ensure!(
                IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 && cloaked == 0,
                "The window is hidden or minimized. Restore it before recording."
            );
            let mut affinity = 0;
            ensure!(
                GetWindowDisplayAffinity(hwnd, &mut affinity) == 0 || affinity == WDA_NONE,
                "The selected window disallows capture."
            );
        }
        Ok(())
    }

    pub fn before_start(&self) -> Result<()> {
        self.check()?;
        ensure!(
            title(self.hwnd as HWND) == self.title,
            "The window title changed. Choose the window again to confirm the new content."
        );
        Ok(())
    }

    fn identify(hwnd: HWND, host: u32) -> Option<Self> {
        unsafe {
            if hwnd == GetDesktopWindow()
                || hwnd == GetShellWindow()
                || IsWindowVisible(hwnd) == 0
                || IsIconic(hwnd) != 0
                || GetAncestor(hwnd, GA_ROOT) != hwnd
                || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0
            {
                return None;
            }
            let mut class = [0u16; 256];
            let n = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
            if matches!(
                String::from_utf16_lossy(&class[..n as usize]).as_str(),
                "" | "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return None;
            }
        }
        let mut app = "Application".to_owned();
        let identity = Identity::read(hwnd, Some(&mut app))?;
        if identity.pid == host {
            return None;
        }
        let title = title(hwnd);
        if title.is_empty() {
            return None;
        }
        let source = Self {
            hwnd: hwnd as isize,
            title,
            app,
            identity,
        };
        source.check().ok()?;
        Some(source)
    }
}

pub fn windows(host: u32) -> io::Result<Vec<Source>> {
    struct Candidates {
        host: u32,
        list: Vec<Source>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, data: isize) -> i32 {
        // EnumWindows calls synchronously; no window handles come from the UI.
        let candidates = unsafe { &mut *(data as *mut Candidates) };
        if let Some(source) = Source::identify(hwnd, candidates.host) {
            candidates.list.push(source);
        }
        1
    }
    let mut candidates = Candidates { host, list: vec![] };
    if unsafe { EnumWindows(Some(visit), (&raw mut candidates) as isize) } == 0 {
        return Err(io::Error::last_os_error());
    }
    candidates
        .list
        .sort_by_cached_key(|s| (s.app.to_lowercase(), s.title.to_lowercase()));
    Ok(candidates.list)
}
