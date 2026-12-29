//! Optional native window. The task thread owns all capture, input and brain state.
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetActiveWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use freefall_client_core::runner::{self, FrontendEvent};

const MIC: usize = 101;
const EXPAND: usize = 102;
const STOP: usize = 103;
const SEND: usize = 104;
const MODE: usize = 105;
const MODEL: usize = 109;
const NAVY: COLORREF = COLORREF(0x29170c);
const CORAL: COLORREF = COLORREF(0x6659ef);
const CONTROL: COLORREF = COLORREF(0x3c2412);
const INPUT: COLORREF = COLORREF(0x331c10);
const MUTED: COLORREF = COLORREF(0xdec4b0);
const NAMES: [&str; 4] = ["Preview", "Guide", "Background", "Drive"];
const BLUE: COLORREF = COLORREF(0xff6a12);
const WHITE: COLORREF = COLORREF(0xfff9f4);
const STATUS: usize = 107;
const MODES: [&str; 4] = ["dry-run", "guide", "background", "drive"];
#[derive(Clone, Copy, PartialEq, Eq)]
enum Picker { Combined, Mode, Target }

unsafe fn fill_picker(menu: HMENU, picker: Picker, mode: usize, app: &str, apps: &std::collections::BTreeSet<String>,
    interruptible: bool) {
    unsafe {
        let checked = |yes| if yes { MF_CHECKED } else { MF_STRING };
        if picker != Picker::Target {
            for (index, name) in NAMES.iter().enumerate() {
                let _ = AppendMenuW(menu, checked(mode == index), index + 1, &HSTRING::from(*name));
            }
        }
        if picker != Picker::Mode {
            if picker == Picker::Combined { let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()); }
            for (i, name) in apps.iter().enumerate() {
                let _ = AppendMenuW(menu, checked(mode != 3 && name == app), 10 + i,
                    &HSTRING::from(name.replace('&', "&&")));
            }
        }
        if picker == Picker::Combined {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, checked(!interruptible), 8, w!("Take turns"));
            let _ = AppendMenuW(menu, checked(interruptible), 9, w!("Interrupt by voice (/talk, echo control required)"));
            let _ = AppendMenuW(menu, MF_STRING, 5, w!("Exit Dew"));
        }
    }
}

#[derive(Clone, Copy)]
enum Icon {
    Microphone,
    Pause,
    Resume,
    Speaker,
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
                return Err("Dew is covering this target".into());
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

fn fade(alpha: f32) -> COLORREF {
    let channel = |shift: u32| {
        let a = ((NAVY.0 >> shift) & 255) as f32;
        let b = ((BLUE.0 >> shift) & 255) as f32;
        ((a+(b-a)*alpha) as u32) << shift
    };
    COLORREF(channel(0)|channel(8)|channel(16))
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
            let brush = CreateSolidBrush(NAVY);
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
            let px = |n| n * size / 19;
            let x = extent.cx + px(9);
            let y = size / 2;
            let tick = if motion_enabled() { phase } else { 0 };
            let dot = |x, h, color| rounded(dc, RECT { left:x, right:x+px(3), top:y-h/2, bottom:y+(h+1)/2 }, px(2), color, color);
            match label.as_str() {
                "Hearing you" => for (i,h) in [5,11,14,8,4].into_iter().enumerate() {
                    dot(x+px(i as i32*5), px(if tick==0 {h} else {4+(h+tick+i as i32*2)%11}), BLUE);
                },
                "Thinking" => for i in 0..3 {
                    let t = (tick-i*3) as f32 * std::f32::consts::TAU/24.;
                    dot(x+px(i*6),px(4),fade(0.62+0.38*t.cos()));
                },
                "Working" | "Starting mic" | "Starting task" | "Stopping" | "Loading Turbo" | "Loading Shunya" => {
                    let pen = CreatePen(PS_SOLID,px(2),BLUE);
                    let prev = SelectObject(dc,pen.into());
                    let points: Vec<_> = (0..26).map(|i| {
                        let t = (tick*2+i) as f32 * std::f32::consts::TAU/32.;
                        POINT { x:x+px(6)+(px(5) as f32*t.cos()) as i32, y:y+(px(5) as f32*t.sin()) as i32 }
                    }).collect();
                    let _ = Polyline(dc,&points);
                    SelectObject(dc,prev);
                    let _ = DeleteObject(pen.into());
                }
                "Done" | "Stopped" | "Error" | "Blocked" => {
                    let symbol = match label.as_str() { "Done"=>"\u{2713}", "Stopped"=>"\u{25a0}", _=>"!" };
                    SetTextColor(dc,BLUE);
                    let mut box_ = RECT {left:x,..rect};
                    DrawTextW(dc,&mut symbol.encode_utf16().collect::<Vec<_>>(),&mut box_,DT_SINGLELINE|DT_VCENTER);
                }
                _ => {}
            }
            SelectObject(dc, old);
        }
        return;
    }
    let primary = matches!(id, MIC | SEND);
    let fill = if primary {
        BLUE
    } else if matches!(id, STOP | MODEL) {
        CONTROL
    } else {
        NAVY
    };
    unsafe {
        let base = CreateSolidBrush(if id == SEND { INPUT } else { NAVY });
        FillRect(dc, &rect, base);
        let _ = DeleteObject(base.into());
        rounded(dc, rect, size / 2, fill, if focus { WHITE } else { fill });
        let icon = match id {
            MIC if label.starts_with("Pause") => Icon::Pause,
            MIC if label.starts_with("Resume") => Icon::Resume,
            MIC if label.starts_with("Interrupt") => Icon::Speaker,
            MIC => Icon::Microphone,
            EXPAND if label.starts_with("Collapse") => Icon::Collapse,
            EXPAND => Icon::Keyboard,
            STOP if label != "Decline" => Icon::Stop,
            SEND if label == "Send" => Icon::Send,
            _ => {
                let mut title: Vec<u16> = label.strip_prefix("Speech recognition: ").unwrap_or(&label).encode_utf16().collect();
                if matches!(id,MODE|MODEL) && !label.starts_with("Always") {
                    title.extend("  \u{2304}".encode_utf16());
                }
                let font = SendMessageW(item.hwndItem, WM_GETFONT, None, None);
                let old = SelectObject(dc, HGDIOBJ(font.0 as _));
                SetTextColor(dc, if primary { WHITE } else if id == STOP { CORAL } else { MUTED });
                SetBkMode(dc, TRANSPARENT);
                let align = if primary || id == MODEL || id == STOP { DT_CENTER } else { DT_LEFT };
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
        let side = size * (if item.itemState.0 & ODS_SELECTED.0 != 0 { 49 } else { 58 }) / 100;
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
            Icon::Microphone | Icon::Resume | Icon::Pause | Icon::Speaker | Icon::Send => (BLUE, WHITE),
            Icon::Stop => (CONTROL, CORAL),
            _ => (NAVY, WHITE),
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
            Icon::Pause => {
                SelectObject(dc, solid.into());
                for x in [7,15] { let _ = RoundRect(dc,scale(x),scale(6),scale(x+2),scale(18),scale(1),scale(1)); }
            }
            Icon::Resume => {
                SelectObject(dc,solid.into());
                let _ = Polygon(dc,&[POINT{x:scale(8),y:scale(5)},POINT{x:scale(19),y:scale(12)},POINT{x:scale(8),y:scale(19)}]);
            }
            Icon::Speaker => {
                line(&[(3,9),(6,9),(11,5),(11,19),(6,15),(3,15),(3,9)]);
                let tick = BAR.with(|s| s.try_borrow().ok().and_then(|v| v.as_ref().map(|v| v.phase)).unwrap_or(0));
                for (offset,points) in [(0.,[(15,9),(16,12),(15,15)]),(0.38,[(18,6),(21,12),(18,18)])] {
                    let t = (tick as f32/20.-offset)*std::f32::consts::PI;
                    let color = if motion_enabled() {fade(0.385-0.385*t.cos())} else {NAVY};
                    let arc = CreatePen(PS_SOLID,(size/13).max(1),color);
                    SelectObject(dc,arc.into());
                    line(&points);
                    SelectObject(dc,pen.into());
                    let _ = DeleteObject(arc.into());
                }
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
    Consent(String, Sender<Option<&'static str>>),
    Finished(Result<(), String>),
    Speaking(Arc<AtomicBool>),
    Silent,
}

// Display only. The original sentence goes to Libra, never back into the command parser.
fn display_reply(words: &str) -> String {
    if !words.contains(|c| matches!(c, 'ऀ'..='ॿ')) { return words.to_owned(); }
    let vowels = "अआइईउऊएऐओऔािीुूेैोौृॉ";
    let consonants = "कखगघङचछजझञटठडढणतथदधनपफबभमयरलवशषसहड़ढ़";
    let mut result = String::new();
    let mut chars = words.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(i) = consonants.chars().position(|x| x == ch) {
            result.push_str("k kh g gh n ch chh j jh n t th d dh n t th d dh n p f b bh m y r l v sh sh s h d dh"
                .split_whitespace().nth(i).unwrap_or(""));
            if chars.peek().is_some_and(|&c| consonants.contains(c) || "ंँ".contains(c)) {
                result.push('a');
            }
        } else if let Some(i) = vowels.chars().position(|x| x == ch) {
            result.push_str("a aa i ee u oo e ai o au aa i ee u oo e ai o au ri o".split_whitespace().nth(i).unwrap_or(""));
        } else {
            match ch {
                'ं' | 'ँ' => result.push('n'),
                '।' => result.push('.'),
                '्' | '़' => {}
                _ => result.push(ch),
            }
        }
    }
    result
}

#[test]
fn bar_display_leaves_english_and_numbers_intact() {
    assert_eq!(display_reply("मैं Chrome 42"), "main Chrome 42");
}

mod terra;
mod host;
mod feedback;
mod planners;
struct Bar {
    account: super::memory::Account,
    feedback: feedback::Feedback,
    planners: planners::Planners,
    native: bool,
    view: Option<terra::View>,
    hwnd: HWND,
    mic: HWND,
    models: HWND,
    first_use: bool,
    verified: bool,
    blocked: bool,
    activity: String,
    expand: HWND,
    stop: HWND,
    send: HWND,
    playback: Option<Arc<AtomicBool>>,
    interruptible: Arc<AtomicBool>,
    question: bool,
    finished_reply: bool,
    transcript: String,
    sound: bool,
    show_transcript: bool,
    model: Option<&'static str>,
    recognizers: [bool; 2],
    loading: Option<std::sync::mpsc::Receiver<(Option<&'static str>, &'static str)>>,
    voice: Arc<std::sync::Mutex<super::audio::BarVoice>>,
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
    approval: Option<(String, Sender<runner::ApprovalInput>, bool)>,
    consent: Option<Sender<Option<&'static str>>>,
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
            WS_CHILD | WS_DISABLED | style,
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
    if get(hwnd) == text { return; }
    unsafe {
        let _ = SetWindowTextW(hwnd, &HSTRING::from(text));
        if GetDlgCtrlID(hwnd) == STATUS as i32 {
            windows::Win32::UI::Accessibility::NotifyWinEvent(EVENT_OBJECT_NAMECHANGE,hwnd,OBJID_CLIENT.0,0);
        }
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
                Some(LPARAM(w!("Ask Dew").as_ptr() as isize)),
            );
            SendMessageW(task, 0x00c5, Some(WPARAM(2000)), None);
            Ok(Self {
                native: false,
                view: None,
                account: Default::default(),
                feedback: Default::default(),
                planners: Default::default(),
                hwnd,
                mic: button(w!("Mic"), MIC)?,
                models: button(w!("Speech recognition"), MODEL)?,
                first_use: !super::audio::preference().is_some_and(|path| path.is_file()),
                verified: false,
                blocked: false,
                activity: String::new(),
                expand: button(w!("Type"), EXPAND)?,
                stop: button(w!("Stop"), STOP)?,
                send: button(w!("Send"), SEND)?,
                app: String::new(),
                playback: None,
                interruptible: Arc::new(AtomicBool::new(true)),
                question: false,
                finished_reply: false,
                transcript: String::new(),
                sound: true,
                show_transcript: true,
                model: None,
                recognizers: ["turbo", "shunya"].map(super::audio::available),
                loading: None,
                voice: Arc::new(std::sync::Mutex::new(super::audio::BarVoice::new())),
                mode: 3,
                anchor: None,
                transition: None,
                follow: None,
                pause: None,
                edit_after_pause: false,
                small: HFONT::default(),
                field: CreateSolidBrush(INPUT),
                phase: 0,
                task,
                status: child(hwnd, w!("STATIC"), w!("Dew"), WINDOW_STYLE(13), STATUS)?,
                scope: button(w!("Drive"), MODE)?,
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
                black: CreateSolidBrush(NAVY),
                job: None,
                approval: None,
                consent: None,
                closing: false,
            })
        }
    }

    fn keyboard(&mut self) {
        super::audio::unload();
        self.model = None;
        set(self.status, "Ready");
        self.layout();
    }

    fn load_model(&mut self, name: &'static str) {
        if self.planners.busy() { return; }
        if self.loading.is_some() || self.model == Some(name) { return; }
        let (tx, rx) = channel();
        self.loading = Some(rx);
        set(self.status, if name == "turbo" { "Loading Turbo" } else { "Loading Shunya" });
        // Reserve the recognizer first. Libra checks remaining VRAM before warming.
        let voice = self.voice.clone();
        std::thread::spawn(move || {
            if let Ok(mut v) = voice.lock() { v.stop(); }
            let _ = tx.send(super::audio::switch(name));
        });
        self.layout();
    }

    fn idle(&self) -> bool {
        self.loading.is_none() && (self.job.is_none() || self.follow.is_some())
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

    fn pick_model(&mut self) {
        if !self.idle() { return; }
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            for (id,name,title) in [(1,"turbo","Whisper Large V3 Turbo"), (2,"shunya","Shunya")] {
                let flag = if self.model == Some(name) { MF_CHECKED } else { MF_STRING };
                let _ = AppendMenuW(menu,flag,id,&HSTRING::from(title));
            }
            let mut rect = RECT::default();
            let _ = GetWindowRect(if self.view.is_some() {self.hwnd} else {self.models},&mut rect);
            let _ = SetForegroundWindow(self.hwnd);
            let id = TrackPopupMenu(menu,TPM_RETURNCMD|TPM_NONOTIFY|TPM_BOTTOMALIGN,rect.left,rect.top,None,self.hwnd,None).0;
            let _ = DestroyMenu(menu);
            if id != 0 { self.load_model(if id == 1 { "turbo" } else { "shunya" }); }
            self.restore_target(false);
        }
    }

    fn apps() -> std::collections::BTreeSet<String> {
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
        apps
    }

    fn selection_changed(&mut self, before: (usize, String)) {
        if before != (self.mode, self.app.clone()) {
            self.follow.take();
            if self.view.is_none() { self.expanded = !get(self.task).is_empty(); }
            set(self.reply, "");
            set(self.status, "Ready");
            self.layout();
        }
        self.restore_target(false);
    }

    fn pick(&mut self, picker: Picker) {
        if !self.idle() || (picker == Picker::Target && self.mode == 3) {
            return;
        }
        let apps = Self::apps();
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            fill_picker(menu, picker, self.mode, &self.app, &apps, self.interruptible.load(Ordering::Acquire));
            let mut pos = RECT::default();
            let _ = GetWindowRect(if self.view.is_some() {self.hwnd} else {self.scope}, &mut pos);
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
                self.interruptible.store(id == 9,Ordering::Release);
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
            self.selection_changed(before);
        }
    }

    fn command(&mut self, id: usize) {
        let hwnd = self.hwnd;
        unsafe {
            match id {
                MIC if self.playback.is_some() => {
                    if let Some(cancel) = &self.playback {
                        cancel.store(true, Ordering::Release);
                        set(self.status, "Interrupted");
                    }
                }
                MIC | EXPAND if self.pause.is_some() => {
                    self.edit_after_pause = id == EXPAND;
                    if let Some(tx) = self.pause.take() {
                        let _ = tx.send(());
                    }
                    self.layout();
                }
                MIC => self.start(true),
                EXPAND if self.idle() => {
                    let front = GetForegroundWindow();
                    if front != hwnd && !front.is_invalid() { self.previous = front; }
                    self.toggle();
                    if self.expanded && self.idle() {
                        let _ = SetForegroundWindow(hwnd);
                        let _ = SetActiveWindow(hwnd);
                        if let Some(view) = &self.view { view.focus(); } else { let _ = SetFocus(Some(self.task)); }
                    } else if !self.expanded {
                        self.restore_target(false);
                    }
                }
                STOP => self.cancel(),
                SEND | MODEL if self.consent.is_some() => {
                    let accepted = self.restore_target(self.mode == 3);
                    if let Some(answer) = self.consent.take() {
                        let _ = answer.send(accepted.then_some(if id == MODEL { "always" } else { "once" }));
                    }
                    set(self.send, "Send");
                    let _ = EnableWindow(self.send, false);
                    self.expanded = false;
                    set(self.reply, "");
                    self.layout();
                }
                SEND => self.start(false),
                MODEL => self.pick_model(),
                MODE => self.pick(Picker::Combined),
                _ => {},
            }
        }
    }

    fn toggle(&mut self) {
        if self.expanded { self.account.dismiss(); }
        self.expanded = !self.expanded;
        self.transition = (self.native && motion_enabled()).then(|| (std::time::Instant::now(), self.expanded));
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

    fn close_approval(&mut self) {
        if self.approval.take().is_some() {
            super::monitor::review(None);
            self.restore_target(false);
            set(self.reply, "");
        }
    }

    fn use_native(&mut self) {
        self.close_approval();
        self.view = None; // Close WebView2 before exposing any native controls.
        self.native = true;
        unsafe {
            let _ = EnableWindow(self.status, true);
            let _ = EnableWindow(self.reply, true);
        }
        self.layout();
    }

    fn layout_at(&mut self, relocate: bool) {
        set(self.scope, &self.scope_label());
        if let Some(view) = &self.view {
            view.layout(self.hwnd, &mut self.anchor, relocate);
        }
        if !self.native {
            return;
        }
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
            let w = 334 + (68.0 * progress).round() as i32;
            let reply = self.expanded && !get(self.reply).is_empty();
            let extra = if self.consent.is_some() { 304.0 } else if get(self.reply).is_empty() { 48.0 } else { 148.0 };
            let h = 62 + (extra * progress).round() as i32;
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
            let round = px(if self.expanded { 42 } else { 62 });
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
            let normal = font(15, 600);
            let small = font(12, 400);
            let allow = self.consent.is_some();
            let idle = self.idle();
            set(self.models,match self.model {Some("turbo")=>"Speech recognition: Turbo",Some("shunya")=>"Speech recognition: Shunya",_=>"Speech recognition: Select"});
            set(self.stop,if allow {"Decline"} else {"Stop"});
            if allow { set(self.models,"Always allow for this provider"); }
            let _ = EnableWindow(self.models,idle || allow);
            let _ = EnableWindow(self.stop,!self.job.as_ref().is_some_and(|j| j.0.load(Ordering::Acquire)));
            set(
                self.expand,
                if self.expanded {
                    "Collapse command box"
                } else {
                    "Type a command"
                },
            );
            set(self.send, if allow { "Allow once" } else { "Send" });
            for (child, x, y, cw, ch, visible) in [
                (self.mic, 9, 9, 44, 44, true),
                (self.status, 63, 11, w - 202, 20, true),
                (self.scope, 63, 32, w - 202, 18, true),
                (self.models, if allow {8} else {w - 135}, if allow {66} else {14}, if allow {195} else {82}, 34, true),
                (self.expand, w - 47, 13, 36, 36, !allow && self.job.is_none()),
                (self.stop, if allow {207} else {w-47}, if allow {66} else {13}, if allow {85} else {36}, if allow {31} else {36}, allow || self.job.is_some()),
                (self.task, 21, 69, 317, 22, self.expanded && !allow),
                (self.send, if allow {294} else {353},66,if allow {97} else {31},31,self.expanded),
                (self.reply, 18, 113, 366, if allow {239} else {83}, reply),
            ] {
                let _ = MoveWindow(child, px(x), px(y), px(cw), px(ch), false);
                let face = if child == self.scope || child == self.models { small } else { normal };
                SendMessageW(child, WM_SETFONT, Some(WPARAM(face.0 as usize)), None);
                let _ = ShowWindow(child, if visible { SW_SHOWNA } else { SW_HIDE });
            }
            set(self.mic, if self.playback.is_some() { "Interrupt speech" } else if self.pause.is_some() { "Pause microphone" } else if self.follow.is_some() { "Resume microphone" } else { "Start microphone" });
            let _ = EnableWindow(self.mic, (idle && self.model.is_some()) || self.pause.is_some() || self.playback.is_some());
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

    fn choose_provider(&mut self) {
        self.notice(runner::CHOOSE_PROVIDER);
        unsafe { let _ = PostMessageW(Some(self.hwnd),host::PROVIDERS,WPARAM(0),LPARAM(0)); }
    }

    fn start(&mut self, mic: bool) {
        self.account.dismiss();
        if !self.idle() {
            return;
        }
        self.transcript.clear();
        self.first_use = false;
        self.verified = false;
        self.blocked = false;
        if self.planners.busy() {
            self.notice("Wait for model setup or cancel it in the companion.");
            return;
        }
        let planner = self.planners.selection();
        let vault=self.account.vault();
        if self.planners.required && planner.is_none() {
            self.choose_provider();
            return;
        }
        let mode = self.mode;
        if mode != 3 && self.app.is_empty() {
            if self.view.is_some() {
                set(self.status, "Choose an app");
                self.expanded = true;
                self.layout();
                return;
            }
            self.pick(Picker::Combined);
            if self.mode != mode || self.app.is_empty() || self.loading.is_some() {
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
                self.task_error("Bring the target window forward and try again.");
                return;
            }
            if !mic {
                set(self.task, "");
            }
            self.expanded = false;
            set(self.reply, "");
            set(self.status, if mic { "Starting mic" } else { "Starting task" });
            self.layout();
            if sender.send(words).is_err() {
                self.task_error("Session ended. Please retry.");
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
                self.task_error(&reason);
                return;
            }
        };
        if !self.restore_target(mode == 3) {
            self.task_error("Bring the target window forward and try again.");
            return;
        }
        self.expanded = false;
        set(self.status, if mic { "Starting mic" } else { "Starting task" });
        set(self.reply, "");
        if !mic {
            set(self.task, "");
        }
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let port = freefall_client_core::transport::loopback_addr(&args.brain).ok().map(|a| a.port());
        let learning = self.account.learning();
        let interruptible = self.interruptible.clone();
        let voice = self.voice.clone();
        let cancelled = stop.clone();
        let worker = std::thread::spawn(move || {
            if let Some(p)=&planner && p["revision"].is_string() {
                let check=serde_json::json!({"op":"check","vendor":p["vendor"],"endpoint":p["url"],"expected":p["revision"]});
                if vault.and_then(|call|call(check).ok()).is_none_or(|v|v["revision"]!=p["revision"]){
                    let _=tx.send(Update::Finished(Err("Saved key unavailable or changed. Reconnect in Dew.".into())));
                    return;
                }
            }
            let reply = tx.clone();
            let prompt = tx.clone();
            let task_stop = cancelled.clone();
            let (speech, playback) = std::sync::mpsc::sync_channel::<FrontendEvent>(2);
            let speech_stop = cancelled.clone();
            let speech_ui = tx.clone();
            let audio = std::thread::spawn(move || {
                let init = super::init();
                while let Ok(event) = playback.recv() {
                    let mut voice = voice.lock().unwrap_or_else(|e| e.into_inner());
                    if let FrontendEvent::PrepareSpeech(text) = event {
                        voice.prepare(&text);
                        continue;
                    }
                    let FrontendEvent::Speak { words, ready, done, cancel } = event else { continue };
                    let _ = speech_ui.send(Update::Speaking(cancel.clone()));
                    let result = init.clone().and_then(|()| {
                        voice.speak(&words, ready, || cancel.load(Ordering::Acquire) || speech_stop.load(Ordering::Acquire))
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
                planner,
                stop: task_stop,
                events: Box::new(move |e| {
                    if let FrontendEvent::Learning(tx) = e {
                        let _ = tx.send(learning);
                    } else if let FrontendEvent::CheckInterrupt(check) = e {
                        let _ = check.send(interruptible.load(Ordering::Acquire));
                    } else if let FrontendEvent::TaskFinished(id) = e {
                        let _ = reply.send(Update::Event(FrontendEvent::TaskFinished(id)));
                        if port.and_then(|p| needs_reply(p, id)) == Some(true) {
                            let _ = reply.send(Update::NeedsReply);
                        }
                    } else if matches!(e, FrontendEvent::Speak { .. } | FrontendEvent::PrepareSpeech(_)) {
                        let _ = speech.try_send(e);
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
                            Ok(choice) => return choice.map(String::from),
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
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
        unsafe { SetTimer(Some(self.hwnd), 1, 50, None); }
        self.layout();
    }

    fn task_error(&mut self, text: &str) {
        set(self.status, "Error");
        self.notice(text);
    }

    fn notice(&mut self, text: &str) {
        self.finished_reply = false;
        set(self.reply, text);
        self.expanded = true;
        self.layout();
    }

    fn restore_target(&self, required: bool) -> bool {
        unsafe {
            let saved = self.previous;
            if saved.is_invalid() || !IsWindow(Some(saved)).as_bool() { return !required; }
            if GetForegroundWindow() == self.hwnd {
                let _ = SetForegroundWindow(saved);
            }
            for _ in 0..24 {
                let current = GetForegroundWindow();
                if current == saved { return true; }
                if !current.is_invalid() && current != self.hwnd { return !required; }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            !required
        }
    }

    fn cancel(&mut self) {
        self.close_approval();
        self.account.dismiss();
        super::doodle::takeover();
        self.follow.take();
        if let Some((stop, _, _)) = &self.job {
            stop.store(true, Ordering::Release);
            set(self.status, "Stopping");
            self.pause = None;
            if let Some(playback) = self.playback.take() {
                playback.store(true, Ordering::Release);
            }
        } else {
            set(self.status, "Stopped");
        }
        if let Some(answer) = self.consent.take() {
            let _ = answer.send(None);
        }
        self.layout();
    }

    fn reset_chat(&mut self) {
        self.planners.reset();
        if self.job.is_some() || self.consent.is_some() {
            if let Some(cancel) = &self.playback { cancel.store(true, Ordering::Release); }
            self.cancel();
        } else {
            set(self.status, "Ready");
        }
        self.activity.clear();
        self.question = false;
        self.transcript.clear();
        self.edit_after_pause = false;
        self.app.clear();
        set(self.scope, &self.scope_label());
        set(self.task, "");
        set(self.reply, "");
        set(self.send, "Send");
        self.layout();
    }

    fn tick(&mut self) {
        let epoch = self.account.epoch;
        self.account.poll();
        self.planners.poll();
        if epoch != self.account.epoch { self.reset_chat(); }
        self.phase = (self.phase + 1) % 240;
        if self.native && (self.job.is_some() || self.loading.is_some()) {
            unsafe {
                let _ = InvalidateRect(Some(self.status), None, false);
                if self.playback.is_some() { let _ = InvalidateRect(Some(self.mic), None, false); }
            }
        }
        if let Some(rx) = &self.loading {
            let (model, message) = match rx.try_recv() {
                Ok(result) => result,
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => (None, "Mic unavailable"),
            };
            self.loading = None;
            self.model = model;
            if message == "Ready" || message.ends_with(" ready") {
                set(self.status,"Ready");
                if self.first_use {
                    self.notice("Use the microphone to talk or expand to type. Choose a mode and app before starting. Drive controls the primary screen.");
                }
            } else {
                set(self.status,if model.is_some() {"Check model"} else {"Mic unavailable"});
                self.notice(&format!("{message}. Choose a speech model or type a command."));
            }
            self.first_use = false;
            self.layout();
        }
        if self.idle() {
            let current = unsafe { GetForegroundWindow() };
            if current != self.hwnd && !current.is_invalid() && self.previous != current {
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
                Update::Event(FrontendEvent::Approval(id, prompt, active, tx)) => {
                    if self.consent.is_none() && self.view.as_ref().is_some_and(|v| v.ready && v.fitted)
                        && unsafe { IsWindowVisible(self.hwnd) }.as_bool() {
                        self.previous = unsafe { GetForegroundWindow() };
                        self.approval = Some((id, tx, active));
                        super::monitor::review(Some(self.hwnd.0 as isize));
                        set(self.status, "Approve action?");
                        self.notice(&prompt);
                        if self.job.is_some() && !active {
                            unsafe { let _ = SetForegroundWindow(self.hwnd); }
                            if let Some(view) = &self.view { view.focus(); }
                        }
                    }
                }
                Update::Event(FrontendEvent::ApprovalMic(active)) => {
                    if let Some((_, _, mic)) = &mut self.approval { *mic = active; }
                }
                Update::Event(FrontendEvent::ApprovalClosed) => self.close_approval(),
                Update::Event(FrontendEvent::Learning(_)) => {}
                Update::Event(FrontendEvent::Proposal(p)) => {
                    if self.consent.is_none() && self.account.propose(p) {
                        self.expanded = true;
                        self.layout();
                    }
                }
                Update::Event(FrontendEvent::Recall(request, tx)) => self.account.recall(request, tx),
                Update::Event(FrontendEvent::Scope(app)) => {
                    self.app = app;
                    self.layout();
                }
                Update::Event(FrontendEvent::VoiceActivity(active)) => {
                    if self.playback.is_some() { continue; }
                    if active && !self.question && self.consent.is_none() && self.finished_reply {
                        self.finished_reply = false;
                        set(self.reply, "");
                        self.layout();
                    }
                    set(self.status, if active { "Hearing you" } else { "Listening" });
                }
                Update::Event(FrontendEvent::Progress(label)) => {
                    // The brain also emits Listening for typed tasks. Only the local mic knows readiness.
                    if !matches!(label.as_str(), "Listening" | "Paused" | "Voice paused") {
                        let label = if label == "Waiting for you" { "Checking target".to_owned() } else { label };
                        self.blocked |= label == "Blocked";
                        self.verified |= label == "Done";
                        self.activity = if self.blocked { "Blocked".into() } else { label };
                        if self.playback.is_none() { set(self.status, &self.activity); }
                    }
                }
                Update::Event(FrontendEvent::Preparing) => set(self.status, "Starting mic"),
                Update::Event(FrontendEvent::Listening(tx)) => {
                    self.pause = Some(tx);
                    set(self.status, if self.question { "Reply needed" } else { "Listening" });
                    self.layout();
                }
                Update::Event(FrontendEvent::Paused(tx)) => {
                    self.follow = Some(tx);
                    set(self.status, "Paused");
                    self.expanded = std::mem::take(&mut self.edit_after_pause) || !get(self.task).is_empty();
                    self.transition = None;
                    self.layout();
                    if self.expanded {
                        unsafe {
                            let _ = SetForegroundWindow(self.hwnd);
                            if let Some(view) = &self.view { view.focus(); } else { let _ = SetFocus(Some(self.task)); }
                        }
                    }
                }
                Update::NeedsReply => self.question = true,
                Update::Event(FrontendEvent::TaskFinished(_)) => {
                    if self.consent.is_none() && self.account.check_conflicts() {
                        self.expanded = true;
                        self.layout();
                    }
                }
                Update::Event(FrontendEvent::Working) => {
                    self.question = false;
                    self.pause = None;
                    self.verified = false;
                    self.blocked = false;
                    self.activity = "Working".into();
                    set(self.status, &self.activity);
                    self.layout();
                }
                Update::Event(FrontendEvent::CheckInterrupt(_)) => {}
                Update::Speaking(cancel) => {
                    if self.playback.is_none() { self.activity = get(self.status); }
                    self.playback = Some(cancel);
                    set(self.status, "Speaking");
                    self.layout();
                }
                Update::Silent => {
                    self.playback = None;
                    if matches!(get(self.status).as_str(),"Speaking"|"Interrupted") {
                        set(self.status,if self.verified {"Done"} else if self.blocked {"Blocked"} else if self.activity == "Thinking" || self.activity == "Working" {&self.activity} else {"Ready"});
                    }
                    self.layout();
                }
                Update::Event(FrontendEvent::Speak { .. } | FrontendEvent::PrepareSpeech(_)) => {}
                Update::Event(FrontendEvent::Preview(words) | FrontendEvent::Transcript(words)) => {
                    if self.show_transcript && !self.question && self.consent.is_none() {
                        self.transcript = words;
                        self.expanded = true;
                        self.layout();
                    }
                }
                Update::Event(FrontendEvent::Notice(message)) => self.notice(&message),
                Update::Event(FrontendEvent::FollowUp(send)) => {
                    self.follow = Some(send);
                    set(self.status, if self.question { "Reply needed" } else if self.blocked {"Blocked"} else { "Your turn" });
                    if self.question { set(self.reply,&format!("{}\r\nSpeak or type a reply.",get(self.reply))); }
                    self.expanded = true;
                    self.layout();
                }
                Update::Event(FrontendEvent::Reply(words)) => {
                    let mut reply = get(self.reply);
                    if reply == words { continue; }
                    if !reply.is_empty() {
                        reply.push_str("\r\n");
                    }
                    reply.push_str(&display_reply(&words));
                    self.notice(&reply);
                    self.finished_reply = true;
                }
                Update::Consent(text, answer) => {
                    self.consent = Some(answer);
                    set(self.send, "Allow once");
                    self.notice(&format!("{}\r\n{text}", get(self.scope)));
                    set(self.status, "Share?");
                }
                Update::Finished(result) => {
                    self.playback = None;
                    self.question = false;
                    let cancelled = cancelled
                        || result.as_ref().err().map(String::as_str)
                            == Some(freefall_client_core::session::STOPPED_DURING_PROMPT);
                    unsafe { SetTimer(Some(self.hwnd), 1, 250, None); }
                    if let Some((_, _, worker)) = self.job.take() {
                        let _ = worker.join();
                    }
                    self.pause = None;
                    self.close_approval();
                    self.consent = None;
                    self.follow = None;
                    if cancelled { self.expanded = false; }
                    if !get(self.reply).is_empty() && !cancelled {
                        self.expanded = true;
                    }
                    self.layout();
                    set(
                        self.status,
                        if cancelled {
                            "Stopped"
                        } else if self.blocked {
                            "Blocked"
                        } else if result.is_ok() {
                            if self.verified { "Done" } else { "Ready" }
                        } else {
                            "Error"
                        },
                    );
                    if !cancelled && let Err(reason) = result {
                        if reason == runner::CHOOSE_PROVIDER { self.choose_provider(); } else { self.notice(&reason); }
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
            let item = &*(lp.0 as *const DRAWITEMSTRUCT);
            if IsWindowVisible(item.hwndItem).as_bool() {
                paint_button(item);
            }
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
                    WM_ACTIVATE if wp.0 & 0xffff != 0 && bar.idle() && lp.0 != 0 => {
                        let previous = HWND(lp.0 as _);
                        if previous != hwnd && IsWindow(Some(previous)).as_bool() { bar.previous = previous; }
                        return None;
                    }
                    WM_TIMER if wp.0 == 2 => bar.layout(),
                    WM_TIMER => bar.tick(),
                    WM_NCHITTEST if bar.view.is_some() => return None,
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
                        if !bar.native {
                            FillRect(dc, &rect, HBRUSH(GetStockObject(BLACK_BRUSH).0));
                            let _ = EndPaint(hwnd, &ps);
                            return Some(LRESULT(0));
                        }
                        FillRect(dc, &rect, bar.black);
                        rounded(
                            dc,
                            rect,
                            px(if bar.expanded { 21 } else { 31 }),
                            NAVY,
                            COLORREF(0x60412b),
                        );
                        if bar.expanded {
                            let panel = RECT {
                                left: px(8),
                                top: px(61),
                                right: rect.right - px(8),
                                bottom: px(102),
                            };
                            rounded(dc, panel, px(14), INPUT, COLORREF(0x60412b));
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
                    WM_DPICHANGED | WM_DISPLAYCHANGE => bar.layout(),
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
                        SetBkColor(dc, NAVY);
                        return Some(LRESULT(bar.black.0 as isize));
                    }
                    WM_COMMAND if !bar.native && lp.0 != 0 => return Some(LRESULT(0)),
                    WM_COMMAND if wp.0 >> 16 != 0 => return None,
                    WM_COMMAND => bar.command(wp.0 & 0xffff),
                    terra::MESSAGE => bar.messages(),
                    _ => return None,
                }
                if matches!(msg, WM_TIMER | WM_COMMAND | terra::MESSAGE) { bar.sync_page(); }
                Some(LRESULT(0))
            })
            .ok()
            .flatten();
        handled.unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
    }
}

fn dew_icon() -> Result<HICON, String> {
    unsafe {
        let module = GetModuleHandleW(None).map_err(err)?;
        LoadIconW(Some(HINSTANCE(module.0)), PCWSTR(std::ptr::without_provenance(1)))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION)).map_err(err)
    }
}

fn create() -> Result<HWND, String> {
    use windows::Win32::{System::Com::*,UI::HiDpi::*};
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(err)?;
    }
    // SAFETY: this thread owns the window and pumps its messages until its worker exits.
    unsafe {
        let module = GetModuleHandleW(None).map_err(err)?;
        let class = w!("TerraVoiceBar");
        if RegisterClassW(&WNDCLASSW {
            style: WNDCLASS_STYLES::default(),
            lpfnWndProc: Some(window),
            hInstance: HINSTANCE(module.0),
            lpszClassName: class,
            hIcon: dew_icon()?,
            hCursor: LoadCursorW(None, IDC_ARROW).map_err(err)?,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            ..Default::default()
        }) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS
        {
            return Err("Could not register the voice bar window".into());
        }
        let dpi = GetDpiForSystem() as i32;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_CONTROLPARENT,
            class,
            w!("Dew"),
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

fn install_hints(bar: &Bar) {
    use windows::Win32::UI::Controls::*;
    unsafe {
        let Ok(tip) = CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE, TOOLTIPS_CLASSW, None,
            WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX),0,0,0,0,Some(bar.hwnd),None,None,None) else { return };
        for (child, text) in [
            (bar.mic,w!("Start, pause or resume the mic. During speech, interrupt Dew.")),
            (bar.models,w!("Speech recognition: choose Turbo or Shunya")),
            (bar.scope,w!("Choose mode and app. Drive controls the primary screen.")),
            (bar.expand,w!("Type a command (Ctrl+K)")),
            (bar.stop,w!("Stop the session or decline sharing")),
            (bar.status,w!("Drag to move Dew")),
        ] {
            let info = TTTOOLINFOW {
                cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
                uFlags: TTF_IDISHWND | TTF_SUBCLASS,
                hwnd: bar.hwnd,
                uId: child.0 as usize,
                lpszText: windows::core::PWSTR(text.0.cast_mut()),
                ..Default::default()
            };
            SendMessageW(tip, TTM_ADDTOOLW, None, Some(LPARAM(&info as *const _ as isize)));
        }
    }
}

pub fn run(route: &str) -> Result<(), String> {
    let Some(_instance) = host::instance(route)? else { return Ok(()) };
    let hwnd = create()?;
    unsafe {
        if let Err(error) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
            let _ = DestroyWindow(hwnd);
            return Err(format!("Could not exclude the voice bar from capture: {error}"));
        }
        let mut bar = Bar::new(hwnd)?;
        bar.account = super::memory::Account::configured();
        install_hints(&bar);
        let mut host = host::Host::new(&mut bar)?;
        HANDLE.store(hwnd.0 as isize, Ordering::Release);
        BAR.with(|state| *state.borrow_mut() = Some(bar));
        SetTimer(Some(hwnd), 1, 250, None);
        host.launch(route);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if host.handle(&msg) { continue; }
            let task_key = msg.message == WM_KEYDOWN
                && BAR.with(|slot| {
                    let slot = slot.borrow();
                    slot.as_ref().is_some_and(|bar| msg.hwnd == bar.task && bar.idle())
                });
            if msg.message == WM_KEYDOWN && msg.wParam.0 == 0x4b && windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(17) < 0 {
                SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(EXPAND)), None);
            } else if task_key && msg.wParam.0 == 13 {
                SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(SEND)), None);
            } else if !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        drop(host);
        if let Some(mut bar) = BAR.with(|slot| slot.borrow_mut().take()) {
            bar.cancel();
            bar.view.take();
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
    #[ignore = "Interactive desktop with built freefall-fixture.exe"]
    fn drive_clicks_external_fixture_with_dashboard_in_front() {
        use crate::win::{input::WinInput, monitor::Monitor};
        use freefall_client_core::{backend::Input, lines::Button, plan::PlannedEvent::*, protocol::Mode};
        use std::{io::{BufRead, BufReader}, process::{Command, Stdio}, time::Duration};
        let hwnd = create().unwrap();
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("freefall-fixture.exe");
        let mut fixture = Command::new(exe).stdout(Stdio::piped()).spawn().unwrap();
        let mut out = BufReader::new(fixture.stdout.take().unwrap()).lines();
        assert_eq!(out.next().unwrap().unwrap(), format!("ready pid={}",fixture.id()));
        let target = crate::win::find_target("freefall-fixture").unwrap();
        assert_eq!(target.pid,fixture.id());
        unsafe {
            let external = FindWindowW(w!("FreefallFixture"), None).unwrap();
            let button = GetDlgItem(Some(external), 3).unwrap();
            let mut rect = RECT::default();
            GetWindowRect(button, &mut rect).unwrap();
            let dest = POINT { x: (rect.left+rect.right)/2, y: (rect.top+rect.bottom)/2 };
            let dashboard = CreateWindowExW(WS_EX_APPWINDOW, w!("STATIC"), w!("Dew focus check"),
                WS_POPUP | WS_VISIBLE, 5, 5, 85, 65, None, None, None, None).unwrap();
            let _ = SetForegroundWindow(dashboard);
            HANDLE.store(hwnd.0 as isize, Ordering::Release);
            let monitor = Monitor::start().unwrap();
            let mut input = WinInput::default();
            let mut cursor = POINT::default();
            GetCursorPos(&mut cursor).unwrap();
            assert_eq!(GetForegroundWindow(), dashboard);
            assert_eq!(WindowFromPoint(dest), button);
            let events = [MouseMove{x:dest.x.into(),y:dest.y.into()},MouseDown{button:Button::Left},MouseUp{button:Button::Left}];
            assert_eq!(input.post(&events, Mode::Drive, Some(target)).unwrap(),"hid-events");
            let (tx,rx) = channel();
            std::thread::spawn(move || tx.send(out.next()).unwrap());
            for _ in 0..100 {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg,None,0,0,PM_REMOVE).as_bool(){ DispatchMessageW(&msg); }
                if GetForegroundWindow()==external { break; }
                std::thread::sleep(Duration::from_millis(10));
            }
            let result = rx.recv_timeout(Duration::from_secs(2));
            let mut now = POINT::default();
            GetCursorPos(&mut now).unwrap();
            if now==dest && monitor.drain().is_empty() { let _ = SetCursorPos(cursor.x,cursor.y); }
            HANDLE.store(0, Ordering::Release);
            DestroyWindow(hwnd).unwrap();
            DestroyWindow(dashboard).unwrap();
            let _ = fixture.kill();
            let _ = fixture.wait();
            assert_eq!(result.unwrap().unwrap().unwrap(),"pressed name=");
        }
    }

    #[test]
    fn separate_pickers_only_contain_their_options() {
        let apps = ["Chrome".to_string(), "Editor".to_string()].into_iter().collect();
        unsafe {
            let modes = CreatePopupMenu().unwrap();
            fill_picker(modes, Picker::Mode, 3, "", &apps, true);
            assert_eq!(GetMenuItemCount(Some(modes)), 4);
            assert_eq!((0..4).map(|i| GetMenuItemID(modes, i)).collect::<Vec<_>>(), vec![1, 2, 3, 4]);
            let targets = CreatePopupMenu().unwrap();
            fill_picker(targets, Picker::Target, 0, "", &apps, true);
            assert_eq!(GetMenuItemCount(Some(targets)), 2);
            assert_eq!((0..2).map(|i| GetMenuItemID(targets, i)).collect::<Vec<_>>(), vec![10, 11]);
            DestroyMenu(modes).unwrap();
            DestroyMenu(targets).unwrap();
        }
    }

    #[test]
    #[ignore = "interactive desktop and built freefall-windows.exe required"]
    fn terra_pointer_tracks_drive_during_capture() {
        use crate::win::{doodle, input::WinInput};
        use freefall_client_core::{backend::Input, plan::PlannedEvent, protocol::Mode};
        use std::time::Duration;
        super::super::init().unwrap();
        unsafe {
            let hwnd = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!(""), WS_POPUP,
                0, 0, 0, 0, None, None, None, None).unwrap();
            let pointer = doodle::session().unwrap();
            HANDLE.store(hwnd.0 as isize, Ordering::Release);
            let overlay = pointer.test_window();
            assert!(IsWindowVisible(overlay).as_bool());
            for _ in 0..2 {
                let mut input = WinInput::default();
                let mut p = POINT::default();
                GetCursorPos(&mut p).unwrap();
                let event = PlannedEvent::MouseMove { x: p.x as f64, y: p.y as f64 };
                input.post(&[event], Mode::Drive, None).unwrap();
                assert_eq!(pointer.test_window(), overlay);
                doodle::takeover();
                input.let_go().unwrap();
                input.release_all().unwrap();
                drop(input);
                std::thread::sleep(Duration::from_millis(300));
                assert!(IsWindowVisible(overlay).as_bool());
                assert_ne!(WindowFromPoint(p), overlay);
            }
            HANDLE.store(0, Ordering::Release);
            DestroyWindow(hwnd).unwrap();
            drop(pointer);
            for _ in 0..100 {
                if !IsWindow(Some(overlay)).as_bool() { return; }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("pointer survived bar shutdown");
        }
    }

    #[test]
    fn drag_anchor_survives_expansion_and_clamps_to_work_area() {
        let area = RECT { left: -1280, top: 0, right: 0, bottom: 720 };
        let anchor = POINT { x: -500, y: 400 };
        for dpi in [96,120,144] {
            for (w,h) in [(334,62),(402,210)] {
                let (w,h) = (w*dpi/96,h*dpi/96);
                let origin = position(area,POINT{x:-1,y:0},w,h);
                assert!(origin.x >= area.left && origin.x+w <= area.right && origin.y >= 0 && origin.y+h<=area.bottom);
            }
        }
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
            bar.use_native();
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
                (Icon::Microphone, WHITE),
                (Icon::Pause, WHITE),
                (Icon::Resume, WHITE),
                (Icon::Speaker, WHITE),
                (Icon::Keyboard, WHITE),
                (Icon::Collapse, WHITE),
                (Icon::Stop, CORAL),
                (Icon::Send, WHITE),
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
