//! Optional native window. The task thread owns all capture, input and brain state.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetActiveWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use freefall_client_core::runner::{self, FrontendEvent};

const MIC: usize = 101;
const EXPAND: usize = 102;
const STOP: usize = 103;
const SEND: usize = 104;
const MODE: usize = 105;
const BLACK: COLORREF = COLORREF(0x111111);
const ORANGE: COLORREF = COLORREF(0x2e79ff);
const WHITE: COLORREF = COLORREF(0xf7f7f7);
const MODES: [&str; 4] = ["dry-run", "guide", "background", "drive"];

#[derive(Clone, Copy)]
enum Icon {
    Microphone,
    Keyboard,
    Collapse,
    Stop,
    Send,
}

// Keep native buttons and their text names. The bitmap only changes what they draw.
fn button_icon(button: HWND, icon: Option<Icon>, size: i32) {
    unsafe {
        let bitmap = icon.and_then(|icon| draw_icon(button, icon, size));
        let style = GetWindowLongPtrW(button, GWL_STYLE) & !(BS_BITMAP as isize);
        if bitmap.is_some() {
            SetWindowLongPtrW(button, GWL_STYLE, style | BS_BITMAP as isize);
        }
        let previous = SendMessageW(
            button,
            BM_SETIMAGE,
            Some(WPARAM(IMAGE_BITMAP.0 as usize)),
            Some(LPARAM(bitmap.map_or(0, |image| image.0 as isize))),
        );
        if bitmap.is_none() {
            SetWindowLongPtrW(button, GWL_STYLE, style);
        }
        if previous.0 != 0 {
            let _ = DeleteObject(HBITMAP(previous.0 as _).into());
        }
        let _ = InvalidateRect(Some(button), None, true);
    }
}

fn draw_icon(button: HWND, icon: Icon, size: i32) -> Option<HBITMAP> {
    unsafe {
        let window_dc = GetDC(Some(button));
        if window_dc.is_invalid() {
            return None;
        }
        let dc = CreateCompatibleDC(Some(window_dc));
        let image = CreateCompatibleBitmap(window_dc, size, size);
        ReleaseDC(Some(button), window_dc);
        if dc.is_invalid() || image.is_invalid() {
            let _ = DeleteDC(dc);
            let _ = DeleteObject(image.into());
            return None;
        }
        let old_image = SelectObject(dc, image.into());
        let (background, ink) = match icon {
            Icon::Microphone | Icon::Send => (ORANGE, BLACK),
            Icon::Stop => (BLACK, ORANGE),
            _ => (BLACK, WHITE),
        };
        let surface = CreateSolidBrush(background);
        FillRect(
            dc,
            &RECT {
                left: 0,
                top: 0,
                right: size,
                bottom: size,
            },
            surface,
        );
        let pen = CreatePen(PS_SOLID, (size / 13).max(1), ink);
        let solid = CreateSolidBrush(ink);
        let old_pen = SelectObject(dc, pen.into());
        let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
        let scale = |n| n * size / 24;
        let line = |points: &[(i32, i32)]| {
            let points: Vec<_> = points
                .iter()
                .map(|&(x, y)| POINT {
                    x: scale(x),
                    y: scale(y),
                })
                .collect();
            let _ = Polyline(dc, &points);
        };
        match icon {
            Icon::Microphone => {
                let _ = RoundRect(dc, scale(9), scale(3), scale(16), scale(14), scale(6), scale(6));
                line(&[(6, 10), (6, 13), (8, 16), (12, 18), (16, 16), (18, 13), (18, 10)]);
                line(&[(12, 18), (12, 21)]);
                line(&[(9, 21), (15, 21)]);
            }
            Icon::Keyboard => {
                let _ = RoundRect(dc, scale(3), scale(6), scale(22), scale(19), scale(3), scale(3));
                for x in [6, 10, 14, 18] {
                    line(&[(x, 10), (x + 1, 10)]);
                    line(&[(x, 13), (x + 1, 13)]);
                }
                line(&[(8, 16), (16, 16)]);
            }
            Icon::Collapse => line(&[(6, 9), (12, 15), (18, 9)]),
            Icon::Stop => {
                SelectObject(dc, solid.into());
                let _ = RoundRect(dc, scale(6), scale(6), scale(19), scale(19), scale(4), scale(4));
            }
            Icon::Send => {
                line(&[(12, 19), (12, 5)]);
                line(&[(6, 11), (12, 5), (18, 11)]);
            }
        }
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        SelectObject(dc, old_image);
        let _ = DeleteObject(surface.into());
        let _ = DeleteObject(solid.into());
        let _ = DeleteObject(pen.into());
        let _ = DeleteDC(dc);
        Some(image)
    }
}

thread_local! {
    static BAR: RefCell<Option<Bar>> = const { RefCell::new(None) };
}

enum Update {
    Event(FrontendEvent),
    Consent(String, Sender<bool>),
    Finished(Result<(), String>),
    Speaking,
}

struct Bar {
    hwnd: HWND,
    mic: HWND,
    expand: HWND,
    stop: HWND,
    send: HWND,
    mode: HWND,
    app: HWND,
    task: HWND,
    status: HWND,
    reply: HWND,
    scope: HWND,
    expanded: bool,
    previous: HWND,
    font: HFONT,
    black: HBRUSH,
    job: Option<(Arc<AtomicBool>, Receiver<Update>, std::thread::JoinHandle<()>)>,
    consent: Option<Sender<bool>>,
    closing: bool,
}

fn err(e: windows::core::Error) -> String {
    e.to_string()
}

// SAFETY: child handles belong to this UI thread.
unsafe fn child(hwnd: HWND, class: PCWSTR, text: PCWSTR, style: WINDOW_STYLE, id: usize) -> Result<HWND, String> {
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            text,
            WS_CHILD | style,
            0,
            0,
            0,
            0,
            Some(hwnd),
            Some(HMENU(id as _)),
            None,
            None,
        )
        .map_err(err)
    }
}

fn set(hwnd: HWND, text: &str) {
    unsafe {
        let _ = SetWindowTextW(hwnd, &HSTRING::from(text));
    }
}

fn get(hwnd: HWND) -> String {
    let mut buf = [0u16; 2049];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n as usize])
}

pub(crate) fn owns_foreground() -> bool {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        pid == std::process::id()
    }
}

impl Bar {
    unsafe fn new(hwnd: HWND) -> Result<Self, String> {
        unsafe {
            let button = |title, id| {
                child(
                    hwnd,
                    w!("BUTTON"),
                    title,
                    WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                    id,
                )
            };
            let mode = child(
                hwnd,
                w!("COMBOBOX"),
                w!("Mode"),
                WS_TABSTOP | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
                MODE,
            )?;
            for name in [w!("Preview"), w!("Guide"), w!("Background"), w!("Drive")] {
                SendMessageW(mode, CB_ADDSTRING, None, Some(LPARAM(name.as_ptr() as isize)));
            }
            SendMessageW(mode, CB_SETCURSEL, Some(WPARAM(0)), None);
            let app = child(
                hwnd,
                w!("EDIT"),
                w!(""),
                WS_TABSTOP | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                0,
            )?;
            let task = child(
                hwnd,
                w!("EDIT"),
                w!(""),
                WS_TABSTOP | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                0,
            )?;
            for (edit, hint, max) in [(app, w!("App, e.g. notepad"), 150), (task, w!("Ask Terra"), 2000)] {
                SendMessageW(edit, 0x1501, None, Some(LPARAM(hint.as_ptr() as isize))); // EM_SETCUEBANNER
                SendMessageW(edit, 0x00c5, Some(WPARAM(max)), None); // EM_SETLIMITTEXT
            }
            Ok(Self {
                hwnd,
                mic: button(w!("Mic"), MIC)?,
                expand: button(w!("Type"), EXPAND)?,
                stop: button(w!("Stop"), STOP)?,
                send: button(w!("Send"), SEND)?,
                app,
                mode,
                task,
                status: child(hwnd, w!("STATIC"), w!("Terra"), WINDOW_STYLE(0), 0)?,
                scope: child(hwnd, w!("STATIC"), w!("Preview"), WINDOW_STYLE(0), 0)?,
                reply: child(
                    hwnd,
                    w!("EDIT"),
                    w!(""),
                    WS_BORDER | WS_VSCROLL | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
                    0,
                )?,
                expanded: false,
                previous: GetForegroundWindow(),
                font: HFONT::default(),
                black: CreateSolidBrush(BLACK),
                job: None,
                consent: None,
                closing: false,
            })
        }
    }

    fn mode(&self) -> usize {
        (unsafe { SendMessageW(self.mode, CB_GETCURSEL, None, None) }.0 as usize).min(3)
    }

    fn layout(&mut self) {
        unsafe {
            let dpi = GetDpiForWindow(self.hwnd).max(96);
            let px = |v| v * dpi as i32 / 96;
            let w = if self.expanded { 398 } else { 274 };
            let h = if self.expanded {
                if get(self.reply).is_empty() { 112 } else { 205 }
            } else {
                54
            };
            let mut area = RECT::default();
            let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                area = info.rcWork;
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                area.right - px(w + 24),
                area.bottom - px(h + 28),
                px(w),
                px(h),
                SWP_NOACTIVATE,
            );
            let round = if self.expanded { 30 } else { 48 };
            let region = CreateRoundRectRgn(0, 0, px(w) + 1, px(h) + 1, px(round), px(round));
            if SetWindowRgn(self.hwnd, Some(region), true) == 0 {
                let _ = DeleteObject(region.into());
            }
            let font = CreateFontW(
                -px(14),
                0,
                0,
                0,
                500,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                DEFAULT_QUALITY,
                0,
                w!("Segoe UI"),
            );
            for (child, x, y, cw, ch, visible) in [
                (self.mic, 8, 8, 38, 38, true),
                (self.status, 54, 8, w - 177, 19, true),
                (self.scope, 54, 27, w - 177, 18, true),
                (self.expand, w - 105, 8, 49, 38, true),
                (self.stop, w - 54, 8, 46, 38, true),
                (self.mode, 10, 55, 116, 125, self.expanded),
                (self.app, 134, 55, 254, 22, self.expanded && self.mode() != 3),
                (self.task, 10, 82, 307, 23, self.expanded),
                (self.send, 323, 80, 65, 25, self.expanded),
                (self.reply, 10, 112, 378, 83, self.expanded && h > 112),
            ] {
                let _ = MoveWindow(child, px(x), px(y), px(cw), px(ch), true);
                SendMessageW(child, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
                let _ = ShowWindow(child, if visible { SW_SHOWNA } else { SW_HIDE });
            }
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
            self.font = font;
            set(
                self.expand,
                if self.expanded {
                    "Collapse command box"
                } else {
                    "Type a command"
                },
            );
            button_icon(self.mic, Some(Icon::Microphone), px(25));
            button_icon(
                self.expand,
                Some(if self.expanded { Icon::Collapse } else { Icon::Keyboard }),
                px(25),
            );
            button_icon(self.stop, Some(Icon::Stop), px(25));
            button_icon(self.send, self.consent.is_none().then_some(Icon::Send), px(19));
            let _ = InvalidateRect(Some(self.hwnd), None, true);
        }
    }

    fn start(&mut self, mic: bool) {
        if self.job.is_some() {
            return;
        }
        let mode = self.mode();
        let app = get(self.app);
        if mode != 3 && app.trim().is_empty() {
            self.expanded = true;
            set(self.reply, "Choose a running app first.");
            self.layout();
            unsafe {
                let _ = SetFocus(Some(self.app));
            }
            return;
        }
        let words = if mic { "/voice".into() } else { get(self.task) };
        if words.trim().is_empty() || (!mic && words.trim().starts_with('/')) {
            return;
        }
        let scope = if mode == 3 {
            "Primary screen".into()
        } else {
            app.clone()
        };
        let mut flags = vec![
            "--mode".into(),
            MODES[mode].into(),
            "--seconds".into(),
            "300".into(),
            "--text".into(),
            words,
            "--brain".into(),
            std::env::var("TERRA_BRAIN").unwrap_or_else(|_| freefall_client_core::protocol::DEFAULT_BRAIN_URL.into()),
        ];
        if mode != 3 {
            flags.extend(["--private".into(), app.trim().into()]);
        }
        let args = match runner::parse_for_client(&flags, freefall_client_core::consent::drive_allowed()) {
            Ok(args) => args,
            Err(reason) => {
                self.notice(&reason);
                return;
            }
        };
        if !self.restore_target(mode == 3) {
            self.notice("Bring the target window forward and try again.");
            return;
        }
        self.expanded = false;
        set(self.scope, &scope);
        set(self.status, if mic { "Starting mic" } else { "Starting" });
        set(self.reply, "");
        if !mic {
            set(self.task, "");
        }
        self.layout();
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let worker = std::thread::spawn(move || {
            let reply = tx.clone();
            let prompt = tx.clone();
            let task_stop = cancelled.clone();
            let speech_stop = cancelled.clone();
            let speech_error = Rc::new(Cell::new(None));
            let playback_error = speech_error.clone();
            let frontend = crate::WindowFrontend {
                stop: task_stop,
                events: Box::new(move |e| {
                    if let FrontendEvent::Speak(words) = e {
                        let _ = reply.send(Update::Speaking);
                        if let Err(reason) = super::audio::speak_until(&words, || speech_stop.load(Ordering::Acquire)) {
                            playback_error.set(Some(reason));
                        }
                    } else {
                        let _ = reply.send(Update::Event(e));
                    }
                }),
                ask: Box::new(move |question| {
                    let (answer, receive) = channel();
                    prompt.send(Update::Consent(question.into(), answer)).ok()?;
                    let start = std::time::Instant::now();
                    while !cancelled.load(Ordering::Acquire) && start.elapsed().as_secs() < 60 {
                        match receive.recv_timeout(std::time::Duration::from_millis(100)) {
                            Ok(true) => return Some("yes".into()),
                            Ok(false) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
                            _ => {}
                        }
                    }
                    None
                }),
            };
            let result = crate::run_real_frontend(&args, Some(frontend), |_| {})
                .and_then(|()| speech_error.take().map_or(Ok(()), Err));
            let _ = tx.send(Update::Finished(result));
        });
        self.job = Some((stop, rx, worker));
        for control in [self.mic, self.expand, self.app, self.mode, self.task, self.send] {
            unsafe {
                let _ = EnableWindow(control, false);
            }
        }
    }

    fn notice(&mut self, text: &str) {
        set(self.reply, text);
        self.expanded = true;
        self.layout();
    }

    fn restore_target(&self, required: bool) -> bool {
        unsafe {
            if GetForegroundWindow() != self.hwnd {
                return true;
            }
            if !self.previous.is_invalid() && IsWindow(Some(self.previous)).as_bool() {
                let _ = SetForegroundWindow(self.previous);
            }
            !required || GetForegroundWindow() != self.hwnd
        }
    }

    fn cancel(&mut self) {
        if let Some((stop, _, _)) = &self.job {
            stop.store(true, Ordering::Release);
            set(self.status, "Stopping");
        } else {
            set(self.status, "Stopped");
        }
        if let Some(answer) = self.consent.take() {
            let _ = answer.send(false);
        }
    }

    fn tick(&mut self) {
        if self.job.is_none() {
            let current = unsafe { GetForegroundWindow() };
            if current != self.hwnd && !current.is_invalid() {
                self.previous = current;
            }
        }
        while let Some(update) = self.job.as_ref().and_then(|(_, rx, _)| rx.try_recv().ok()) {
            let cancelled = self
                .job
                .as_ref()
                .is_some_and(|(stop, _, _)| stop.load(Ordering::Acquire));
            if cancelled && !matches!(update, Update::Finished(_)) {
                continue;
            }
            match update {
                Update::Event(FrontendEvent::Listening) => set(self.status, "Listening"),
                Update::Event(FrontendEvent::Working) => set(self.status, "Working"),
                Update::Speaking => set(self.status, "Speaking"),
                Update::Event(FrontendEvent::Speak(_)) => {}
                Update::Event(FrontendEvent::Transcript(words)) => set(self.task, &words),
                Update::Event(FrontendEvent::Reply(words)) => {
                    let mut reply = get(self.reply);
                    if !reply.is_empty() {
                        reply.push_str("\r\n");
                    }
                    reply.push_str(&words);
                    self.notice(&reply);
                }
                Update::Consent(text, answer) => {
                    self.consent = Some(answer);
                    set(self.send, "Allow");
                    unsafe {
                        let _ = EnableWindow(self.send, true);
                    }
                    self.notice(&format!("{}\r\n{text}", get(self.scope)));
                    set(self.status, "Share?");
                }
                Update::Finished(result) => {
                    if let Some((_, _, worker)) = self.job.take() {
                        let _ = worker.join();
                    }
                    self.consent = None;
                    set(self.send, "Send");
                    for control in [self.mic, self.expand, self.app, self.mode, self.task, self.send] {
                        unsafe {
                            let _ = EnableWindow(control, true);
                        }
                    }
                    set(
                        self.status,
                        if cancelled {
                            "Stopped"
                        } else if result.is_ok() {
                            "Done"
                        } else {
                            "Error"
                        },
                    );
                    if !cancelled && let Err(reason) = result {
                        self.notice(&reason);
                    }
                    if self.closing {
                        unsafe {
                            PostQuitMessage(0);
                        }
                    }
                }
            }
        }
    }
}

unsafe extern "system" fn window(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCDESTROY {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let handled = BAR
            .try_with(|slot| {
                let Ok(mut slot) = slot.try_borrow_mut() else {
                    return None;
                };
                let bar = slot.as_mut()?;
                match msg {
                    WM_CLOSE => {
                        bar.closing = true;
                        bar.cancel();
                        if bar.job.is_none() {
                            PostQuitMessage(0);
                        }
                    }
                    WM_TIMER => bar.tick(),
                    WM_DPICHANGED => bar.layout(),
                    WM_MOUSEACTIVATE if !bar.expanded || bar.job.is_some() => {
                        return Some(LRESULT(MA_NOACTIVATE as isize));
                    }
                    WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                        let dc = HDC(wp.0 as _);
                        SetTextColor(dc, if HWND(lp.0 as _) == bar.status { ORANGE } else { WHITE });
                        SetBkColor(dc, BLACK);
                        return Some(LRESULT(bar.black.0 as isize));
                    }
                    WM_COMMAND => match wp.0 & 0xffff {
                        MIC => bar.start(true),
                        EXPAND => {
                            bar.expanded = !bar.expanded;
                            bar.layout();
                            if bar.expanded && bar.job.is_none() {
                                let _ = SetForegroundWindow(hwnd);
                                let _ = SetActiveWindow(hwnd);
                                let _ = SetFocus(Some(bar.task));
                            } else if !bar.expanded {
                                bar.restore_target(false);
                            }
                        }
                        STOP => bar.cancel(),
                        SEND if bar.consent.is_some() => {
                            let accepted = bar.restore_target(bar.mode() == 3);
                            if let Some(answer) = bar.consent.take() {
                                let _ = answer.send(accepted);
                            }
                            set(bar.send, "Send");
                            let _ = EnableWindow(bar.send, false);
                            bar.expanded = false;
                            set(bar.reply, "");
                            bar.layout();
                        }
                        SEND => bar.start(false),
                        MODE if wp.0 >> 16 == CBN_SELCHANGE as usize && bar.job.is_none() => {
                            set(
                                bar.scope,
                                if bar.mode() == 3 {
                                    "Drive: primary screen"
                                } else {
                                    ["Preview", "Guide", "Background"][bar.mode()]
                                },
                            );
                            bar.layout();
                        }
                        _ => return None,
                    },
                    _ => return None,
                }
                Some(LRESULT(0))
            })
            .ok()
            .flatten();
        handled.unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
    }
}

pub fn run() -> Result<(), String> {
    super::init()?;
    // SAFETY: this thread owns the window and pumps its messages until its worker exits.
    unsafe {
        let module = GetModuleHandleW(None).map_err(err)?;
        let class = w!("TerraVoiceBar");
        if RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window),
            hInstance: HINSTANCE(module.0),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).map_err(err)?,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            ..Default::default()
        }) == 0
        {
            return Err("Could not register the voice bar window".into());
        }
        let dpi = GetDpiForSystem() as i32;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_CONTROLPARENT,
            class,
            w!("Terra"),
            WS_POPUP,
            30,
            30,
            274 * dpi / 96,
            54 * dpi / 96,
            None,
            None,
            Some(HINSTANCE(module.0)),
            None,
        )
        .map_err(err)?;
        if let Err(error) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
            let _ = DestroyWindow(hwnd);
            return Err(format!("Could not exclude the voice bar from capture: {error}"));
        }
        let mut bar = Bar::new(hwnd)?;
        bar.layout();
        BAR.with(|state| *state.borrow_mut() = Some(bar));
        SetTimer(Some(hwnd), 1, 50, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let task_key = msg.message == WM_KEYDOWN
                && BAR.with(|slot| {
                    let slot = slot.borrow();
                    slot.as_ref()
                        .is_some_and(|bar| msg.hwnd == bar.task && bar.job.is_none())
                });
            if task_key && msg.wParam.0 == 13 {
                SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(SEND)), None);
            } else if !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if let Some(mut bar) = BAR.with(|slot| slot.borrow_mut().take()) {
            bar.cancel();
            for button in [bar.mic, bar.expand, bar.stop, bar.send] {
                button_icon(button, None, 0);
            }
            let _ = KillTimer(Some(hwnd), 1);
            let _ = DestroyWindow(hwnd);
            let _ = DeleteObject(bar.black.into());
            let _ = DeleteObject(bar.font.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_draw_visible_marks_at_normal_and_high_dpi() {
        for size in [24, 48] {
            for (icon, ink) in [
                (Icon::Microphone, BLACK),
                (Icon::Keyboard, WHITE),
                (Icon::Collapse, WHITE),
                (Icon::Stop, ORANGE),
                (Icon::Send, BLACK),
            ] {
                let image = draw_icon(HWND::default(), icon, size).expect("icon bitmap");
                // SAFETY: this test owns the bitmap and DC and restores the selected object.
                let count = unsafe {
                    let dc = CreateCompatibleDC(None);
                    let old = SelectObject(dc, image.into());
                    let mut count = 0;
                    for y in 0..size {
                        for x in 0..size {
                            if GetPixel(dc, x, y) == ink {
                                count += 1;
                            }
                        }
                    }
                    SelectObject(dc, old);
                    let _ = DeleteDC(dc);
                    let _ = DeleteObject(image.into());
                    count
                };
                assert!(
                    count >= 12 && count < size * size / 2,
                    "unexpected icon pixel count: {count}"
                );
            }
        }
    }
}
