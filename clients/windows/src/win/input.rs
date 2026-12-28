//! Input. Background mode: window messages posted to the bound target only
//! (the window under the point, or the target's focused window), checked
//! against the target's pid and start time; the pointer never moves.
//! Drive mode: SendInput records tagged with EVENT_TAG in dwExtraInfo,
//! refused while the user holds a modifier (keys the agent holds aside), kept
//! on the target's window in Private mode; what the agent holds is tracked
//! and released (`keys::drive`, `Input::release_all`).

use std::time::Duration;

use freefall_client_core::backend::Input;
use freefall_client_core::plan::{Held, PlannedEvent};
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEINPUT, MapVirtualKeyW, SendInput, VIRTUAL_KEY, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics, GetWindowThreadProcessId,
    PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WindowFromPoint,
};

use super::{monitor, probe};
use crate::background::{self, Msg};
use crate::keys::{self, EXTRA_INFO, Record};
use crate::winlist;

/// Holds what the agent holds down in drive mode, so the modifier guard
/// skips it and `release_all` lets go of it.
#[derive(Default)]
pub struct WinInput {
    doodle: super::doodle::Doodle,
    held: Held,
    /// The layout the keys in `held` went down with (public #1561).
    held_layout: keys::HeldLayout<HKL>,
    voice: std::sync::Mutex<Option<super::audio::ParakeetWorker>>,
    voice_stream: Option<super::audio::ParakeetWorker>,
    accepted_voice: u64,
}

impl Drop for WinInput {
    fn drop(&mut self) {
        if let Some(worker) = self.voice_stream.take() { super::audio::release(worker); }
    }
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("input: {what}: {e}")
}

/// The window is the bound instance's (same pid, same start time).
fn owned_by(h: HWND, target: TargetBinding) -> bool {
    !h.0.is_null() && probe::pid_of(h) == target.pid && probe::start_time(target.pid) == Some(target.start_time)
}

/// The target's control that takes keys: the thread's focus window; when
/// that is null (the app is in the background, so Windows reports no
/// focus), the caret's window, then the thread's active window, then the
/// topmost window. Each candidate must belong to the target.
fn focus_window(target: TargetBinding) -> Result<HWND, String> {
    let windows = probe::windows();
    let top = winlist::paint_order(&windows, target)
        .last()
        .map(|(h, _)| probe::hwnd(*h))
        .ok_or("off_target_window")?;
    // A Store app's input thread is its CoreWindow's, not the frame host's.
    let top = probe::hwnd(probe::owner_of(top).1);
    // SAFETY: plain queries on a window of the target.
    unsafe {
        let thread = GetWindowThreadProcessId(top, None);
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let candidates = if GetGUIThreadInfo(thread, &mut gui).is_ok() {
            [gui.hwndFocus, gui.hwndCaret, gui.hwndActive].map(|h| h.0 as isize)
        } else {
            [0; 3]
        };
        let h = probe::hwnd(winlist::first_window(&candidates, top.0 as isize));
        if !owned_by(h, target) {
            return Err("off_target_window".into());
        }
        Ok(h)
    }
}

fn post(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Result<(), String> {
    // SAFETY: PostMessageW copies the values; the window was checked to be the target's.
    unsafe { PostMessageW(Some(h), msg, WPARAM(wparam), LPARAM(lparam)) }.map_err(err("post"))
}

fn background(events: &[PlannedEvent], target: TargetBinding) -> Result<&'static str, String> {
    let msgs = background::messages(events)?;
    let mut focus: Option<HWND> = None;
    for m in msgs {
        match m {
            Msg::Mouse { msg, x, y, wparam } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: plain queries; the result is checked before use.
                super::bar::avoid(screen)?;
                let h = unsafe { WindowFromPoint(screen) };
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                let mut client = screen;
                // SAFETY: valid window and out pointer.
                unsafe {
                    let _ = ScreenToClient(h, &mut client);
                }
                post(h, msg, wparam, background::point_lparam(client.x, client.y))?;
            }
            Msg::Wheel { msg, x, y, delta } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: as above.
                super::bar::avoid(screen)?;
                let h = unsafe { WindowFromPoint(screen) };
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                post(
                    h,
                    msg,
                    ((delta as u16) as usize) << 16,
                    background::point_lparam(screen.x, screen.y),
                )?;
            }
            Msg::Key { msg, vk } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                // SAFETY: a pure mapping call.
                let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) };
                let extended = keys::EXTENDED_VKS.contains(&vk);
                post(h, msg, vk as usize, background::key_lparam(msg, scan, extended))?;
            }
            Msg::Char { unit } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                post(h, background::WM_CHAR, unit as usize, 1)?;
            }
            Msg::Sleep { ms } => std::thread::sleep(Duration::from_millis(ms)),
        }
    }
    Ok("pid-events")
}

fn input(r: &Record) -> Option<INPUT> {
    Some(match *r {
        Record::Mouse { dx, dy, data, flags } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: MOUSE_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Key { vk, scan, flags } => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Sleep { .. } => return None,
    })
}

/// One SendInput call; returns how many records Windows accepted.
fn send(records: &[Record]) -> usize {
    send_checked(records, &mut None)
}

fn send_checked(records: &[Record], failure: &mut Option<String>) -> usize {
    use windows::Win32::Foundation::{GetLastError, SetLastError, WIN32_ERROR};
    let inputs: Vec<INPUT> = records.iter().filter_map(input).collect();
    if inputs.is_empty() {
        return records.len();
    }
    // Capture thread-local status before cleanup posts releases. Windows may leave it zero.
    unsafe {
        SetLastError(WIN32_ERROR(0));
        let sent = SendInput(&inputs, size_of::<INPUT>() as i32) as usize;
        if sent != inputs.len() && failure.is_none() {
            let code = GetLastError().0;
            *failure = Some(format!("SendInput: accepted {sent}/{} win32={code}", inputs.len()));
        }
        sent
    }
}

/// The virtual screen and the foreground thread's keyboard layout.
fn screen_and_layout() -> (keys::VirtualScreen, HKL) {
    // SAFETY: system metrics and the foreground thread's layout are plain reads.
    unsafe {
        let screen = [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ];
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        (screen, GetKeyboardLayout(thread))
    }
}

fn layout_fn(layout: HKL) -> impl Fn(char) -> Option<i16> {
    move |c| {
        let mut units = [0u16; 2];
        // SAFETY: VkKeyScanExW is a pure lookup in the layout.
        (c.encode_utf16(&mut units).len() == 1).then(|| unsafe { VkKeyScanExW(units[0], layout) })
    }
}

// WebView children can belong to another process. Check their host and owned popups too.
fn outside_dew(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GA_ROOTOWNER, GetAncestor};
    // SAFETY: read-only queries. Disappearing windows fail closed.
    let handles = unsafe { [hwnd, GetAncestor(hwnd, GA_ROOT), GetAncestor(hwnd, GA_ROOTOWNER)] };
    handles.into_iter().all(|h| {
        let pid = probe::pid_of(h);
        pid != 0 && pid != std::process::id()
    })
}

fn check_companion_target(events: &[PlannedEvent]) -> Result<(), String> {
    let mut cursor = POINT::default();
    let mut gui = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: read the active input queue and pointer without attaching to either.
    unsafe {
        GetCursorPos(&mut cursor).map_err(|e| format!("GetCursorPos: HRESULT={:08X}", e.code().0))?;
        GetGUIThreadInfo(0, &mut gui).map_err(|_| "Input target unavailable")?;
    }
    let pointer_ok = |x: f64, y: f64| {
        let at = POINT { x: x.floor() as i32, y: y.floor() as i32 };
        // SAFETY: hit test only. A window holding mouse capture can receive clicks elsewhere.
        (gui.hwndCapture.is_invalid() || outside_dew(gui.hwndCapture))
            && outside_dew(unsafe { WindowFromPoint(at) })
    };
    keys::require_on_target(events, (cursor.x.into(), cursor.y.into()), &pointer_ok,
        outside_dew(gui.hwndActive) && outside_dew(gui.hwndFocus))
        .map_err(|_| "Dew cannot control its own window".into())
}

impl WinInput {
    fn drive(&mut self, events: &[PlannedEvent], target: Option<TargetBinding>) -> Result<&'static str, String> {
        let bar_active = super::bar::active();
        let takeover = super::doodle::takeover_count();
        if bar_active {
            let mut point = POINT::default();
            unsafe { GetCursorPos(&mut point).map_err(|e| format!("GetCursorPos: HRESULT={:08X}", e.code().0))?; }
            for event in events {
                match event {
                    PlannedEvent::MouseMove { x, y } => {
                        point = POINT { x: x.floor() as i32, y: y.floor() as i32 };
                        super::bar::avoid(point)?;
                    }
                    PlannedEvent::MouseDown { .. } | PlannedEvent::Scroll { .. } => super::bar::avoid(point)?,
                    _ => {}
                }
            }
        } else if events.iter().any(|e| matches!(e, PlannedEvent::MouseMove { .. })) {
            self.doodle.prepare().map_err(|e| format!("Dew pointer: {e}"))?;
        }
        // SAFETY: GetAsyncKeyState only reads key state.
        keys::modifier_guard(
            &|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0,
            &keys::held_vks(&self.held),
        )?;
        if let Some(target) = target {
            // Private mode: the pointer and the keys stay on the bound app,
            // as in background mode. Checked before anything is sent.
            let mut cursor = POINT::default();
            // SAFETY: plain reads; results are checked before use.
            let (cursor, front) = unsafe {
                let _ = GetCursorPos(&mut cursor);
                (cursor, GetForegroundWindow())
            };
            let on_target = |x: f64, y: f64| {
                // SAFETY: a plain query; the window is checked against the target.
                owned_by(
                    unsafe {
                        WindowFromPoint(POINT {
                            x: x.floor() as i32,
                            y: y.floor() as i32,
                        })
                    },
                    target,
                )
            };
            keys::require_on_target(
                events,
                (cursor.x as f64, cursor.y as f64),
                &on_target,
                owned_by(front, target),
            )?;
        }
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_batch(front_layout);
        // Checked again before each typed character after the first (#939
        // review): Esc, a takeover, a held modifier or another window in
        // front stops the line within one pause.
        let worker = self.voice_stream.as_ref();
        let accepted = self.accepted_voice;
        let speech_pending = || worker.is_some_and(|w| w.onset() != accepted);
        if speech_pending() {
            return Err("interrupted: speech detected".into());
        }
        let user_input = monitor::user_input_count;
        // SAFETY: GetAsyncKeyState only reads key state.
        let modifiers =
            |held: &Held| keys::modifier_guard(&|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0, &keys::held_vks(held));
        // SAFETY: a plain read.
        let front = || unsafe { GetForegroundWindow() }.0 as isize;
        let on_target = |w: isize| {
            let hwnd = HWND(w as *mut _);
            (!bar_active || outside_dew(hwnd)) && target.is_none_or(|t| owned_by(hwnd, t))
        };
        let mut watch = keys::TypingWatch::new(&user_input, &modifiers, &front, &on_target);
        let mut failure = None;
        // Relocation can put the bar over the other end of a drag. Recheck both ends.
        if bar_active {
            check_companion_target(events)?;
        }
        let driven = keys::drive(
            events,
            screen,
            &layout_fn(layout),
            &mut self.held,
            &mut |records| {
                if bar_active {
                    let sent = super::doodle::send_if_current(takeover, records, |batch| send_checked(batch, &mut failure));
                    if sent == 0 && failure.is_none() {
                        failure = Some("interrupted: pointer moved before SendInput".into());
                    }
                    sent
                } else {
                    self.doodle.dispatch(records, send)
                }
            },
            &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
            &mut |ms, held| {
                std::thread::sleep(Duration::from_millis(ms));
                if speech_pending() {
                    return Err("interrupted: speech detected".into());
                }
                watch.check(held)
            },
        );
        self.held_layout.after_batch(&self.held, layout);
        driven.map_err(|error| failure.unwrap_or(error))?;
        Ok("hid-events")
    }
}

impl Input for WinInput {
    fn window_closed(&self, window: usize) -> bool {
        // SAFETY: read-only check of the approved HWND, including owned save dialogs.
        unsafe { !windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(probe::hwnd(window as isize))).as_bool() }
    }

    fn window_set(&self) -> Vec<(usize, TargetBinding, String, String)> {
        probe::windows().into_iter().filter_map(|(h, info)| {
            use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint, MonitorFromWindow};
            unsafe {
                let primary = MonitorFromPoint(windows::Win32::Foundation::POINT::default(), MONITOR_DEFAULTTONULL);
                if primary.0.is_null() || MonitorFromWindow(probe::hwnd(h), MONITOR_DEFAULTTONULL) != primary {
                    return None;
                }
            }
            if !info.on_screen || matches!(probe::class_name(probe::hwnd(h)).as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "#32770") { return None; }
            let title = probe::title(h);
            let path = probe::image_path(info.owner.pid)?;
            let app = std::path::Path::new(&path).file_stem()?.to_str()?.to_lowercase();
            if title.is_empty() || info.owner.pid == std::process::id() { return None; }
            Some((h as usize, info.owner, title, app))
        }).collect()
    }

    fn close_window(&self, window: usize, owner: TargetBinding) -> Result<(), &'static str> {
        use windows::Win32::UI::WindowsAndMessaging::*;
        let h = probe::hwnd(window as isize);
        if !owned_by(h, owner) || unsafe { GetLastActivePopup(h) } != h {
            return Err("Window changed or a dialog needs attention.");
        }
        unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) }.map_err(|_| "Windows refused close.")
    }

    fn explorer_file(&self, window: usize, spec: &str, expected: Option<&str>) -> Result<String, String> {
        use std::os::windows::process::CommandExt;
        let error = "Check Explorer selection, local drive and Recycle Bin settings. Nothing else will be attempted.";
        if self.focused_window() != Some(window) || self.voice_onset() != 0 || !self.held().is_empty() {
            return Err(error.into());
        }
        let root = std::env::var_os("SystemRoot").ok_or(error)?;
        use std::io::{BufRead, Write};
        use std::process::Stdio;
        let start = monitor::user_input_count();
        let esc = monitor::escapes();
        let mut child = std::process::Command::new(std::path::PathBuf::from(root)
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-Command", include_str!("recycle.ps1")])
            .env("TERRA_SCOPE", spec).env("TERRA_HWND", window.to_string()).env("TERRA_FILE", expected.unwrap_or(""))
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
            .creation_flags(0x08000000).spawn().map_err(|_| error)?;
        let mut pipe = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut moved = 0;
        let mut total = 0;
        let token = loop {
            let mut line = String::new();
            if pipe.read_line(&mut line).unwrap_or(0) == 0 { break String::new(); }
            let Some(progress) = line.trim().strip_prefix("READY ") else { break line.trim().to_owned(); };
            let Some((n, count)) = progress.split_once(' ') else { break String::new(); };
            moved = n.parse::<usize>().unwrap_or(0);
            total = count.parse::<usize>().unwrap_or(0);
            if expected.is_none() || moved >= total || start == u64::MAX || self.focused_window() != Some(window)
                || self.voice_onset() != 0 || start != monitor::user_input_count() || esc != monitor::escapes()
                || writeln!(child.stdin.as_mut().unwrap(), "GO").is_err() {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{moved} recycled, {} skipped. Focus or selection changed.",total-moved.min(total)));
            }
        };
        drop(child.stdin.take());
        if !child.wait().map_err(|_| error)?.success() || token.len() != 64
            || !token.bytes().all(|b| b.is_ascii_hexdigit()) || expected.is_some_and(|v| token != v) {
            if total > moved { return Err(format!("{moved} recycled, one uncertain, {} skipped. Check the Recycle Bin.",total-moved-1)); }
            return Err(error.into());
        }
        Ok(token)
    }

    fn window_title(&self) -> Option<String> {
        self.focused_window().map(|hwnd| probe::title(hwnd as isize)).filter(|s| !s.is_empty())
    }

    fn input_epoch(&self) -> u64 { monitor::user_input_count() }
    fn motion_epoch(&self) -> u32 { super::doodle::takeover_count() }

    fn restore_bar_focus(&self, window: usize, owner: TargetBinding, epoch: u64) {
        use windows::Win32::UI::WindowsAndMessaging::{GetLastActivePopup, SetForegroundWindow};
        let saved = probe::hwnd(window as isize);
        // Only give back focus taken by our own UI. Never raise another app over the user's.
        if owned_by(saved, owner) && unsafe { GetLastActivePopup(saved) } == saved
            && epoch != u64::MAX && self.input_epoch() == epoch && super::bar::owns_foreground() {
            unsafe { let _ = SetForegroundWindow(saved); }
        }
    }

    fn keyboard_window(&self) -> Option<usize> {
        let mut gui = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        // SAFETY: query the foreground input queue without attaching to it.
        unsafe { GetGUIThreadInfo(0, &mut gui).ok()?; }
        (!gui.hwndFocus.0.is_null()).then_some(gui.hwndFocus.0 as usize)
    }

    fn focused_window(&self) -> Option<usize> {
        // SAFETY: this only reads the foreground window handle.
        let hwnd = unsafe { GetForegroundWindow() }.0 as usize;
        (hwnd != 0).then_some(hwnd)
    }

    fn start_voice(&mut self) -> Result<(), String> {
        let mut worker = super::audio::ParakeetWorker::start()?;
        if let Err(reason) = worker.start_stream() {
            super::audio::release(worker);
            return Err(reason);
        }
        self.accepted_voice = 0;
        self.voice_stream = Some(worker);
        Ok(())
    }

    fn stop_voice(&mut self) {
        if let Some(worker) = self.voice_stream.take() { super::audio::release(worker); }
    }

    fn voice_onset(&self) -> u64 {
        self.voice_stream.as_ref().map_or(0, |w| {
            let generation = w.onset();
            if generation != self.accepted_voice { generation } else { 0 }
        })
    }

    fn poll_voice(&self) -> Result<Option<freefall_client_core::backend::VoiceEvent>, String> {
        match &self.voice_stream {
            Some(worker) => worker.poll(),
            None => Ok(None),
        }
    }

    fn accept_voice(&mut self, generation: u64) {
        self.accepted_voice = generation;
    }

    fn dictate(&self) -> Result<String, String> {
        super::audio::dictate(&self.voice).map_err(|e| format!("Windows dictation unavailable: {e}"))
    }

    fn speak(&self, text: &str) -> Result<(), String> {
        super::audio::speak(text).map_err(|e| format!("Windows speech unavailable: {e}"))
    }

    fn drive_state(&self) -> Option<(freefall_client_core::protocol::Point, Option<String>)> {
        use freefall_client_core::protocol::Point;
        let mut p = POINT::default();
        // SAFETY: reads the current cursor position and foreground window.
        let hwnd = unsafe {
            GetCursorPos(&mut p).ok()?;
            GetForegroundWindow()
        };
        let app = probe::image_path(probe::owner_of(hwnd).0)
            .and_then(|path| std::path::Path::new(&path).file_stem()?.to_str().map(str::to_owned));
        Some((
            Point {
                x: p.x.into(),
                y: p.y.into(),
            },
            app,
        ))
    }

    fn preview_link(&self, name: &str) -> Result<bool, String> {
        if let Some(reason) = freefall_lines::links::link_error(name) {
            return Err(reason.into());
        }
        Ok(name
            .split_once(':')
            .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")))
    }

    fn open(&self, name: &str) -> Result<&'static str, String> {
        super::open::launch(name.trim())
    }

    fn confirm(&self, summary: &str) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::core::{HSTRING, w};
        if summary.len() > 4096 || summary.chars().any(char::is_control) {
            return false;
        }
        let message = HSTRING::from(format!("Allow this Dew action?\n\n{summary}"));
        use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        use windows::core::{PCWSTR, s};
        let flags = MB_YESNO | MB_DEFBUTTON2 | MB_TOPMOST;
        type Prompt = unsafe extern "system" fn(isize, PCWSTR, PCWSTR, u32, u16, u32) -> i32;
        // SAFETY: user32 stays loaded. Missing timeout support denies the action.
        unsafe {
            let Ok(module) = GetModuleHandleW(w!("user32.dll")) else {
                return false;
            };
            let Some(proc) = GetProcAddress(module, s!("MessageBoxTimeoutW")) else {
                return false;
            };
            let prompt: Prompt = std::mem::transmute(proc);
            prompt(0, PCWSTR(message.as_ptr()), w!("Freefall"), flags.0, 0, 55_000) == IDYES.0
        }
    }

    fn name(&self) -> &'static str {
        "win32"
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        match mode {
            Mode::Background => background(events, target.ok_or("no_target_app")?),
            Mode::Drive => self.drive(events, target).inspect_err(|_| self.doodle.hide()),
            Mode::DryRun | Mode::Guide => Err("bad_command: nothing is posted in this mode".into()),
        }
    }

    fn held(&self) -> Vec<String> {
        self.held.names()
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::release_records)
    }

    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::let_go_records)
    }
}

type Records = fn(&Held, keys::VirtualScreen, &dyn Fn(char) -> Option<i16>) -> Vec<keys::Record>;

impl WinInput {
    fn release_with(&mut self, records_for: Records) -> Result<Vec<String>, String> {
        self.doodle.hide();
        if self.held.is_empty() {
            return Ok(Vec::new());
        }
        let names = self.held.names();
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_release(front_layout);
        let records = records_for(&self.held, screen, &layout_fn(layout));
        // Forget them either way: retrying a blocked release would only repeat.
        self.held.clear();
        if send(&records) < records.len() {
            return Err(format!("input: Windows blocked releasing {}", names.join(", ")));
        }
        Ok(names)
    }
}

#[test]
#[ignore = "Requires an interactive Windows desktop with a visible taskbar"]
fn companion_focus_allows_external_pointer_only() {
    use freefall_client_core::{lines::Button, plan::PlannedEvent::*};
    use windows::Win32::{Foundation::RECT, UI::WindowsAndMessaging::*};
    use windows::core::w;
    super::init().unwrap();
    // Only run the preflight. No global input goes to the taskbar or the desktop.
    unsafe {
        let taskbar = FindWindowW(w!("Shell_TrayWnd"), None).unwrap();
        let mut rect = RECT::default();
        GetWindowRect(taskbar, &mut rect).unwrap();
        let external = MouseMove { x: ((rect.left + rect.right)/2).into(), y: ((rect.top + rect.bottom)/2).into() };
        let dashboard = CreateWindowExW(WS_EX_TOPMOST, w!("STATIC"), w!("Dew focus check"),
            WS_POPUP | WS_VISIBLE, 40, 40, 180, 120, None, None, None, None).unwrap();
        let child = CreateWindowExW(WINDOW_EX_STYLE::default(), w!("EDIT"), w!(""), WS_CHILD | WS_VISIBLE,
            0, 0, 100, 60, Some(dashboard), None, None, None).unwrap();
        let _ = SetForegroundWindow(dashboard);
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(child));
        assert_eq!(GetForegroundWindow(), dashboard);
        let own = MouseMove { x: 60., y: 60. };
        let down = MouseDown { button: Button::Left };
        let up = MouseUp { button: Button::Left };
        check_companion_target(&[external.clone(), down.clone(), up.clone()]).unwrap();
        check_companion_target(&[external.clone(), Scroll { dx: 0, dy: 1 }]).unwrap();
        assert!(check_companion_target(&[own.clone(), down.clone(), up.clone()]).is_err());
        assert!(check_companion_target(&[external, down, own, up.clone()]).is_err());
        assert!(check_companion_target(&[Unicode { text: "test".into() }]).is_err());
        assert!(check_companion_target(&[KeyDown { key: "return".into() }]).is_err());
        check_companion_target(&[up]).unwrap();
        DestroyWindow(dashboard).unwrap();
    }
}

#[test]
fn browser_preview_checks_links_without_launching() {
    use freefall_client_core::backend::Input;
    let input = WinInput::default();
    assert_eq!(input.preview_link("https://example.com"), Ok(true));
    assert_eq!(input.preview_link("notepad"), Ok(false));
    assert!(input.preview_link("file:///unsafe").is_err());
}

#[test]
#[ignore = "interactive desktop and built freefall-windows.exe required"]
fn terra_pointer_tracks_drive_and_releases_without_bar() {
    use windows::Win32::UI::WindowsAndMessaging::*;
    super::init().unwrap();
    let mut input = WinInput::default();
    input.doodle.prepare().unwrap();
    unsafe {
        let overlay = input.doodle.test_window();
        let mut p = POINT::default();
        GetCursorPos(&mut p).unwrap();
        let event = PlannedEvent::MouseMove { x: p.x as f64, y: p.y as f64 };
        input.drive(std::slice::from_ref(&event), None).unwrap();
        std::thread::sleep(Duration::from_millis(250));
        assert!(IsWindowVisible(overlay).as_bool());
        let mut r = windows::Win32::Foundation::RECT::default();
        GetWindowRect(overlay, &mut r).unwrap();
        assert_eq!(((r.left+r.right)/2, (r.top+r.bottom)/2), (p.x,p.y));
        assert_ne!(WindowFromPoint(p), overlay);
        super::doodle::takeover();
        std::thread::sleep(Duration::from_millis(40));
        assert!(!IsWindowVisible(overlay).as_bool());
        input.drive(&[event], None).unwrap();
        std::thread::sleep(Duration::from_millis(350));
        assert!(IsWindowVisible(overlay).as_bool());
        input.let_go().unwrap();
        std::thread::sleep(Duration::from_millis(40));
        assert!(!IsWindowVisible(overlay).as_bool());
    }
}
