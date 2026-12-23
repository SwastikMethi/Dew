//! Resolve Drive destinations without passing a command line to a shell.
use super::probe;
use crate::winlist;
use std::path::{Path, PathBuf};
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow};

const PAINT_PACKAGE: &str = r"shell:AppsFolder\Microsoft.Paint_8wekyb3d8bbwe!App";

fn shortcut(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    for entry in dir.read_dir().ok()?.flatten() {
        let ty = entry.file_type().ok()?;
        if ty.is_file()
            && entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case(&format!("{name}.lnk"))
        {
            return Some(entry.path());
        }
        if depth > 0
            && ty.is_dir()
            && !ty.is_symlink()
            && let Some(path) = shortcut(&entry.path(), name, depth - 1)
        {
            return Some(path);
        }
    }
    None
}

fn destination(name: &str) -> Result<(&'static str, String), String> {
    if let Some(error) = freefall_lines::links::link_error(name) {
        return Err(error.into());
    }
    if let Some((scheme, _)) = name.split_once(':') {
        return match scheme.to_ascii_lowercase().as_str() {
            "http" | "https" => Ok(("url", name.into())),
            "mailto" => Ok(("draft", name.into())),
            _ => Err("unsupported scheme".into()),
        };
    }
    if name.is_empty() || name.contains(['/', '\\', '\0']) || name.starts_with('.') {
        return Err("expected an app or known folder".into());
    }
    let app = match name.to_ascii_lowercase().as_str() {
        "calc" | "calc.exe" | "calculator" | "calculator.exe" | "calculatorapp" | "calculatorapp.exe" => {
            return Ok(("app", std::env::var("SystemRoot").map_err(|_| "No Windows folder")?
                + r"\System32\calc.exe"));
        }
        "chrome" => "Google Chrome",
        "edge" | "msedge" => "Microsoft Edge",
        "notepad" | "notepad.exe" => {
            return Ok((
                "app",
                std::env::var("SystemRoot").map_err(|_| "No Windows folder")? + "\\System32\\notepad.exe",
            ));
        }
        "paint" | "microsoft paint" | "mspaint" | "mspaint.exe" => {
            let legacy = std::env::var_os("SystemRoot")
                .map(|root| PathBuf::from(root).join(r"System32\mspaint.exe"))
                .filter(|path| path.is_file());
            let target = legacy.map_or_else(|| PAINT_PACKAGE.into(), |path| path.to_string_lossy().into_owned());
            return Ok(("app", target));
        }
        "desktop" | "downloads" | "documents" | "pictures" | "music" | "videos" => {
            let path = PathBuf::from(std::env::var_os("USERPROFILE").ok_or("No profile")?).join(name);
            if path.is_dir() {
                return Ok(("folder", path.to_string_lossy().into_owned()));
            }
            return Err("folder unavailable".into());
        }
        _ => name,
    };
    for root in ["ProgramData", "APPDATA"] {
        if let Some(dir) = std::env::var_os(root)
            && let Some(path) = shortcut(
                &PathBuf::from(dir).join(r"Microsoft\Windows\Start Menu\Programs"),
                app,
                3,
            )
        {
            return Ok(("app", path.to_string_lossy().into_owned()));
        }
    }
    Err("app not found in Start menu. For websites, specify the full address, e.g. https://youtube.com".into())
}

pub fn launch(name: &str) -> Result<&'static str, String> {
    let calculator = matches!(name.to_ascii_lowercase().trim_end_matches(".exe"),
        "calc" | "calculator" | "calculatorapp");
    let name = if calculator { "CalculatorApp" } else { name };
    if !name.contains([':', '/', '\\']) {
        let mut windows = probe::raw_windows().into_iter().filter(|w| {
            // Calculator creates visible XAML popups for individual controls.
            w.visible && (!calculator || (!w.cloaked && !w.tool && w.class != "Xaml_WindowedPopupClass"))
                && probe::image_path(winlist::owner(w).0).is_some_and(|p| winlist::exe_matches(&p, name))
        });
        if let Some(w) = windows.next() {
            if calculator && windows.next().is_some() {
                return Err("Multiple Calculator windows. Specify a single target.".into());
            }
            let hwnd = probe::hwnd(w.hwnd);
            // SAFETY: Windows validates the enumerated handle. Never launch a second
            // Calculator when Windows denied the foreground switch.
            unsafe {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                if SetForegroundWindow(hwnd).as_bool() {
                    // The other thread activates asynchronously. Drive waits for the
                    // foreground report from a fresh frame before continuing.
                    return Ok("app");
                }
            }
            return Err("Windows refused focus".into());
        }
    }
    let (kind, target) = destination(name)?;
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            verb: *const u16,
            file: *const u16,
            args: *const u16,
            dir: *const u16,
            show: i32,
        ) -> isize;
    }
    let target: Vec<u16> = target.encode_utf16().chain([0]).collect();
    // SAFETY: one terminated destination, no arguments or working directory.
    let result = unsafe {
        ShellExecuteW(
            0,
            windows::core::w!("open").0,
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    if result <= 32 {
        return Err(format!("Windows open failed ({result})"));
    }
    Ok(kind)
}

#[test]
fn restrict_destinations() {
    for name in [
        "file:///unsafe",
        "javascript:test",
        "https://",
        r"C:\example.exe",
        "../x",
        PAINT_PACKAGE,
    ] {
        assert!(destination(name).is_err());
    }
    assert_eq!(destination("https://example.com").unwrap().0, "url");
}

#[test]
fn calculator_aliases_resolve_to_windows() {
    for name in ["Calculator", "calc", "calc.exe", "CalculatorApp.exe"] {
        assert!(destination(name).unwrap().1.ends_with(r"\System32\calc.exe"));
    }
    assert!(destination("calc.exe /x").is_err());
}

#[test]
fn paint_aliases_resolve_to_a_known_windows_app() {
    let dest = destination("Paint").unwrap();
    assert_eq!(dest.0, "app");
    assert!(dest.1 == PAINT_PACKAGE || dest.1.ends_with(r"System32\mspaint.exe"));
    for alias in ["Microsoft Paint", "mspaint", "mspaint.exe"] {
        assert_eq!(destination(alias).unwrap(), dest);
    }
}
