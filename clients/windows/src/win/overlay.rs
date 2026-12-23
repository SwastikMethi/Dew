//! V1 Guide cues. A shaped, click-through window never moves or focuses the pointer.
use super::{monitor, probe};
use crate::uia::UiaElement;
use freefall_client_core::{plan::Mapping, privacy::TargetBinding};
use freefall_lines::{Parsed, parse_line};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{COLORREF, POINT, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

static CLEAR: AtomicU64 = AtomicU64::new(0);
static COUNT: AtomicUsize = AtomicUsize::new(0);

fn overlaps(e: &UiaElement, b: [i64; 4]) -> bool {
    let [x, y, w, h] = e.rect;
    (e.is_password && (w <= 0 || h <= 0 || (x < b[2] && y < b[3] && x + w > b[0] && y + h > b[1])))
        || e.children.iter().any(|child| overlaps(child, b))
}

pub fn show(line: &str, m: &Mapping, target: TargetBinding, tree: &[UiaElement]) -> Result<Option<String>, String> {
    let [w, h] = m.frame;
    let Some(Parsed::Command(cmd)) = parse_line(line, Some(w.into()), Some(h.into()), 0, None, true) else {
        return Err("Invalid Guide cue".into());
    };
    let n = |key: &str| cmd.args.get(key).and_then(|v| v.as_i64()).unwrap_or(0);
    let (x, y) = (n("x"), n("y"));
    let (bounds, round, arrow) = match cmd.verb.as_str() {
        "clear" => {
            CLEAR.fetch_add(1, SeqCst);
            return Ok(None);
        }
        "point_at" | "circle" => {
            let r = if cmd.verb == "circle" { n("r") } else { 12 };
            ([x - r, y - r, x + r, y + r], true, None)
        }
        "highlight" => ([x, y, x + n("w"), y + n("h")], false, None),
        "arrow" => {
            let (a, b, c, d) = (n("x1"), n("y1"), n("x2"), n("y2"));
            (
                [a.min(c) - 10, b.min(d) - 10, a.max(c) + 10, b.max(d) + 10],
                false,
                Some((c > a, d > b)),
            )
        }
        _ => return Err("Unsupported Guide shape".into()),
    };
    if tree.is_empty() || tree.iter().any(|e| overlaps(e, bounds)) {
        return Err("Guide cue blocked near protected content".into());
    }
    let (l, t) = m.to_global(bounds[0], bounds[1])?;
    let (r, b) = m.to_global(bounds[2] - 1, bounds[3] - 1)?;
    let (left, top, width, height) = (l as i32, t as i32, (r - l) as i32 + 1, (b - t) as i32 + 1);
    if width < 9 || height < 9 || COUNT.load(SeqCst) >= 8 {
        return Err("Guide cue size or count limit".into());
    }
    // SAFETY: read the underlying window before creating a transparent overlay.
    super::bar::avoid(POINT { x: left + width / 2, y: top + height / 2 })?;
    let owner = unsafe {
        WindowFromPoint(POINT {
            x: left + width / 2,
            y: top + height / 2,
        })
    };
    if probe::owner_of(owner).0 != target.pid || probe::start_time(target.pid) != Some(target.start_time) {
        return Err("Guide target is covered".into());
    }
    let raw = owner.0 as isize;
    let generation = CLEAR.load(SeqCst);
    let input = monitor::user_input_count();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            // SAFETY: this thread creates, pumps and destroys its own popup and GDI objects.
            unsafe {
                let Ok(hwnd) = CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                    w!("STATIC"),
                    w!(""),
                    WS_POPUP | WINDOW_STYLE(4),
                    left,
                    top,
                    width,
                    height,
                    None,
                    None,
                    None,
                    None,
                ) else {
                    return;
                };
                let shape = if let Some((right, down)) = arrow {
                    let (sx, sy) = (
                        if right { 9.0 } else { width as f64 - 10.0 },
                        if down { 9.0 } else { height as f64 - 10.0 },
                    );
                    let (dx, dy) = (width as f64 - 1.0 - 2.0 * sx, height as f64 - 1.0 - 2.0 * sy);
                    let len = dx.hypot(dy).max(1.0);
                    let p = |a: f64, b: f64| POINT {
                        x: (sx + (dx * a - dy * b) / len) as i32,
                        y: (sy + (dy * a + dx * b) / len) as i32,
                    };
                    let k = (len - 15.0).max(0.0);
                    CreatePolygonRgn(
                        &[
                            p(0., -2.),
                            p(k, -2.),
                            p(k, -8.),
                            p(len, 0.),
                            p(k, 8.),
                            p(k, 2.),
                            p(0., 2.),
                        ],
                        WINDING,
                    )
                } else {
                    let region = |d| {
                        if round {
                            CreateEllipticRgn(d, d, width - d, height - d)
                        } else {
                            CreateRectRgn(d, d, width - d, height - d)
                        }
                    };
                    let outer = region(0);
                    let inner = region(4);
                    let _ = CombineRgn(Some(outer), Some(outer), Some(inner), RGN_DIFF);
                    let _ = DeleteObject(inner.into());
                    outer
                };
                if shape.0.is_null() || SetWindowRgn(hwnd, Some(shape), true) == 0 {
                    let _ = DeleteObject(shape.into());
                    let _ = DestroyWindow(hwnd);
                    return;
                }
                let mut rect = RECT::default();
                let owner = probe::hwnd(raw);
                if GetWindowRect(owner, &mut rect).is_err()
                    || SetLayeredWindowAttributes(hwnd, COLORREF(0), 225, LWA_ALPHA).is_err()
                {
                    let _ = DestroyWindow(hwnd);
                    return;
                }
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                COUNT.fetch_add(1, SeqCst);
                let _ = tx.send(());
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(5)
                    && CLEAR.load(SeqCst) == generation
                    && monitor::user_input_count() == input
                {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&msg);
                    }
                    let mut now = RECT::default();
                    if GetWindowRect(owner, &mut now).is_err() || rect != now || !IsWindowVisible(owner).as_bool() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                let _ = DestroyWindow(hwnd);
                COUNT.fetch_sub(1, SeqCst);
            }
        })
        .map_err(|e| e.to_string())?;
    rx.recv_timeout(Duration::from_secs(1))
        .map_err(|_| "Guide overlay unavailable")?;
    Ok(cmd.args.get("label").and_then(|s| s.as_str()).map(str::to_string))
}
