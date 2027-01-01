<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Replay: Save the last moments of a chosen window"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Replay</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Replay/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Replay/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Replay/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Replay/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#set-up-a-replay-buffer">Set up a replay buffer</a> &middot; <a href="#shortcuts">Shortcuts</a> &middot; <a href="#privacy">Privacy</a> &middot; <a href="#build">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Replay/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

Replay keeps the most recent 30 or 60 seconds of one Windows application in memory. Start it before a demonstration, save a highlight without interrupting the action, or stop and trim the last take. It produces silent, indexed Motion JPEG video that can be reviewed offline.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Replay/releases/latest/download/Replay-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Replay/releases/latest/download/Replay-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Replay/releases/latest/download/Replay-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Replay/releases/latest/download/Replay-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Replay** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Replay.exe`. Keep `rusty-replay-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Replay.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Replay-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Replay/releases/latest/download/SHA256SUMS.txt) from the same release.

## Set up a replay buffer

1. In **Buffer**, choose **Choose window**. Filter by application or title. Selecting a window does **not** start recording.
2. Choose the duration, maximum resolution, frame rate, JPEG quality and cursor preference. Try 720p at 24 fps first. A higher quality preserves more text detail but uses more memory and disk space. **Save folder** changes the destination for quick saves.
3. Select **Start capture**. Check the live preview, REC timer and memory meter. The taskbar title also indicates recording. Windows can draw its own capture border. Switch to the selected app to work; leave that window restored. Replay can be minimized.
4. Press **Ctrl+Alt+S** or click **Save clip** to save the available history and continue rolling. The first save can be shorter than the selected duration. Wait for each save to finish before requesting another.

## Review and trim

**Stop** ends capture and keeps the last take in memory, not on disk. **Discard buffer** clears it after confirmation. To review an earlier save, select it under **Saved clips**, use **Open AVI**, or drop a Replay AVI onto the window. **Show** locates a save in Explorer. The list is session-only; it does not scan your folders.

Drag across the timeline or step frame by frame. **Mark in** selects the first frame and **Mark out** includes the current frame. The highlighted range plays once or loops. **Reset** restores the complete clip. **Export cut** writes the selected range as a new `.avi` without recompressing it. Existing files are never replaced. Return to **Stopped take** if you opened another clip. Clear the take before starting another capture.

## Shortcuts

| Shortcut | Action |
| --- | --- |
| Ctrl+Alt+S | Global quick save, registered only while capturing |
| Ctrl+S | Save the rolling buffer in Replay, or export the cut in the idle editor |
| Esc | Stop capture and review in Replay |
| Ctrl+O / Ctrl+E | Open a Replay AVI / export selection in the editor |
| Space / Left / Right | Play or pause / step one frame |
| I / O / Home / End | Mark first / last frame, jump to first / last selected frame |
| Ctrl+1 / Ctrl+2 / Ctrl+3 | Buffer / editor / saved clips |
| Ctrl+F / Ctrl+B | Search in the window picker / toggle compact sidebar |

## Privacy

Replay uses Windows Graphics Capture for the explicitly selected window, not the whole desktop, microphone or system audio. It never starts a session on launch, silently switches to another target or uploads video. Everything appearing **inside** the selected window can be recorded, including newly opened documents and tabs. Separate windows and pop-ups may not be included. Stop before handling sensitive content.

The rolling history is compressed in RAM. Saves are staged beside the chosen file during writing. The default quick-save directory is `%LOCALAPPDATA%\Rusty\Replay.WinUI\Clips`; appearance, capture settings and the optional folder path stay under `%LOCALAPPDATA%\Rusty\Replay.WinUI`. No window title or capture selection is saved there. Selecting a network or synced destination can share your videos via that location.

## Limits and troubleshooting

- Use a current Windows 10 or 11 desktop (Windows Graphics Capture for individual windows requires Windows 10 version 1903 or later), Direct3D 11 and Windows Imaging Component. If cursor hiding is unavailable, enable **Include cursor**. If the picker is empty, restore your window, clear the filter and refresh.
- Hidden, minimized, closed or protected targets can stop recording. Review what was kept, then select a permitted window and start again. Protected or hardware-rendered content can also appear black. There is no desktop fallback.
- The limits are 854×480, 1280×720 or 1920×1080, transposed for portrait. The first window size fixes the canvas; resizing fits subsequent pictures inside it. Input is limited to 14 megapixels and 8192 pixels per side. Output is SDR, not HDR.
- The 256 MiB compressed history cap can shorten a busy take. GPU buffers, previews and an in-progress save use additional memory. If the live rate falls, reduce size or fps. Repeated frames preserve elapsed time; a static source may send no updates. If motion freezes unexpectedly, check the source or restart capture.
- If Windows reserves **Ctrl+Alt+S**, use **Save clip** or **Ctrl+S** in Replay. A failed save does not stop the rolling clock: stop promptly to keep the latest buffer, check free space and export under a new name.
- The editor accepts Replay’s own indexed AVI layout, not arbitrary videos. Motion JPEG files can be large; each AVI must be under 2 GiB. Shorten the selection if necessary. Use a Motion JPEG-capable player. Windows N may need the Media Feature Pack for system playback and the native interoperability test.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

To reuse inputs, drop them into the app first. **Attach last drop** adds up to
64 local paths to a draft. Saving records the paths in plain text, not the files
or unsaved changes. Review the list and use **Open inputs in this view** to send
it through the normal drop handler. Existing format and item limits still apply.
Removing a workset never removes source files.

From Hub or a shortcut, `Replay.exe --handoff "C:\Example\Highlights.avi"` uses the same import flow as a drop. Open one indexed AVI saved by Replay. This does not start recording.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Replay.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyReplay.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Replay.exe` in the build output. Keep `rusty-replay-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build

Use stable Rust with the MSVC toolchain, Visual Studio C++ build tools and the Windows SDK. Run `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings`. Tests exercise generated pixels, a synthetic D3D texture, timeline eviction, trimming and video reopening without capturing a real window.

For a native WinUI build, run `.\release.ps1 -Architecture x64` or `.\release.ps1 -Architecture arm64` with the corresponding Rust target and MSVC libraries installed. Run tests on the target architecture when cross-compiling.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
