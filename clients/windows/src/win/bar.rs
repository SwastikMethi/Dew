//! Optional native window. The task thread owns all capture, input and brain state.
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED};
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
const BLACK: COLORREF = COLORREF(0x111010);
const INPUT: COLORREF = COLORREF(0x252222);
const MUTED: COLORREF = COLORREF(0xc0c1c2);
const NAMES: [&str; 4] = ["Preview", "Guide", "Background", "Drive"];
const ORANGE: COLORREF = COLORREF(0x2e79ff);
const WHITE: COLORREF = COLORREF(0xf7f7f7);
const STATUS: usize = 107;
const MODES: [&str; 4] = ["dry-run", "guide", "background", "drive"];

#[derive(Clone, Copy)]
enum Icon {
    Microphone,
    Keyboard,
    Collapse,
    Stop,
    Send,
}

// The worker only requests relocation. The UI thread owns the window and its layout.
static HANDLE: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
const RELOCATE: u32 = WM_APP + 1;

pub(super) fn avoid(point: POINT) -> Result<(), String> {
    let raw = HANDLE.load(Ordering::Acquire);
    if raw == 0 {
        return Ok(());
    }
    let hwnd = HWND(raw as _);
    unsafe {
        let covers = || {
            let mut rect = RECT::default();
            GetWindowRect(hwnd, &mut rect).is_ok() && PtInRect(&rect, point).as_bool()
        };
        if covers() {
            let mut result = 0;
            SendMessageTimeoutW(
                hwnd,
                RELOCATE,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                250,
                Some(&mut result),
            );
            if covers() {
                return Err("Terra is covering this target".into());
            }
        }
    }
    Ok(())
}

// Keep the bottom centre fixed while the command box grows, including near screen edges.
fn position(area: RECT, anchor: POINT, width: i32, height: i32) -> POINT {
    POINT {
        x: (anchor.x - width / 2).clamp(area.left, (area.right - width).max(area.left)),
        y: (anchor.y - height).clamp(area.top, (area.bottom - height).max(area.top)),
    }
}

fn motion_enabled() -> bool {
    let mut enabled = 0i32;
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut i32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && enabled != 0
    }
}

fn rounded(dc: HDC, rect: RECT, radius: i32, fill: COLORREF, edge: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, 1, edge);
        let old_brush = SelectObject(dc, brush.into());
        let old_pen = SelectObject(dc, pen.into());
        let _ = RoundRect(dc, rect.left, rect.top, rect.right, rect.bottom, radius * 2, radius * 2);
        SelectObject(dc, old_pen);
        SelectObject(dc, old_brush);
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(pen.into());
    }
}

fn paint_button(item: &DRAWITEMSTRUCT) {
    let dc = item.hDC;
    let mut rect = item.rcItem;
    let id = item.CtlID as usize;
    let label = get(item.hwndItem);
    let size = rect.bottom;
    let focus = item.itemState.0 & (ODS_FOCUS.0 | ODS_SELECTED.0) != 0;
    if id == STATUS {
        unsafe {
            let brush = CreateSolidBrush(BLACK);
            FillRect(dc, &rect, brush);
            let _ = DeleteObject(brush.into());
            let font = SendMessageW(item.hwndItem, WM_GETFONT, None, None);
            let old = SelectObject(dc, HGDIOBJ(font.0 as _));
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, WHITE);
            let mut title: Vec<u16> = label.encode_utf16().collect();
            DrawTextW(dc, &mut title, &mut rect, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
            let mut extent = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &title, &mut extent);
            let phase = BAR.with(|state| {
                state
                    .try_borrow()
                    .ok()
                    .and_then(|s| s.as_ref().map(|b| b.phase))
                    .unwrap_or_default()
            });
            let animate = matches!(label.as_str(), "Hearing you" | "Speaking" | "Working") && motion_enabled();
            let px = |n| n * size / 19;
            for (index, level) in [5, 11, 14, 8, 4].into_iter().enumerate() {
                let x = extent.cx + px(9 + index as i32 * 5);
                let level = if animate {
                    4 + (level + phase + index as i32 * 2) % 11
                } else {
                    level
                };
                let h = px(level);
                rounded(
                    dc,
                    RECT {
                        left: x,
                        top: (size - h) / 2,
                        right: x + px(3),
                        bottom: (size + h) / 2,
                    },
                    px(2),
                    ORANGE,
                    ORANGE,
                );
            }
            SelectObject(dc, old);
        }
        return;
    }
    let primary = matches!(id, MIC | SEND);
    let fill = if primary {
        ORANGE
    } else if id == STOP {
        COLORREF(0x2c2a2a)
    } else {
        BLACK
    };
    unsafe {
        let base = CreateSolidBrush(if id == SEND { INPUT } else { BLACK });
        FillRect(dc, &rect, base);
        let _ = DeleteObject(base.into());
        rounded(dc, rect, size / 2, fill, if focus { WHITE } else { fill });
        let icon = match id {
            MIC => Icon::Microphone,
            EXPAND if label.starts_with("Collapse") => Icon::Collapse,
            EXPAND => Icon::Keyboard,
            STOP => Icon::Stop,
            SEND if label == "Send" => Icon::Send,
            _ => {
                let mut title: Vec<u16> = label.encode_utf16().collect();
                if id == MODE {
                    title.extend("  \u{2304}".encode_utf16());
                }
                let font = SendMessageW(item.hwndItem, WM_GETFONT, None, None);
                let old = SelectObject(dc, HGDIOBJ(font.0 as _));
                SetTextColor(dc, if primary { BLACK } else { MUTED });
                SetBkMode(dc, TRANSPARENT);
                let align = if primary { DT_CENTER } else { DT_LEFT };
                DrawTextW(
                    dc,
                    &mut title,
                    &mut rect,
                    align | DT_SINGLELINE | DT_END_ELLIPSIS | DT_VCENTER | DT_NOPREFIX,
                );
                SelectObject(dc, old);
                return;
            }
        };
        let side = size * 58 / 100;
        if let Some(bitmap) = draw_icon(item.hwndItem, icon, side * 3) {
            let source = CreateCompatibleDC(Some(dc));
            let old = SelectObject(source, bitmap.into());
            SetStretchBltMode(dc, HALFTONE);
            let _ = SetBrushOrgEx(dc, 0, 0, None);
            let _ = StretchBlt(
                dc,
                (rect.right - side) / 2,
                (size - side) / 2,
                side,
                side,
                Some(source),
                0,
                0,
                side * 3,
                side * 3,
                SRCCOPY,
            );
            SelectObject(source, old);
            let _ = DeleteDC(source);
            let _ = DeleteObject(bitmap.into());
        }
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
            Icon::Stop => (COLORREF(0x2c2a2a), ORANGE),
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

// Read only the current session's outcome from Freefall's existing MCP control channel.
// An unavailable endpoint or an older server leaves the ordinary follow-up UI intact.
fn needs_reply(port: u16, id: u64) -> Option<bool> {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpStream};
    use serde_json::{Value, json};

    let path = std::path::PathBuf::from(std::env::var_os("USERPROFILE")?)
        .join(".freefall").join(format!("control-{port}.json"));
    let mut data = Vec::new();
    std::fs::File::open(path).ok()?.take(4096).read_to_end(&mut data).ok()?;
    let endpoint: Value = serde_json::from_slice(&data).ok()?;
    let control = u16::try_from(endpoint["port"].as_u64()?).ok()?;
    let token = endpoint["token"].as_str()?;
    let timeout = std::time::Duration::from_millis(200);
    let mut conn = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, control).into(), timeout).ok()?;
    conn.set_read_timeout(Some(timeout)).ok()?;
    conn.set_write_timeout(Some(timeout)).ok()?;
    writeln!(conn, "{}", json!({"op":"task_status", "id":id, "token":token})).ok()?;
    data.clear();
    conn.take(256 * 1024).read_to_end(&mut data).ok()?;
    let reply: Value = serde_json::from_slice(&data).ok()?;
    let task = &reply["value"];
    Some(task["task_id"] == id && task["state"] == "done" && task["outcome"] == "needs_input")
}

enum Update {
    NeedsReply,
    Event(FrontendEvent),
    Consent(String, Sender<bool>),
    Finished(Result<(), String>),
    Speaking(Arc<AtomicBool>),
    Silent,
    LocalVoice,
}

struct Bar {
    hwnd: HWND,
    mic: HWND,
    expand: HWND,
    stop: HWND,
    send: HWND,
    playback: Option<Arc<AtomicBool>>,
    interruptible: bool,
    question: bool,
    cloud: bool,
    mode: usize,
    anchor: Option<POINT>,
    transition: Option<(std::time::Instant, bool)>,
    follow: Option<Sender<String>>,
    pause: Option<Sender<()>>,
    edit_after_pause: bool,
    small: HFONT,
    field: HBRUSH,
    phase: i32,
    app: String,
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
    let mut buf = vec![0u16; unsafe { GetWindowTextLengthW(hwnd) }.max(0) as usize + 1];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n as usize])
}

pub(super) fn active() -> bool {
    HANDLE.load(Ordering::Acquire) != 0
}

pub(super) fn owns_foreground() -> bool {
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
                    WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                    id,
                )
            };
            let task = child(
                hwnd,
                w!("EDIT"),
                w!(""),
                WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                106,
            )?;
            SendMessageW(
                task,
                0x1501,
                Some(WPARAM(1)),
                Some(LPARAM(w!("Ask Terra").as_ptr() as isize)),
            );
            SendMessageW(task, 0x00c5, Some(WPARAM(2000)), None);
            Ok(Self {
                hwnd,
                mic: button(w!("Mic"), MIC)?,
                expand: button(w!("Type"), EXPAND)?,
                stop: button(w!("Stop"), STOP)?,
                send: button(w!("Send"), SEND)?,
                app: String::new(),
                playback: None,
                interruptible: true,
                question: false,
                cloud: false,
                mode: 0,
                anchor: None,
                transition: None,
                follow: None,
                pause: None,
                edit_after_pause: false,
                small: HFONT::default(),
                field: CreateSolidBrush(INPUT),
                phase: 0,
                task,
                status: child(hwnd, w!("STATIC"), w!("Terra"), WINDOW_STYLE(13), STATUS)?,
                scope: button(w!("Preview - Choose app"), MODE)?,
                reply: child(
                    hwnd,
                    w!("EDIT"),
                    w!(""),
                    WS_VSCROLL | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
                    108,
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

    fn idle(&self) -> bool {
        self.job.is_none() || self.follow.is_some()
    }

    fn scope_label(&self) -> String {
        let target = if self.mode == 3 {
            "Primary screen"
        } else if self.app.is_empty() {
            "Choose app"
        } else {
            &self.app
        };
        format!("{} \u{b7} {target}", NAMES[self.mode])
    }

    fn pick(&mut self) {
        if !self.idle() {
            return;
        }
        let mut apps = std::collections::BTreeSet::new();
        for window in super::probe::raw_windows() {
            if !window.visible
                || window.cloaked
                || window.iconic
                || window.tool
                || crate::winlist::is_shell_window(&window.class)
            {
                continue;
            }
            let pid = crate::winlist::owner(&window).0;
            if pid != std::process::id()
                && let Some(path) = super::probe::image_path(pid)
                && let Some(name) = std::path::Path::new(&path).file_stem().and_then(|s| s.to_str())
            {
                apps.insert(name.to_string());
            }
        }
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let checked = |yes| if yes { MF_CHECKED } else { MF_STRING };
            for (index, name) in NAMES.iter().enumerate() {
                let _ = AppendMenuW(menu, checked(self.mode == index), index + 1, &HSTRING::from(*name));
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            for (i, app) in apps.iter().enumerate() {
                let _ = AppendMenuW(
                    menu,
                    checked(self.mode != 3 && app == &self.app),
                    10 + i,
                    &HSTRING::from(app.replace('&', "&&")),
                );
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, checked(!self.cloud), 6, w!("Local AI voice (Kokoro)"));
            let _ = AppendMenuW(menu, checked(self.cloud), 7, w!("Cloud AI voice (send replies to OpenAI)"));
            let _ = AppendMenuW(menu, checked(!self.interruptible), 8, w!("Take turns"));
            let _ = AppendMenuW(menu, checked(self.interruptible), 9, w!("Interrupt by voice (/talk, echo control required)"));
            let _ = AppendMenuW(menu, MF_STRING, 5, w!("Exit Terra"));
            let mut pos = RECT::default();
            let _ = GetWindowRect(self.scope, &mut pos);
            let _ = SetForegroundWindow(self.hwnd);
            let id = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_BOTTOMALIGN,
                pos.left,
                pos.top,
                None,
                self.hwnd,
                None,
            )
            .0 as usize;
            let _ = DestroyMenu(menu);
            if id == 8 || id == 9 {
                self.interruptible = id == 9;
                return;
            }
            if id == 6 || id == 7 {
                self.cloud = id == 7;
                return;
            }
            if id == 5 {
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                return;
            }
            if id == 0 {
                return;
            }
            let before = (self.mode, self.app.clone());
            if (1..=4).contains(&id) {
                self.mode = id - 1;
                if self.mode == 3 { self.app.clear(); }
            } else if id >= 10
                && let Some(name) = apps.into_iter().nth(id - 10)
            {
                self.app = name;
                if self.mode == 3 {
                    self.mode = 0;
                }
            }
            if before != (self.mode, self.app.clone()) {
                self.follow.take();
                self.expanded = false;
                set(self.reply, "");
                set(self.status, "Terra");
                self.layout();
            }
            self.restore_target(false);
        }
    }

    fn toggle(&mut self) {
        self.expanded = !self.expanded;
        self.transition = motion_enabled().then(|| (std::time::Instant::now(), self.expanded));
        if self.transition.is_some() {
            unsafe {
                SetTimer(Some(self.hwnd), 2, 16, None);
            }
        }
        self.layout();
    }

    fn layout(&mut self) {
        self.layout_at(false);
    }

    fn layout_at(&mut self, relocate: bool) {
        unsafe {
            let dpi = GetDpiForWindow(self.hwnd).max(96);
            let px = |v| v * dpi as i32 / 96;
            let mut progress = if self.expanded { 1.0 } else { 0.0 };
            if let Some((start, opening)) = self.transition {
                let t = start.elapsed().as_secs_f64() / 0.16;
                if t >= 1.0 || opening != self.expanded {
                    self.transition = None;
                    let _ = KillTimer(Some(self.hwnd), 2);
                } else {
                    let remaining = (1.0 - t).powi(3);
                    progress = if opening { 1.0 - remaining } else { remaining };
                }
            }
            let w = 275 + (123.0 * progress).round() as i32;
            let reply = self.expanded && !get(self.reply).is_empty();
            let extra = if get(self.reply).is_empty() { 48.0 } else { 148.0 };
            let h = 54 + (extra * progress).round() as i32;
            let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return;
            }
            let area = info.rcWork;
            let inset = px(24) + px(w) / 2;
            let right = area.right - inset;
            let bottom = area.bottom - px(28);
            if relocate {
                let x = self.anchor.map_or(right, |point| point.x);
                let left = area.left + inset;
                self.anchor = Some(POINT {
                    x: if x > (left + right) / 2 { left } else { right },
                    y: bottom,
                });
            }
            let anchor = self.anchor.unwrap_or(POINT { x: right, y: bottom });
            let origin = position(area, anchor, px(w), px(h));
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                origin.x,
                origin.y,
                px(w),
                px(h),
                SWP_NOACTIVATE,
            );
            let round = px(if self.expanded { 42 } else { 54 });
            let region = CreateRoundRectRgn(0, 0, px(w) + 1, px(h) + 1, round, round);
            if SetWindowRgn(self.hwnd, Some(region), true) == 0 {
                let _ = DeleteObject(region.into());
            }
            let font = |height, weight| {
                CreateFontW(
                    -px(height),
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    0,
                    w!("Segoe UI"),
                )
            };
            let normal = font(14, 500);
            let small = font(12, 400);
            let allow = self.consent.is_some();
            let idle = self.idle();
            set(self.scope, &self.scope_label());
            set(
                self.expand,
                if self.expanded {
                    "Collapse command box"
                } else {
                    "Type a command"
                },
            );
            set(self.send, if allow { "Allow" } else { "Send" });
            for (child, x, y, cw, ch, visible) in [
                (self.mic, 8, 8, 38, 38, true),
                (self.status, 56, 9, w - 147, 19, true),
                (self.scope, 56, 28, w - 147, 17, true),
                (self.expand, w - 84, 10, 35, 35, true),
                (self.stop, w - 43, 10, 35, 35, true),
                (self.task, 21, 61, 297, 22, self.expanded && !allow),
                (
                    self.send,
                    if allow { 313 } else { 353 },
                    58,
                    if allow { 70 } else { 31 },
                    31,
                    self.expanded,
                ),
                (self.reply, 18, 105, 362, 83, reply),
            ] {
                let _ = MoveWindow(child, px(x), px(y), px(cw), px(ch), false);
                let face = if child == self.scope { small } else { normal };
                SendMessageW(child, WM_SETFONT, Some(WPARAM(face.0 as usize)), None);
                let _ = ShowWindow(child, if visible { SW_SHOWNA } else { SW_HIDE });
            }
            set(self.mic, if self.playback.is_some() { "Interrupt speech" } else if self.pause.is_some() { "Pause microphone" } else { "Start microphone" });
            let _ = EnableWindow(self.mic, idle || self.pause.is_some() || self.playback.is_some());
            let _ = EnableWindow(self.expand, idle || self.pause.is_some());
            for control in [self.scope, self.task, self.send] {
                let _ = EnableWindow(control, idle || (allow && control == self.send));
            }
            for old in [self.font, self.small] {
                if !old.is_invalid() {
                    let _ = DeleteObject(old.into());
                }
            }
            self.font = normal;
            self.small = small;
            let _ = RedrawWindow(
                Some(self.hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_ERASE,
            );
        }
    }

    fn start(&mut self, mic: bool) {
        if !self.idle() {
            return;
        }
        let mode = self.mode;
        if mode != 3 && self.app.is_empty() {
            self.pick();
            if self.mode != mode || self.app.is_empty() {
                return;
            }
        }
        let words = if mic {
            "/talk".into()
        } else {
            get(self.task).trim().to_owned()
        };
        if words.is_empty() {
            return;
        }
        if self.follow.is_none() && (words == "/history" || words == "/speak" || words.starts_with("/save ")) {
            self.notice("Run a task first. These commands use the previous turn.");
            return;
        }
        if let Some(sender) = self.follow.take() {
            if !self.restore_target(mode == 3) {
                self.follow = Some(sender);
                self.notice("Bring the target window forward and try again.");
                return;
            }
            if !mic {
                set(self.task, "");
            }
            self.expanded = false;
            set(self.reply, "");
            set(self.status, if mic { "Starting mic" } else { "Working" });
            self.layout();
            if sender.send(words).is_err() {
                self.notice("Session ended. Please retry.");
            }
            return;
        }
        let mut flags = vec![
            "--mode".into(),
            MODES[mode].into(),
            "--seconds".into(),
            if mode == 3 { u64::MAX.to_string() } else { "300".into() },
            "--text".into(),
            words,
            "--brain".into(),
            std::env::var("TERRA_BRAIN").unwrap_or_else(|_| freefall_client_core::protocol::DEFAULT_BRAIN_URL.into()),
        ];
        if mode != 3 {
            flags.extend(["--private".into(), self.app.clone()]);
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
        set(self.status, if mic { "Starting mic" } else { "Starting" });
        set(self.reply, "");
        if !mic {
            set(self.task, "");
        }
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let port = freefall_client_core::transport::loopback_addr(&args.brain).ok().map(|a| a.port());
        let interruptible = self.interruptible;
        let cloud = self.cloud;
        let cancelled = stop.clone();
        let worker = std::thread::spawn(move || {
            let reply = tx.clone();
            let prompt = tx.clone();
            let task_stop = cancelled.clone();
            let (speech, playback) = std::sync::mpsc::sync_channel::<(String, Sender<Result<(), String>>, Arc<AtomicBool>)>(1);
            let speech_stop = cancelled.clone();
            let speech_ui = tx.clone();
            let audio = std::thread::spawn(move || {
                let init = super::init();
                let mut voice = super::audio::BarVoice::new(cloud);
                while let Ok((words, done, cancel)) = playback.recv() {
                    let _ = speech_ui.send(Update::Speaking(cancel.clone()));
                    let result = init.clone().and_then(|()| {
                        voice.speak(&words, || {
                            let _ = speech_ui.send(Update::LocalVoice);
                        }, || cancel.load(Ordering::Acquire) || speech_stop.load(Ordering::Acquire))
                    });
                    let _ = speech_ui.send(Update::Silent);
                    let _ = done.send(result);
                }
                if init.is_ok() {
                    // SAFETY: this worker owns the matching COM initialization.
                    unsafe { windows::Win32::System::Com::CoUninitialize() };
                }
            });
            let frontend = crate::WindowFrontend {
                stop: task_stop,
                events: Box::new(move |e| {
                    if let FrontendEvent::CheckInterrupt(check) = e {
                        let _ = check.send(interruptible);
                    } else if let FrontendEvent::TaskFinished(id) = e {
                        if port.and_then(|p| needs_reply(p, id)) == Some(true) {
                            let _ = reply.send(Update::NeedsReply);
                        }
                    } else if let FrontendEvent::Speak { words, done, cancel } = e {
                        let _ = speech.try_send((words, done, cancel));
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
            let result = crate::run_real_frontend(&args, Some(frontend), |_| {});
            let _ = audio.join();
            let _ = tx.send(Update::Finished(result));
        });
        self.job = Some((stop, rx, worker));
        self.layout();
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
            !required || (!self.previous.is_invalid() && GetForegroundWindow() == self.previous)
        }
    }

    fn cancel(&mut self) {
        self.follow.take();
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
        self.phase = (self.phase + 1) % 60;
        if self.job.is_some() && self.phase % 2 == 0 && !self.idle() {
            unsafe {
                let _ = InvalidateRect(Some(self.status), None, false);
            }
        }
        if self.idle() {
            let current = unsafe { GetForegroundWindow() };
            if current != self.hwnd && !current.is_invalid() {
                self.previous = current;
            }
        }
        while let Some((_, rx, _)) = self.job.as_ref() {
            let update = match rx.try_recv() {
                Ok(update) => update,
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Update::Finished(Err("Session worker exited".into()))
                }
            };
            let cancelled = self
                .job
                .as_ref()
                .is_some_and(|(stop, _, _)| stop.load(Ordering::Acquire));
            if cancelled && !matches!(update, Update::Finished(_)) {
                continue;
            }
            match update {
                Update::Event(FrontendEvent::Scope(app)) => {
                    self.app = app;
                    self.layout();
                }
                Update::Event(FrontendEvent::VoiceActivity(active)) => {
                    set(self.status, if active { "Hearing you" } else { "Listening" });
                }
                Update::Event(FrontendEvent::Progress(label)) => {
                    // The brain also emits Listening for typed tasks. Only the local mic knows readiness.
                    if self.playback.is_none() && !matches!(label.as_str(), "Listening" | "Paused" | "Voice paused") {
                        set(self.status, &label);
                    }
                }
                Update::Event(FrontendEvent::Preparing) => set(self.status, "Starting mic"),
                Update::Event(FrontendEvent::Listening(tx)) => {
                    self.pause = Some(tx);
                    set(self.status, if self.question { "Reply by mic" } else { "Listening" });
                    self.layout();
                }
                Update::Event(FrontendEvent::Paused(tx)) => {
                    self.follow = Some(tx);
                    set(self.status, "Paused");
                    self.expanded = self.edit_after_pause;
                    self.transition = None;
                    self.layout();
                    if self.expanded {
                        unsafe {
                            let _ = SetForegroundWindow(self.hwnd);
                            let _ = SetFocus(Some(self.task));
                        }
                    }
                }
                Update::NeedsReply => self.question = true,
                Update::Event(FrontendEvent::TaskFinished(_)) => {}
                Update::Event(FrontendEvent::Working) => {
                    self.question = false;
                    self.pause = None;
                    set(self.status, "Working");
                    self.layout();
                }
                Update::LocalVoice => set(self.status, "Local voice"),
                Update::Event(FrontendEvent::CheckInterrupt(_)) => {}
                Update::Speaking(cancel) => {
                    self.playback = Some(cancel);
                    set(self.status, "Speaking");
                    self.layout();
                }
                Update::Silent => {
                    self.playback = None;
                    self.layout();
                }
                Update::Event(FrontendEvent::Speak { .. }) => {}
                Update::Event(FrontendEvent::Transcript(words)) => self.notice(&words),
                Update::Event(FrontendEvent::Notice(message)) => self.notice(&message),
                Update::Event(FrontendEvent::FollowUp(send)) => {
                    self.follow = Some(send);
                    set(self.status, if self.question { "Reply needed" } else { "Your turn" });
                    self.expanded = true;
                    self.layout();
                }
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
                    self.playback = None;
                    self.question = false;
                    let cancelled = cancelled
                        || result.as_ref().err().map(String::as_str)
                            == Some(freefall_client_core::session::STOPPED_DURING_PROMPT);
                    if let Some((_, _, worker)) = self.job.take() {
                        let _ = worker.join();
                    }
                    self.pause = None;
                    self.consent = None;
                    self.follow = None;
                    if !get(self.reply).is_empty() && !cancelled {
                        self.expanded = true;
                    }
                    self.layout();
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
        if msg == WM_DRAWITEM && lp.0 != 0 {
            paint_button(&*(lp.0 as *const DRAWITEMSTRUCT));
            return LRESULT(1);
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
                    WM_TIMER if wp.0 == 2 => bar.layout(),
                    WM_TIMER => bar.tick(),
                    WM_NCHITTEST => {
                        let mut point = POINT {
                            x: lp.0 as i16 as i32,
                            y: (lp.0 >> 16) as i16 as i32,
                        };
                        if ScreenToClient(hwnd, &mut point).as_bool() {
                            let child = ChildWindowFromPointEx(hwnd, point, CWP_SKIPINVISIBLE);
                            if child == hwnd || child == bar.status {
                                return Some(LRESULT(HTCAPTION as isize));
                            }
                        }
                        return None;
                    }
                    WM_MOVING if lp.0 != 0 => {
                        let rect = &*(lp.0 as *const RECT);
                        bar.anchor = Some(POINT { x: (rect.left + rect.right) / 2, y: rect.bottom });
                        return Some(LRESULT(1));
                    }
                    WM_EXITSIZEMOVE => {
                        let mut rect = RECT::default();
                        if GetWindowRect(hwnd, &mut rect).is_ok() {
                            bar.anchor = Some(POINT { x: (rect.left + rect.right) / 2, y: rect.bottom });
                        }
                        bar.layout();
                    }
                    RELOCATE => bar.layout_at(true),
                    WM_ERASEBKGND => return Some(LRESULT(1)),
                    WM_PAINT => {
                        let mut ps = PAINTSTRUCT::default();
                        let dc = BeginPaint(hwnd, &mut ps);
                        let mut rect = RECT::default();
                        let _ = GetClientRect(hwnd, &mut rect);
                        let px = |n| n * GetDpiForWindow(hwnd) as i32 / 96;
                        FillRect(dc, &rect, bar.black);
                        rounded(
                            dc,
                            rect,
                            px(if bar.expanded { 21 } else { 27 }),
                            BLACK,
                            COLORREF(0x3b3939),
                        );
                        if bar.expanded {
                            let panel = RECT {
                                left: px(8),
                                top: px(53),
                                right: rect.right - px(8),
                                bottom: px(94),
                            };
                            rounded(dc, panel, px(14), INPUT, COLORREF(0x3f3c3c));
                            if bar.consent.is_some() {
                                let mut title: Vec<u16> = "Share with the planner?".encode_utf16().collect();
                                let mut label = RECT { left: px(20), ..panel };
                                SetBkMode(dc, TRANSPARENT);
                                SetTextColor(dc, WHITE);
                                let old = SelectObject(dc, bar.font.into());
                                DrawTextW(dc, &mut title, &mut label, DT_VCENTER | DT_SINGLELINE);
                                SelectObject(dc, old);
                            }
                        }
                        let _ = EndPaint(hwnd, &ps);
                    }
                    WM_DPICHANGED => bar.layout(),
                    WM_MOUSEACTIVATE if !bar.expanded || !bar.idle() => {
                        return Some(LRESULT(MA_NOACTIVATE as isize));
                    }
                    WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                        let dc = HDC(wp.0 as _);
                        SetTextColor(dc, WHITE);
                        if HWND(lp.0 as _) == bar.task {
                            SetBkColor(dc, INPUT);
                            return Some(LRESULT(bar.field.0 as isize));
                        }
                        SetBkColor(dc, BLACK);
                        return Some(LRESULT(bar.black.0 as isize));
                    }
                    WM_COMMAND => match wp.0 & 0xffff {
                        MIC if bar.playback.is_some() => {
                            if let Some(cancel) = &bar.playback {
                                cancel.store(true, Ordering::Release);
                                set(bar.status, "Interrupted");
                            }
                        }
                        MIC | EXPAND if bar.pause.is_some() => {
                            bar.edit_after_pause = wp.0 & 0xffff == EXPAND;
                            if let Some(tx) = bar.pause.take() {
                                let _ = tx.send(());
                            }
                            bar.layout();
                        }
                        MIC => bar.start(true),
                        EXPAND if bar.idle() => {
                            bar.toggle();
                            if bar.expanded && bar.idle() {
                                let _ = SetForegroundWindow(hwnd);
                                let _ = SetActiveWindow(hwnd);
                                let _ = SetFocus(Some(bar.task));
                            } else if !bar.expanded {
                                bar.restore_target(false);
                            }
                        }
                        STOP => bar.cancel(),
                        SEND if bar.consent.is_some() => {
                            let accepted = bar.restore_target(bar.mode == 3);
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
                        MODE => bar.pick(),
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

fn create() -> Result<HWND, String> {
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
        Ok(hwnd)
    }
}

pub fn run() -> Result<(), String> {
    let hwnd = create()?;
    unsafe {
        if let Err(error) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
            let _ = DestroyWindow(hwnd);
            return Err(format!("Could not exclude the voice bar from capture: {error}"));
        }
        let mut bar = Bar::new(hwnd)?;
        bar.layout();
        HANDLE.store(hwnd.0 as isize, Ordering::Release);
        BAR.with(|state| *state.borrow_mut() = Some(bar));
        SetTimer(Some(hwnd), 1, 50, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let task_key = msg.message == WM_KEYDOWN
                && BAR.with(|slot| {
                    let slot = slot.borrow();
                    slot.as_ref().is_some_and(|bar| msg.hwnd == bar.task && bar.idle())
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
            HANDLE.store(0, Ordering::Release);
            let _ = KillTimer(Some(hwnd), 1);
            let _ = DestroyWindow(hwnd);
            let _ = DeleteObject(bar.small.into());
            let _ = DeleteObject(bar.field.into());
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
    fn drag_anchor_survives_expansion_and_clamps_to_work_area() {
        let area = RECT { left: -1280, top: 0, right: 0, bottom: 720 };
        let anchor = POINT { x: -500, y: 400 };
        assert_eq!(position(area, anchor, 275, 54), POINT { x: -637, y: 346 });
        assert_eq!(position(area, anchor, 398, 202), POINT { x: -699, y: 198 });
        assert_eq!(position(area, POINT { x: -50, y: 50 }, 398, 202), POINT { x: -398, y: 0 });
    }

    #[test]
    #[ignore = "Windows desktop layout check on synthetic data"]
    fn render_voice_bar() {
        use std::time::{Duration, Instant};
        let hwnd = create().unwrap();
        unsafe {
            let mut bar = Bar::new(hwnd).unwrap();
            bar.mode = 3;
            set(bar.status, "Listening");
            set(bar.task, "Compare reviews of Doomsday");
            bar.layout();
            BAR.with(|state| *state.borrow_mut() = Some(bar));
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let until = Instant::now() + Duration::from_secs(10);
            let mut expanded = false;
            while Instant::now() < until {
                let mut message = MSG::default();
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    if message.message == WM_QUIT {
                        break;
                    }
                    if message.message != WM_COMMAND
                        && message.message != WM_LBUTTONDOWN
                        && message.message != WM_LBUTTONUP
                    {
                        DispatchMessageW(&message);
                    }
                }
                if !expanded && until.duration_since(Instant::now()) < Duration::from_secs(5) {
                    expanded = true;
                    BAR.with(|state| {
                        let mut slot = state.borrow_mut();
                        let bar = slot.as_mut().unwrap();
                        bar.expanded = true;
                        bar.layout();
                        assert_eq!(get(bar.task), "Compare reviews of Doomsday");
                    });
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            BAR.with(|state| {
                state.borrow_mut().take();
            });
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn icons_draw_visible_marks_at_normal_and_high_dpi() {
        for size in [24, 36, 48] {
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
