use super::*;
use super::super::audio::VoiceDevice;
use freefall_client_core::consent;
use serde_json::{Value, json};
use std::{fs, path::PathBuf};
use windows::Win32::{
    System::Threading::CreateMutexW,
    UI::{Input::KeyboardAndMouse::*, Shell::*},
};

pub(super) const APP: u32 = WM_APP + 3;
pub(super) const TOGGLE: u32 = WM_APP + 4;
const TRAY: u32 = WM_APP + 5;
const CLOSE: u32 = WM_APP + 6;
const RESIZE: u32 = WM_APP + 7;
pub(super) const PROVIDERS: u32 = WM_APP + 8;

pub(super) struct Instance(HANDLE);
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub(super) fn instance(route: &str) -> Result<Option<Instance>, String> {
    unsafe {
        let lock = Instance(CreateMutexW(None, false, w!("Local\\Dew.Ripple.Host")).map_err(err)?);
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return Ok(Some(lock));
        }
        if route == "--background" {
            return Ok(None);
        }
        for _ in 0..100 {
            if let Ok(hwnd) = FindWindowW(w!("TerraVoiceBar"), w!("Dew")) {
                PostMessageW(
                    Some(hwnd),
                    if route == "--bar" { TOGGLE } else { APP },
                    WPARAM(0),
                    LPARAM(0),
                )
                .map_err(err)?;
                return Ok(None);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        Err("Dew is still starting. Try again.".into())
    }
}

unsafe extern "system" fn companion(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if matches!(msg, WM_CLOSE | WM_SIZE) {
            let _ = PostMessageW(Some(hwnd), if msg == WM_CLOSE { CLOSE } else { RESIZE }, wp, lp);
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn register(hwnd: HWND, key: u64) -> Result<(), String> {
    let (mods, vk) = match key {
        0 => (MOD_CONTROL, 0x20),
        1 => (MOD_ALT, 0x44),
        2 => (MOD_CONTROL | MOD_SHIFT, 0x4b),
        _ => return Err("Invalid shortcut".into()),
    };
    unsafe { RegisterHotKey(Some(hwnd), key as i32 + 1, mods | MOD_NOREPEAT, vk) }
        .map_err(|_| "Shortcut unavailable. Another app may be using it.".into())
}

fn startup(change: Option<bool>) -> Result<bool, String> {
    use std::os::windows::process::CommandExt;
    let run = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let gui = exe.with_file_name("Dew.exe");
    let command = format!("\"{}\" --background", if gui.is_file() { &gui } else { &exe }.display());
    let legacy = format!("\"{}\" --background", exe.with_file_name("freefall-windows.exe").display());
    let reg = PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing Windows folder")?).join("System32/reg.exe");
    let invoke = |args: &[&str]| {
        std::process::Command::new(&reg)
            .creation_flags(0x08000000)
            .args(args)
            .output()
            .map_err(|e| e.to_string())
    };
    let query = || invoke(&["query", run, "/v", "Dew"]);
    let matches = |result: &std::process::Output, expected: &str| {
        result.status.success() && String::from_utf8_lossy(&result.stdout)
            .lines().any(|line| line.trim_end().ends_with(expected))
    };
    let migrate = if change.is_none() {
        let current = query()?;
        if !gui.is_file() || legacy == command || !matches(&current, &legacy) {
            return Ok(matches(&current, &command));
        }
        true
    } else {
        false
    };
    if let Some(on) = change.or(migrate.then_some(true)) {
        let output = if on {
            invoke(&["add", run, "/v", "Dew", "/t", "REG_SZ", "/d", &command, "/f"])?
        } else {
            invoke(&["delete", run, "/v", "Dew", "/f"])?
        };
        if !output.status.success() {
            return Err("Windows refused the startup change.".into());
        }
    }
    Ok(matches(&query()?, &command))
}

fn expired_diagnostic(name: &str, now: u64) -> bool {
    let Some((stamp, id)) = name.strip_prefix("failure-").and_then(|s| s.strip_suffix(".json"))
        .and_then(|s| s.split_once('-')) else { return false };
    id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())
        && stamp.parse::<u64>().is_ok_and(|t| now.saturating_sub(t) >= 7 * 86400)
}

pub(super) fn detailed_logs(folder: &std::path::Path, action: &str) -> std::io::Result<u64> {
    use std::os::windows::fs::MetadataExt;
    use std::io::{Error, ErrorKind};
    for path in folder.ancestors() {
        match fs::symlink_metadata(path) {
            Ok(m) if m.is_dir() && m.file_attributes() & 0x400 == 0 => (),
            Ok(_) => return Err(Error::other("Redirected diagnostic folder")),
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    if action == "open" {
        fs::create_dir_all(folder)?;
        std::process::Command::new(PathBuf::from(std::env::var_os("SystemRoot").ok_or_else(|| Error::other("Windows unavailable"))?)
            .join("explorer.exe")).arg(folder).spawn()?;
    }
    if !folder.try_exists()? { return Ok(0); }
    let mut bytes = 0;
    let mut locked = false;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_prefix("terra-s_")).and_then(|n| n.strip_suffix(".jsonl")) else { continue };
        if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f')) { continue; }
        let meta = entry.metadata()?;
        if !meta.is_file() || meta.file_attributes() & 0x400 != 0 { continue; }
        if action == "delete" || (action == "expire" && meta.modified()?.elapsed().is_ok_and(|d| d.as_secs() >= 7 * 86400)) {
            if fs::remove_file(entry.path()).is_ok() { continue; }
            locked = true;
        }
        bytes += meta.len();
    }
    if locked { return Err(Error::other("Some logs could not be deleted. Close any open files and try again.")); }
    Ok(bytes)
}

fn clean_diagnostics(folder: PathBuf) {
    let _ = detailed_logs(&folder.join("Detailed"), "expire");
    use std::os::windows::fs::MetadataExt;
    use std::time::{SystemTime, UNIX_EPOCH};
    if folder.ancestors().any(|p| fs::symlink_metadata(p).map_or(true, |m| m.file_attributes() & 0x400 != 0)) {
        return;
    }
    let Ok(entries) = fs::read_dir(folder) else { return };
    let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else { return };
    for entry in entries.flatten() {
        if expired_diagnostic(&entry.file_name().to_string_lossy(), now.as_secs())
            && entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[test]
fn detailed_retention_and_delete() {
    use std::os::windows::fs::OpenOptionsExt;
    let folder = std::env::temp_dir().join(format!("dew-detail-{}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    let file = folder.join("terra-s_0123456789abcdef0123456789abcdef.jsonl");
    let other = folder.join("terra-s_unrelated.jsonl");
    fs::write(&other, b"keep").unwrap();
    fs::write(&file, b"log").unwrap();
    for (age, bytes) in [(604700, 3), (604801, 0)] {
        fs::File::options().write(true).open(&file).unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(age)).unwrap();
        assert_eq!(detailed_logs(&folder, "expire").unwrap(), bytes);
    }
    fs::write(&file, b"log").unwrap();
    let lock = fs::File::options().read(true).share_mode(0).open(&file).unwrap();
    assert!(detailed_logs(&folder, "delete").is_err());
    drop(lock);
    assert_eq!(detailed_logs(&folder, "delete").unwrap(), 0);
    assert!(!file.exists());
    fs::remove_file(other).unwrap();
    fs::remove_dir(folder).unwrap();
}

#[test]
fn diagnostic_retention() {
    let name = "failure-100-0123456789abcdef0123456789abcdef.json";
    assert!(!expired_diagnostic(name, 604899));
    assert!(expired_diagnostic(name, 604900));
    assert!(!expired_diagnostic("failure-100-user.json", 604900));
}

pub(super) struct Host {
    cleaned: Option<std::time::Instant>,
    startup: bool,
    hidden_since: Option<std::time::Instant>,
    python: Option<PathBuf>,
    icon: NOTIFYICONDATAW,
    app: Option<terra::View>,
    settings: Value,
    logs: Value,
    path: PathBuf,
    hotkey: Option<u64>,
    error: String,
    feedback: feedback::Feedback,
    opened: bool,
    pending_mode: Option<usize>,
    reconnect: bool,
    choose_provider: bool,
}

impl Host {
    pub(super) fn new(bar: &mut Bar) -> Result<Self, String> {
        let path =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("Missing user profile")?).join("Dew/settings.json");
        let settings: Value = match fs::read(&path) {
            Ok(data) => serde_json::from_slice(&data).map_err(|_| "Could not read Dew settings")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
            Err(e) => return Err(e.to_string()),
        };
        if !settings.is_object() {
            return Err("Invalid Dew settings".into());
        }
        bar.mode = settings["mode"].as_u64().filter(|n| *n < 4).unwrap_or(3) as usize;
        bar.sound = settings["sound"] != false;
        bar.show_transcript = settings["showTranscript"] != false;
        bar.interruptible
            .store(settings["interrupt"] != false, Ordering::Release);
        bar.account.pause(settings["paused"] == true);
        super::super::audio::set_input_devices(&settings);
        bar.planners.required = settings["planner"].is_array();
        if let Ok(mut voice) = bar.voice.try_lock() {
            voice.set_device(VoiceDevice::from_setting(&settings["libraDevice"]));
        }
        let hwnd = bar.hwnd;
        let mut icon = NOTIFYICONDATAW {
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: TRAY,
            ..Default::default()
        };
        unsafe {
            icon.hIcon = dew_icon()?;
            icon.szTip[..3].copy_from_slice(&[68, 101, 119]);
            if !Shell_NotifyIconW(NIM_ADD, &icon).as_bool() {
                return Err("Could not add Dew to the system tray".into());
            }
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(companion),
                hInstance: HINSTANCE(GetModuleHandleW(None).map_err(err)?.0),
                lpszClassName: w!("DewCompanion"),
                hCursor: LoadCursorW(None, IDC_ARROW).map_err(err)?,
                hIcon: icon.hIcon,
                ..Default::default()
            });
        }
        let key = settings["shortcut"].as_u64().unwrap_or(0);
        let result = register(hwnd, key);
        Ok(Self {
            cleaned: None,
            hidden_since: None,
            startup: startup(None).unwrap_or(false),
            python: std::env::current_exe()
                .ok()
                .and_then(|exe| crate::brain::bundled_python(&exe)),
            app: None,
            icon,
            path,
            settings,
            logs: Value::Null,
            hotkey: result.as_ref().ok().map(|_| key),
            error: result.err().unwrap_or_default(),
            feedback: Default::default(),
            opened: false,
            choose_provider: false,
            pending_mode: None,
            reconnect: true,
        })
    }

    pub(super) fn launch(&mut self, route: &str) {
        match route {
            "--background" => (),
            "--bar" => self.toggle(),
            _ => {
                if let Err(e) = self.open() {
                    unsafe {
                        MessageBoxW(None, &HSTRING::from(e.to_string()), w!("Dew"), MB_ICONERROR);
                    }
                    if !self.opened {
                        self.toggle()
                    }
                }
            }
        }
    }

    fn toggle(&mut self) {
        if !self.opened {
            let view = terra::View::open(self.icon.hWnd)
                .map_err(|e| eprintln!("Using native bar: {e}"))
                .ok();
            BAR.with(|cell| {
                let mut slot = cell.borrow_mut();
                let bar = slot.as_mut().unwrap();
                if let Some(view) = view {
                    bar.view = Some(view);
                } else {
                    bar.use_native();
                }
            });
        }
        BAR.with(|cell| unsafe {
            let mut slot = cell.borrow_mut();
            let bar = slot.as_mut().unwrap();
            if IsWindowVisible(bar.hwnd).as_bool() {
                if bar.consent.is_some() || bar.playback.is_some() || bar.account.display()["proposal"].is_object() {
                    return;
                }
                if bar.pause.is_some() {
                    bar.command(MIC)
                } else if bar.job.is_some() && bar.follow.is_none() {
                    return;
                }
                if let Some(view) = &bar.view { view.visible(false); }
                let _ = ShowWindow(bar.hwnd, SW_HIDE);
                if let Ok(mut voice) = bar.voice.try_lock() { voice.update(false); }
                self.hidden_since = Some(std::time::Instant::now());
                SetTimer(Some(bar.hwnd), 1, 250, None);
            } else {
                // After idle cooldown, rewarm the selected mic before Libra without recreating the WebView.
                if self.opened && self.hidden_since.is_none() && bar.loading.is_none() && !bar.planners.busy()
                    && let Some(name) = bar.model.take() {
                    bar.load_model(name);
                }
                self.hidden_since = None;
                if !self.opened {
                    self.opened = true;
                    match self.settings["voice"].as_u64() {
                        Some(2) => set(bar.status, "Ready"),
                        Some(1) => bar.load_model("shunya"),
                        Some(0) => bar.load_model("turbo"),
                        _ if bar.recognizers.iter().any(|on| *on) => bar.load_model(super::super::audio::preferred()),
                        _ => set(bar.status, "Ready"),
                    }
                }
                if let Some(view) = &bar.view { view.visible(true); }
                bar.layout();
                SetTimer(Some(bar.hwnd), 1, if bar.job.is_some() { 50 } else { 250 }, None);
                let _ = ShowWindow(bar.hwnd, SW_SHOWNOACTIVATE);
            }
        })
    }

    fn open(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        unsafe {
            if let Some(view) = &self.app {
                let _ = ShowWindow(view.parent, SW_RESTORE);
                let _ = SetForegroundWindow(view.parent);
                return Ok(());
            }
            let hwnd = CreateWindowExW(
                WS_EX_APPWINDOW,
                w!("DewCompanion"),
                w!("Dew"),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                1040,
                760,
                None,
                None,
                Some(HINSTANCE(GetModuleHandleW(None)?.0)),
                None,
            )?;
            let result = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)
                .map_err(Into::into)
                .and_then(|_| terra::View::create(hwnd, true));
            match result {
                Ok(view) => self.app = Some(view),
                Err(e) => {
                    let _ = DestroyWindow(hwnd);
                    return Err(e);
                }
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
            self.resize();
            Ok(())
        }
    }

    fn resize(&self) {
        if let Some(view) = &self.app {
            unsafe {
                let mut r = RECT::default();
                let visible = !IsIconic(view.parent).as_bool();
                view.visible(visible);
                if visible && GetClientRect(view.parent, &mut r).is_ok() {
                    let _ = view.controller.SetBounds(r);
                }
            }
        }
    }

    fn close(&mut self) {
        if let Some(view) = self.app.take() {
            let hwnd = view.parent;
            drop(view);
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    fn change(&mut self, bar: &mut Bar, m: &Value) -> Result<(), String> {
        let key = m[1].as_str().unwrap_or_default();
        let v = &m[2];
        let shortcut = v.as_u64().unwrap_or(99);
        match key {
            "startup" if v.is_boolean() => {
                self.startup = startup(v.as_bool())?;
                return if self.startup == (v == true) {
                    Ok(())
                } else {
                    Err("Could not verify Windows startup.".into())
                };
            }
            "drive" if v.is_boolean() => return consent::set_drive_allowed(v == true),
            "mode" if shortcut < 4 => (),
            "voice" if shortcut == 2 || (shortcut < 2 && bar.recognizers[shortcut as usize]) => (),
            "libraDevice" | "shunyaDevice" | "turboDevice" if shortcut < 3 => {
                if bar.job.is_some() || bar.loading.is_some() || bar.playback.is_some() || bar.planners.busy() {
                    return Err("Finish the current task or download before switching devices.".into());
                }
            }
            "complete" | "paused" | "sound" | "detailedLogs" if v.is_boolean() => (),
            "shortcut" if Some(shortcut) != self.hotkey => register(bar.hwnd, shortcut)?,
            _ => return Ok(()),
        }
        let mut next = self.settings.clone();
        next[key] = v.clone();
        if let Err(e) = self.save(next) {
            if key == "shortcut" {
                unsafe {
                    let _ = UnregisterHotKey(Some(bar.hwnd), shortcut as i32 + 1);
                }
            }
            return Err(e.to_string());
        }
        if key == "libraDevice" && let Ok(mut voice) = bar.voice.try_lock() {
            voice.reset();
            voice.set_device(VoiceDevice::from_setting(v));
        }
        if matches!(key,"turboDevice"|"shunyaDevice") {
            super::super::audio::set_input_devices(&self.settings);
            if let Some(model) = bar.model && key.strip_suffix("Device") == Some(model) {
                bar.keyboard();
                bar.load_model(model);
            }
        }
        if key == "shortcut" {
            if let Some(old) = self.hotkey.replace(shortcut) {
                unsafe {
                    let _ = UnregisterHotKey(Some(bar.hwnd), old as i32 + 1);
                }
            }
        }
        if key == "voice" && self.opened && bar.job.is_none() && bar.loading.is_none() {
            if self.hidden_since.is_some() { self.hidden_since = Some(std::time::Instant::now()); }
            match shortcut {
                0 => bar.load_model("turbo"),
                1 => bar.load_model("shunya"),
                _ => bar.keyboard(),
            }
        }
        if key == "sound" {
            bar.sound = v == true;
        }
        if key == "paused" {
            bar.account.pause(v == true)
        }
        if key == "mode" {
            self.pending_mode = Some(shortcut as usize);
            self.apply_mode(bar);
        }
        Ok(())
    }

    fn apply_mode(&mut self, bar: &mut Bar) {
        if bar.job.is_none() && bar.consent.is_none() && bar.loading.is_none()
            && let Some(mode) = self.pending_mode.take()
        {
            let before = (bar.mode, bar.app.clone());
            bar.mode = mode;
            if mode == 3 { bar.app.clear(); }
            bar.selection_changed(before);
        }
    }

    fn save(&mut self, next: Value) -> Result<(), String> {
        let tmp = self.path.with_extension("tmp");
        fs::create_dir_all(self.path.parent().unwrap())
            .and_then(|_| fs::write(&tmp, next.to_string()))
            .and_then(|_| fs::rename(tmp, &self.path))
            .map_err(|e| e.to_string())?;
        self.settings = next;
        Ok(())
    }

    fn persist_planner(&mut self, model: Value) -> Result<(), String> {
        let mut next = self.settings.clone();
        next["planner"] = model;
        self.save(next)
    }

    fn sync(&mut self, bar: &Bar) {
        let Some(view) = &mut self.app else { return };
        if !view.ready {
            return;
        }
        let planners = bar.planners.state();
        let model = json!(bar.planners.default);
        if model.is_array() && self.settings["planner"] != model {
            if let Err(e) = self.persist_planner(model) {
                self.error = e;
            }
        }
        let view = self.app.as_mut().unwrap();
        let (libra, fallback) = bar.voice.try_lock().ok().map_or_else(
            || (view.last["libra"].clone(), view.last["libraFallback"].clone()),
            |voice| (json!(voice.status()), json!(voice.gpu_failed())),
        );
        let account = bar.account.display();
        let error = feedback::companion_error(&self.error, &account, &planners);
        self.feedback.observe(error);
        let state = json!({"busy":bar.job.is_some() || bar.loading.is_some() || bar.playback.is_some(),"feedback":self.feedback.state(),"feedbackMessage":error.map(|(_,message,_)|message),"inputStatus":super::super::audio::input_status(),"chooseProvider":self.choose_provider,"logs":self.logs,"libra":libra,"libraFallback":fallback,"python":self.python,"installed":bar.recognizers.iter().enumerate().filter_map(|(i,on)|on.then_some(i)).collect::<Vec<_>>(),"startup":self.startup,"planners":planners,"prefs":self.settings,"account":account,"drive":consent::drive_allowed(),"error":self.error,"hotkey":self.hotkey});
        if state != view.last && unsafe { view.page.PostWebMessageAsJson(&HSTRING::from(state.to_string())) }.is_ok() {
            self.choose_provider = false;
            view.last = state
        }
    }

    fn messages(&mut self) {
        let Some(view) = &self.app else { return };
        let messages = std::mem::take(&mut *view.inbox.borrow_mut());
        for m in messages {
            if m[0] == "launch" {
                if !unsafe { IsWindowVisible(self.icon.hWnd) }.as_bool() {
                    self.toggle()
                }
                continue;
            }
            BAR.with(|cell| {
                let mut slot = cell.borrow_mut();
                let bar = slot.as_mut().unwrap();
                let epoch = bar.account.epoch;
                if m[0] == "ready" {
                    self.app.as_mut().unwrap().ready = true
                } else if m.as_array().and_then(|a| a.last()).and_then(Value::as_u64) == Some(epoch) {
                    match m[0].as_str() {
                        Some("feedback") => { self.feedback.action(&m[1], &m[2]); return; }
                        Some("feedback-form") => { feedback::open_form(bar.hwnd); return; }
                        Some("feedback-logs") => { feedback::open_logs(); return; }
                        _ => ()
                    }
                    if m[0] == "refresh" {
                        if bar.job.is_none() && bar.loading.is_none() && bar.playback.is_none() {
                            self.app.as_mut().unwrap().last = Value::Null;
                            self.sync(bar);
                        }
                        return;
                    }
                    self.error.clear();
                    match m[0].as_str() {
                        Some("connect" | "disconnect" | "planner" | "local" | "cancel") => {
                            let busy = bar.job.is_some() || bar.loading.is_some() || bar.playback.is_some();
                            if !busy && !bar.planners.busy() && m[0] == "local" && m[1] == "speech"
                                && matches!(m[2].as_str(), Some("delete" | "repair" | "pull")) && bar.model.is_some() && m[3].as_str().map(|n|n.trim_end_matches("-cuda")) == bar.model {
                                bar.keyboard();
                            }
                            if !busy && !bar.planners.busy() && m[0] == "local" && m[1] == "speech"
                                && matches!(m[2].as_str(), Some("delete" | "repair" | "pull"))
                                && matches!(m[3].as_str(), Some("libra" | "libra-cuda")) {
                                if let Ok(mut voice) = bar.voice.try_lock() { voice.reset(); }
                                super::super::audio::cool_down();
                            }
                            if matches!(m[0].as_str(), Some("connect" | "planner" | "disconnect")) {
                                self.reconnect = false;
                            }
                            if !busy && !bar.planners.busy() && m[0]=="disconnect" && self.settings["planner"][0]==m[1] {
                                if let Err(e) = self.persist_planner(Value::Null) { self.error = e; }
                            }
                            bar.planners.action(&m, busy)
                        }
                        Some("vault") if bar.job.is_none() => {
                            if let Some(call) = bar.account.vault() {
                                bar.planners.vault(&m, call)
                            } else {
                                bar.planners.vault_error = "Reconnect your Dew account under Providers to sync saved keys.".into()
                            }
                        }
                        Some("account") => bar
                            .account
                            .action(m[1].as_str().unwrap_or_default(), m[2].as_str().unwrap_or_default()),
                        Some("notes") if !matches!(m[1].as_str(), Some("approve" | "skip")) => bar.account.notes(&m),
                        Some("logs") if matches!(m[1].as_str(), Some("size" | "open" | "delete")) => {
                            let folder = self.path.with_file_name("Diagnostics").join("Detailed");
                            let bytes = detailed_logs(&folder, m[1].as_str().unwrap()).or_else(|e| {
                                self.error = e.to_string();
                                detailed_logs(&folder, "size")
                            }).ok();
                            self.logs = json!({"folder":folder,"bytes":bytes});
                        }
                        Some("set") => {
                            if let Err(e) = self.change(bar, &m) {
                                self.error = e
                            }
                        }
                        _ => (),
                    }
                    if epoch != bar.account.epoch {
                        bar.reset_chat()
                    }
                    bar.sync_page();
                }
                self.sync(bar);
            })
        }
    }

    pub(super) fn handle(&mut self, msg: &MSG) -> bool {
        if self.app.as_ref().is_some_and(|v| msg.hwnd == v.parent) {
            match msg.message {
                CLOSE => self.close(),
                RESIZE => self.resize(),
                terra::MESSAGE => self.messages(),
                _ => return false,
            }
            return true;
        }
        if msg.hwnd != self.icon.hWnd {
            return false;
        }
        match msg.message {
            TOGGLE | WM_HOTKEY => self.toggle(),
            PROVIDERS => { self.choose_provider = true; self.launch("--companion"); }
            APP => self.launch("--companion"),
            TRAY if msg.lParam.0 == WM_LBUTTONUP as isize => self.launch("--companion"),
            TRAY if msg.lParam.0 == WM_RBUTTONUP as isize => unsafe {
                let Ok(menu) = CreatePopupMenu() else { return true };
                let _ = AppendMenuW(menu, MF_STRING, 1, w!("Open Dew"));
                let _ = AppendMenuW(menu, MF_STRING, 2, w!("Show or hide bar"));
                let _ = AppendMenuW(menu, MF_STRING, 3, w!("Exit Dew"));
                let mut point = POINT::default();
                let _ = GetCursorPos(&mut point);
                let _ = SetForegroundWindow(msg.hwnd);
                let id = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_NONOTIFY,
                    point.x,
                    point.y,
                    None,
                    msg.hwnd,
                    None,
                )
                .0;
                let _ = DestroyMenu(menu);
                match id {
                    1 => self.launch("--companion"),
                    2 => self.toggle(),
                    3 => {
                        let _ = PostMessageW(Some(msg.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                    _ => (),
                }
            },
            WM_TIMER if msg.wParam.0 == 1 => {
                if !cfg!(test) && self.cleaned.is_none_or(|t| t.elapsed().as_secs() >= 3600) {
                    self.cleaned = Some(std::time::Instant::now());
                    let folder = self.path.with_file_name("Diagnostics");
                    let _ = std::thread::Builder::new().spawn(move || clean_diagnostics(folder));
                }
                BAR.with(|cell| {
                    let mut slot = cell.borrow_mut();
                    let bar = slot.as_mut().unwrap();
                    if self.hidden_since.is_some_and(|start| start.elapsed().as_secs() >= 30)
                        && bar.job.is_none() && bar.playback.is_none() && bar.loading.is_none() {
                        self.hidden_since = None;
                        super::super::audio::cool_down();
                    }
                    if let Ok(mut voice) = bar.voice.try_lock() {
                        voice.set_device(VoiceDevice::from_setting(&self.settings["libraDevice"]));
                        voice.update(unsafe { IsWindowVisible(bar.hwnd).as_bool() } && bar.loading.is_none() && !bar.planners.libra_pending);
                        if let Some(message) = voice.take_fallback_notice() {
                            let mut notice = self.icon;
                            notice.uFlags = NIF_INFO;
                            notice.dwInfoFlags = NIIF_WARNING;
                            for (out, code) in notice.szInfoTitle.iter_mut().zip("Dew".encode_utf16()) {
                                *out = code;
                            }
                            for (out, code) in notice.szInfo.iter_mut().zip(message.encode_utf16()) {
                                *out = code;
                            }
                            unsafe { let _ = Shell_NotifyIconW(NIM_MODIFY, &notice); }
                        }
                    }
                    if std::mem::take(&mut bar.planners.speech_changed) {
                        bar.recognizers = ["turbo", "shunya"].map(super::super::audio::available);
                        if let Some((model,device)) = bar.planners.speech_choice.take()
                            && let Err(e) = self.change(bar,&json!(["set",format!("{model}Device"),device])) {
                            self.error = e;
                        }
                        if self.opened && bar.model.is_none() && bar.job.is_none() && bar.loading.is_none()
                            && let Some(index @ 0..=1) = self.settings["voice"].as_u64()
                            && bar.recognizers[index as usize] {
                            bar.load_model(["turbo","shunya"][index as usize]);
                        }
                        if self.settings["voice"].as_u64().is_some_and(|i| i < 2 && !bar.recognizers[i as usize]) {
                            let mut next = self.settings.clone();
                            next["voice"] = json!(2);
                            if let Err(e) = self.save(next) { self.error = e; }
                        }
                        bar.sync_page();
                    }
                    let interrupt = bar.interruptible.load(Ordering::Acquire);
                    if (self.settings["interrupt"] != false) != interrupt
                        || (self.settings["showTranscript"] != false) != bar.show_transcript
                    {
                        let mut next = self.settings.clone();
                        next["interrupt"] = json!(interrupt);
                        next["showTranscript"] = json!(bar.show_transcript);
                        if let Err(e) = self.save(next) {
                            self.error = e;
                        }
                    }
                    if self.reconnect && !bar.planners.busy() && bar.account.display()["pending"] != true {
                        self.reconnect = false;
                        if bar.job.is_none() && bar.planners.selection().is_none() {
                            bar.planners.resume_chatgpt(&self.settings["planner"]);
                        }
                    }
                    self.apply_mode(bar);
                    self.sync(bar);
                });
                return false;
            }
            _ => return false,
        }
        true
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.close();
        unsafe {
            if let Some(key) = self.hotkey {
                let _ = UnregisterHotKey(Some(self.icon.hWnd), key as i32 + 1);
            }
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.icon);
        }
    }
}

#[test]
#[ignore = "requires interactive WebView2"]
fn companion_bridge() {
    use std::time::{Duration, Instant};
    let hwnd = create().unwrap();
    let mut bar = unsafe { Bar::new(hwnd).unwrap() };
    let packaged = std::env::var_os("DEW_TEST_PACKAGED_LIBRA").is_some();
    bar.account = if packaged { super::super::memory::packaged_account() }
        else { super::super::memory::fixture("companion-bridge") };
    let mut host = Host::new(&mut bar).unwrap();
    host.path = std::env::temp_dir().join(format!("dew-bridge-{}", std::process::id())).join("settings.json");
    host.settings = json!({});
    bar.interruptible.store(true, Ordering::Release);
    bar.show_transcript = true;
    BAR.with(|slot| *slot.borrow_mut() = Some(bar));
    unsafe {
        SetTimer(Some(hwnd), 1, 50, None);
        let downloads = std::env::var_os("DEW_TEST_SPEECH_DOWNLOADS").is_some();
        let paired = std::env::var_os("DEW_TEST_GPU_PAIR").is_some();
        let wait = |host: &mut Host, condition: &dyn Fn(&Host) -> bool| {
            let start = Instant::now();
            loop {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if !host.handle(&msg) {
                        DispatchMessageW(&msg);
                    }
                }
                if condition(host) {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(if downloads || packaged { 3600 } else if paired { 180 } else { 12 }),
                    "companion timeout {:?}",
                    host.app.as_ref().unwrap().last["account"]
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        host.open().unwrap();
        wait(&mut host, &|h| h.app.as_ref().unwrap().ready);
        let js = |host: &Host, code: &str| {
            let code = format!("(function waitForState(){{{code} else setTimeout(waitForState,20)}})()");
            host.app
                .as_ref()
                .unwrap()
                .page
                .ExecuteScript(&HSTRING::from(code), None)
                .unwrap()
        };
        if packaged {
            js(&host, "if(screenId==='welcome'){go('home');go('memory')}");
            js(&host, "if(screenId==='memory' && account.configured && document.querySelector('[data-do=otp]:enabled')){go('voice')}");
            wait(&mut host, &|h| h.app.as_ref().unwrap().last["planners"]["speech"]["rows"]["libra"]["installed"] == true);
            eprintln!("Live Supabase email auth and Memory sign-in control passed");
            js(&host, "if(document.querySelector('[data-do=enableGpu][data-id=\"2\"]:enabled')){actions.enableGpu(2);document.querySelector('[data-do=confirmSpeech]').click()}");
            wait(&mut host, &|h| h.app.as_ref().unwrap().last["planners"]["pending"] == true);
            eprintln!("Libra GPU button invoked packaged installer");
            wait(&mut host, &|h| h.app.as_ref().unwrap().last["planners"]["pending"] == false);
            let state = &host.app.as_ref().unwrap().last["planners"];
            assert_eq!(state["speech"]["rows"]["libra-cuda"]["installed"], true, "{}", state["event"]);
            host.settings["voice"] = json!(2);
            host.toggle();
            wait(&mut host, &|h| h.app.as_ref().unwrap().last["libra"] == "Ready · GPU");
            host.toggle();
            wait(&mut host, &|h| h.app.as_ref().unwrap().last["libra"] == "Unloaded");
            drop(host);
            BAR.with(|slot| slot.borrow_mut().take());
            DestroyWindow(hwnd).unwrap();
            return;
        }
        js(
            &host,
            "if(screenId==='welcome'){go('home');go('memory');send('account','otp','a@example.com')}",
        );
        wait(&mut host, &|h| h.app.as_ref().unwrap().last["account"]["code"] == true);
        js(&host, "if(sheet.open) {dismiss();send('account','verify','123456')}");
        wait(&mut host, &|h| {
            h.app.as_ref().unwrap().last["account"]["email"] == "a@example.com"
        });
        js(&host, "if(account.email){go('settings');change('mode',1)}");
        wait(&mut host, &|h| h.settings["mode"] == 1);
        wait(&mut host, &|h| h.logs["bytes"] == 0);
        js(&host, "if(screenId==='settings' && !prefs.detailedLogs){document.querySelector('[data-id=detailedLogs][aria-checked=false]').click()}");
        wait(&mut host, &|h| h.settings["detailedLogs"] == true);
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&host.path).unwrap()).unwrap()["detailedLogs"], true);
        let folder = host.path.with_file_name("Diagnostics").join("Detailed");
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("terra-s_0123456789abcdef0123456789abcdef.jsonl");
        fs::write(&file, b"log").unwrap();
        js(&host, "if(screenId==='settings' && prefs.detailedLogs){document.querySelector('[data-id=detailedLogs][aria-checked=true]').click();go('settings')}");
        wait(&mut host, &|h| h.settings["detailedLogs"] == false && h.logs["bytes"] == 3);
        js(&host, "if(screenId==='settings' && !prefs.detailedLogs){actions.clearLogs();dismiss();send('logs','size');change('sound',true)}");
        wait(&mut host, &|h| h.settings["sound"] == true);
        assert!(file.exists());
        js(&host, "if(screenId==='settings' && !sheet.open){actions.clearLogs();document.querySelector('[data-do=deleteLogs]').click()}");
        wait(&mut host, &|h| h.logs["bytes"] == 0);
        assert!(!file.exists());
        if std::env::var_os("DEW_TEST_OPEN_LOGS").is_some() {
            host.logs = Value::Null;
            js(&host, "if(screenId==='settings'){document.querySelector('[data-do=openLogs]').click()}");
            wait(&mut host, &|h| h.logs["bytes"] == 0);
            assert!(host.error.is_empty());
            eprintln!("Opened test folder {}", folder.display());
            std::thread::sleep(Duration::from_secs(3));
        }
        fs::remove_dir(&folder).unwrap();
        fs::remove_dir(folder.parent().unwrap()).unwrap();
        let speech = std::env::var_os("DEW_TEST_PACKAGED_SPEECH").is_some();
        if !downloads && !speech && !paired {
            js(&host,r#"if(screenId==='settings' && !sheet.open){
                const rows={}
                for(const key of speechKeys){
                    rows[key]={installed:false,remaining:100000000,used:0,issue:''}
                    rows[key+'-cuda']={installed:false,remaining:553162896,issue:key==='libra'?'Update driver':''}
                }
                prefs.service.speech={rows}
                mountPage('voice')
                actions.getSpeech(0)
                const choices=sheet.querySelector('select')
                if(!choices||choices.options.length!==3||choices.value!=='0'||!choices.options[1].text.includes('100 MB'))return
                dismiss()
                actions.getSpeech(2)
                if(sheet.querySelector('select')||!sheet.textContent.includes('Update driver'))return
                dismiss()
                rows.turbo.installed=rows['turbo-cuda'].installed=true
                mountPage('models')
                document.querySelector('[data-do=repairSpeech][data-id="0"]').click()
                for(const radio of sheet.querySelectorAll('.repair-files input')){
                    const box=radio.getBoundingClientRect()
                    const range=document.createRange()
                    range.selectNodeContents(radio.nextSibling)
                    const text=range.getBoundingClientRect()
                    if(!box.width||box.width>24||Math.abs(box.right+8-text.left)>1||Math.abs(box.top+box.height/2-text.top-text.height/2)>2)return
                }
                sheet.querySelector('input[value=gpu]').click()
                if(!sheet.open||!sheet.querySelector('[data-do=confirmRepair]')||prefs.service.pending)return
                sheet.querySelector('button.subtle[data-do=dismiss]').click()
                if(sheet.open)return
                const device=document.querySelector('[data-key=turboDevice]')
                device.value='1'
                device.dispatchEvent(new Event('change',{bubbles:true}))
                mountPage('settings')
            }"#);
            wait(&mut host,&|h| h.settings["turboDevice"]==1);
        }
        if downloads {
            assert!(host.python.is_some());
            js(&host, "if(screenId==='settings'){go('voice')}");
            wait(&mut host, &|h| h.app.as_ref().unwrap().last["planners"]["speech"]["rows"].is_object());
            for (index, name) in [(1, "shunya"), (2, "libra")] {
                assert_eq!(host.app.as_ref().unwrap().last["planners"]["speech"]["rows"][name]["installed"], false);
                for action in ["getSpeech", "repairSpeech"] {
                    let code = if action == "repairSpeech" {
                        format!(r#"if(!prefs.service.pending && document.querySelector('[data-do=repairSpeech][data-id="{index}"]')){{actions.repairSpeech({index});document.querySelector('[data-do=confirmRepair]').click()}}"#)
                    } else {
                        format!(r#"if(!prefs.service.pending && document.querySelector('[data-do=getSpeech][data-id="{index}"]')){{actions.getSpeech({index});const choice=document.querySelector('[data-key=downloadDevice]');if(choice)choice.value='1';document.querySelector('[data-do=confirmSpeech]').click()}}"#)
                    };
                    js(&host, &code);
                    wait(&mut host, &|h| h.app.as_ref().unwrap().last["planners"]["pending"] == true);
                    wait(&mut host, &|h| {
                        let state = &h.app.as_ref().unwrap().last["planners"];
                        state["pending"] == false
                    });
                    let state = &host.app.as_ref().unwrap().last["planners"];
                    assert!(state["event"]["error"].is_null(), "{}", state["event"]);
                    assert_eq!(state["speech"]["rows"][name]["installed"], true);
                    assert_eq!(state["event"]["action"], if action == "getSpeech" { "pull" } else { "repair" });
                    eprintln!("{name} {action} passed");
                }
            }
        }
        if speech {
            assert!(host.python.is_some());
            js(&host, "if(screenId==='settings'){go('voice')}");
            wait(&mut host, &|h| {
                h.app.as_ref().unwrap().last["planners"]["speech"]["rows"]["turbo"]["installed"] == true
            });
            js(&host, r#"if(!prefs.service.pending && installed(0)){document.querySelector('[data-do=use][data-id="0"]').click()}"#);
            wait(&mut host, &|h| h.settings["voice"] == 0);
            js(&host, r#"if(prefs.voice===0){document.querySelector('[data-do=use][data-id="2"]').click()}"#);
            wait(&mut host, &|h| h.settings["voice"] == 2);
        }
        host.settings["voice"] = if paired { json!(0) } else { json!(2) };
        host.toggle();
        if paired {
            let ready = |h: &Host| h.app.as_ref().unwrap().last["libra"] == "Ready · GPU"
                && BAR.with(|s| s.borrow().as_ref().unwrap().model == Some("turbo"));
            wait(&mut host, &ready);
            host.toggle();
            wait(&mut host, &|h| h.hidden_since.is_none());
            host.toggle();
            wait(&mut host, &ready);
            js(&host, "if(screenId==='settings'){change('voice',2)}");
            wait(&mut host, &|h| h.settings["voice"] == 2);
        }
        wait(&mut host, &|_| BAR.with(|s| {
            let slot = s.borrow();
            let b = slot.as_ref().unwrap();
            b.view.as_ref().is_some_and(|v| v.last["mode"] == 1)
        }));
        js(&host, "if(prefs.mode===1){go('settings');const menu=document.querySelector('select[data-key=mode]');menu.value='2';menu.dispatchEvent(new Event('change',{bubbles:true}))}");
        wait(&mut host, &|h| h.settings["mode"] == 2 && BAR.with(|s|s.borrow().as_ref().unwrap().mode == 2));
        host.close();
        host.toggle();
        assert!(!IsWindowVisible(hwnd).as_bool());
        host.toggle();
        assert!(IsWindowVisible(hwnd).as_bool());
        BAR.with(|s| {
            let slot = s.borrow();
            let b = slot.as_ref().unwrap();
            assert!(!b.native && !IsWindowVisible(b.expand).as_bool());
        });
        let saved: Value = serde_json::from_slice(&fs::read(&host.path).unwrap()).unwrap();
        let mut expected = json!({"mode":2,"voice":2,"complete":true,"detailedLogs":false,"sound":true});
        if !downloads && !speech && !paired { expected["turboDevice"] = json!(1); }
        if downloads {
            expected["shunyaDevice"] = json!(1);
            expected["libraDevice"] = json!(1);
        }
        assert_eq!(saved, expected);
        fs::remove_file(&host.path).unwrap();
        drop(host);
        BAR.with(|slot| slot.borrow_mut().take());
        DestroyWindow(hwnd).unwrap();
    }
}
