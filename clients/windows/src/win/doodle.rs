//! Keep the cursor override in a separate process. A broken pipe (including
//! a killed client) restores it without changing the scheme.
use crate::keys::{MOUSEEVENTF_MOVE, Record};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU32, Ordering};
use windows::Win32::System::Threading::GetCurrentThreadId;

use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use windows::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Magnification::*, WindowsAndMessaging::*},
};
use windows::core::w;

static TAKEOVERS: AtomicU32 = AtomicU32::new(0);
// Only standalone Drive publishes its helper here. The bar owns its own overlay.
static POINTER_THREAD: AtomicU32 = AtomicU32::new(0);
const TAKEOVER: u32 = WM_APP + 30;

pub(super) fn takeover_count() -> u32 {
    TAKEOVERS.load(Ordering::Acquire)
}

pub(super) fn takeover() {
    TAKEOVERS.fetch_add(1, Ordering::Release);
    let tid = POINTER_THREAD.swap(0, Ordering::Relaxed);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, TAKEOVER, WPARAM(0), LPARAM(0));
        }
    }
}
#[derive(Default)]
pub(super) struct Doodle(Option<Child>, u32);

impl Drop for Doodle {
    fn drop(&mut self) {
        self.hide();
    }
}

fn moves(records: &[Record]) -> bool {
    records
        .iter()
        .any(|r| matches!(r,Record::Mouse{flags,..} if flags & MOUSEEVENTF_MOVE !=0))
}

pub(super) fn send_if_current(before: u32, records: &[Record], send: impl FnOnce(&[Record]) -> usize) -> usize {
    if moves(records) && takeover_count() != before {
        return 0;
    }
    send(records)
}

pub(super) fn session() -> std::io::Result<Doodle> {
    let mut pointer = Doodle::default();
    pointer.prepare()?;
    pointer.show()?;
    Ok(pointer)
}

impl Doodle {
    #[cfg(test)]
    pub(super) fn test_window(&self) -> HWND {
        // Other Dew sessions can have a pointer with the same title.
        let mut previous = None;
        loop {
            // SAFETY: only enumerate windows and read the owning thread ID.
            unsafe {
                let h = FindWindowExW(None, previous, w!("STATIC"), w!("Terra pointer")).unwrap();
                if GetWindowThreadProcessId(h, None) == self.1 { return h; }
                previous = Some(h);
            }
        }
    }

    fn show(&mut self) -> std::io::Result<()> {
        let child = self.0.as_mut().ok_or(std::io::ErrorKind::NotConnected)?;
        child.stdin.as_mut().unwrap().write_all(&[1])?;
        child.stdout.as_mut().unwrap().read_exact(&mut [0])
    }

    pub(super) fn prepare(&mut self) -> std::io::Result<()> {
        if let Some(child) = &mut self.0
            && child.try_wait()?.is_none()
        {
            return Ok(());
        }
        let exe = std::env::current_exe()?;
        #[cfg(test)]
        let exe = exe.parent().unwrap().parent().unwrap().join("freefall-windows.exe");
        let mut child = Command::new(exe)
            .arg("--terra-pointer")
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut id = [0; 4];
        child.stdout.as_mut().unwrap().read_exact(&mut id)?;
        self.1 = u32::from_le_bytes(id);
        self.0 = Some(child);
        Ok(())
    }

    pub(super) fn hide(&mut self) {
        let _ = POINTER_THREAD.compare_exchange(self.1, 0, Ordering::Relaxed, Ordering::Relaxed);
        if let Some(child) = &mut self.0 {
            let _ = child.stdin.as_mut().unwrap().write_all(&[0]);
        }
    }

    pub(super) fn dispatch(&mut self, records: &[Record], send: fn(&[Record]) -> usize) -> usize {
        if !moves(records) {
            return send(records);
        }
        let before = super::monitor::user_input_count();
        POINTER_THREAD.store(self.1, Ordering::Relaxed);
        if self.show().is_err()
            || super::monitor::user_input_count() != before
            || POINTER_THREAD.load(Ordering::Relaxed) != self.1
        {
            self.hide();
            return 0;
        }
        let sent = send(records);
        if sent != records.len() {
            self.hide()
        } else {
            // Sample the destination immediately after Windows accepts a move.
            let _ = self.0.as_mut().unwrap().stdin.as_mut().unwrap().write_all(&[2]);
        }
        sent
    }
}

struct Overlay(HWND, i32);
impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
            let _ = MagUninitialize();
        }
    }
}
impl Overlay {
    fn create() -> windows::core::Result<Self> {
        unsafe {
            MagInitialize().ok()?;
            let side = 32 * windows::Win32::UI::HiDpi::GetDpiForSystem() as i32 / 96;
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                w!("STATIC"),
                w!("Terra pointer"),
                WS_POPUP,
                0,
                0,
                side,
                side,
                None,
                None,
                None,
                None,
            )?;
            let overlay = Self(hwnd, side);
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)?;
            let icon = CreateIconFromResourceEx(
                include_bytes!("../../terra/drop.png"),
                true,
                0x30000,
                side,
                side,
                LR_DEFAULTCOLOR,
            )?;
            let mut info = ICONINFO::default();
            let result = GetIconInfo(icon, &mut info);
            let _ = DestroyIcon(icon);
            result?;
            // A visible layered HWND can still have an empty alpha channel.
            let mut pixels = vec![0u32; (side * side) as usize];
            let bytes = std::mem::size_of_val(pixels.as_slice()) as i32;
            if GetBitmapBits(info.hbmColor, bytes, pixels.as_mut_ptr().cast()) != bytes
                || !pixels.iter().any(|&pixel| pixel >> 24 > 192 && (pixel & 255) > 160)
            {
                let _ = DeleteObject(info.hbmColor.into());
                let _ = DeleteObject(info.hbmMask.into());
                return Err(windows::core::Error::from(E_FAIL));
            }
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, info.hbmColor.into());
            let blend = BLENDFUNCTION {
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
                ..Default::default()
            };
            let result = UpdateLayeredWindow(
                hwnd,
                None,
                None,
                Some(&SIZE { cx: side, cy: side }),
                Some(dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            SelectObject(dc, old);
            let _ = DeleteDC(dc);
            let _ = DeleteObject(info.hbmColor.into());
            let _ = DeleteObject(info.hbmMask.into());
            result?;
            Ok(overlay)
        }
    }
    fn follow(&self) -> windows::core::Result<()> {
        unsafe {
            let mut p = POINT::default();
            GetCursorPos(&mut p)?;
            let (x, y) = (p.x - self.1 / 2, p.y - self.1 / 2);
            let mut rect = RECT::default();
            if IsWindowVisible(self.0).as_bool()
                && GetWindowRect(self.0, &mut rect).is_ok()
                && (rect.left, rect.top) == (x, y)
                && GetWindow(self.0, GW_HWNDPREV).is_err()
            {
                return Ok(());
            }
            SetWindowPos(
                self.0,
                Some(HWND_TOPMOST),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        }
    }
}

struct Hidden(HWND);
impl Drop for Hidden {
    fn drop(&mut self) {
        unsafe {
            let _ = MagShowSystemCursor(true);
            let _ = ShowWindow(self.0, SW_HIDE);
        }
    }
}

pub(crate) fn run() -> Result<(), String> {
    super::init()?;
    let overlay = Overlay::create().map_err(|e| e.to_string())?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut byte = [0];
        while std::io::stdin().read_exact(&mut byte).is_ok() {
            if tx.send(byte[0]).is_err() {
                break;
            }
        }
    });
    let ack = || std::io::stdout().write_all(b"\n").map_err(|e| e.to_string());
    std::io::stdout()
        .write_all(&unsafe { GetCurrentThreadId() }.to_le_bytes())
        .and_then(|_| std::io::stdout().flush())
        .map_err(|e| e.to_string())?;
    let mut hidden = None;
    let mut requested = false;
    loop {
        let wait = Duration::from_millis(if hidden.is_some() { 5 } else { 100 });
        let show = match rx.recv_timeout(wait) {
            Ok(1) => {
                requested = true;
                true
            }
            Ok(2) => false,
            Ok(_) => {
                requested = false;
                false
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(_) => false,
        };
        if !requested {
            hidden = None;
        } else if let Err(error) = overlay.follow() {
            // The input desktop can disappear during lock or a UAC prompt.
            hidden = None;
            if show {
                return Err(error.to_string());
            }
        } else if hidden.is_none() {
            unsafe {
                windows::Win32::Graphics::Dwm::DwmFlush().map_err(|e| e.to_string())?;
                if !IsWindowVisible(overlay.0).as_bool() {
                    return Err("Dew cursor could not be shown".into());
                }
                MagShowSystemCursor(false).ok().map_err(|e| e.to_string())?;
            }
            hidden = Some(Hidden(overlay.0));
        }
        if show {
            ack()?;
        }
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == TAKEOVER {
                    requested = false;
                    hidden = None;
                }
                DispatchMessageW(&msg);
            }
        }
    }
    Ok(())
}

#[test]
fn takeover_blocks_stale_motion_batches() {
    let mouse = |flags| Record::Mouse {
        dx: 0,
        dy: 0,
        data: 0,
        flags,
    };
    assert!(!moves(&[]));
    assert!(!moves(&[mouse(2), mouse(4), mouse(0x800)]));
    assert!(moves(&[mouse(2), mouse(0xc001), mouse(4)]));
    let before = takeover_count();
    let motion = [mouse(0xc001)];
    assert_eq!(send_if_current(before, &motion, |r| r.len()), 1);
    takeover();
    assert_eq!(send_if_current(before, &motion, |_| panic!("stale move")), 0);
    assert_eq!(send_if_current(before, &[mouse(4)], |r| r.len()), 1);
}

#[test]
#[ignore = "requires an interactive Windows desktop"]
fn terra_visible_pixels() {
    super::init().unwrap();
    let overlay = Overlay::create().unwrap();
    unsafe {
        // Only this synthetic test window participates in the pixel check.
        SetWindowDisplayAffinity(overlay.0, WDA_NONE).unwrap();
        let side = overlay.1;
        let bg = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!(""),
            WS_POPUP | WS_VISIBLE | WINDOW_STYLE(6),
            40,
            40,
            side,
            side,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let _ = UpdateWindow(bg);
        SetWindowPos(
            overlay.0,
            Some(HWND_TOPMOST),
            40,
            40,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
        .unwrap();
        windows::Win32::Graphics::Dwm::DwmFlush().unwrap();
        let dc = GetDC(None);
        let center = GetPixel(dc, 40 + side / 2, 40 + side / 2).0;
        let corner = GetPixel(dc, 40 + side - 2, 41).0;
        ReleaseDC(None, dc);
        DestroyWindow(bg).unwrap();
        assert!(
            center >> 16 > 160 && center & 255 < 140,
            "expected blue at center, got {center:x}"
        );
        assert_eq!(corner, 0xffffff);
    }
}
