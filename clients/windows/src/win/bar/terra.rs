use super::*;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::core::{Interface, PWSTR};

pub(super) const MESSAGE: u32 = WM_APP + 2;
pub(super) struct View {
    pub(super) parent: HWND,
    pub(super) controller: ICoreWebView2Controller,
    pub(super) page: ICoreWebView2,
    pub(super) inbox: Rc<RefCell<Vec<Value>>>,
    pub(super) last: Value,
    deadline: Instant,
    pub(super) ready: bool,
    revision: u64,
    size: (i32, i32),
    pub(super) fitted: bool,
    drag: Option<POINT>,
}

fn glass(hwnd: HWND, inset: i32) -> windows::core::Result<()> {
    use windows::Win32::{Graphics::Dwm::DwmExtendFrameIntoClientArea, UI::Controls::MARGINS};
    unsafe {
        DwmExtendFrameIntoClientArea(
            hwnd,
            &MARGINS {
                cxLeftWidth: inset,
                cxRightWidth: inset,
                cyTopHeight: inset,
                cyBottomHeight: inset,
            },
        )
    }
}

impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            let _ = self.controller.Close();
            let _ = glass(self.parent, 0);
        }
    }
}

fn number(v: &Value, min: i32, max: i32) -> Option<i32> {
    i32::try_from(v.as_i64()?).ok().filter(|x| (min..=max).contains(x))
}

impl View {
    pub(super) fn visible(&self, visible: bool) {
        unsafe {
            let _ = self.controller.SetIsVisible(visible);
            if let Ok(page) = self.page.cast::<ICoreWebView2_19>() {
                let _ = page.SetMemoryUsageTargetLevel(if visible {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
                } else {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
                });
            }
            if let Ok(page) = self.page.cast::<ICoreWebView2_3>() {
                if visible {
                    let _ = page.Resume();
                } else if self.ready {
                    let _ = page.TrySuspend(&TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(()))));
                }
            }
        }
    }

    pub(super) fn open(hwnd: HWND) -> std::result::Result<Self, Box<dyn std::error::Error>> {
        Self::create(hwnd, false)
    }

    pub(super) fn create(hwnd: HWND, companion: bool) -> std::result::Result<Self, Box<dyn std::error::Error>> {
        let profile = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("No local profile")?)
            .join("Dew/TerraWebView");
        let (tx, rx) = channel();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                CreateCoreWebView2EnvironmentWithOptions(
                    PCWSTR::null(),
                    &HSTRING::from(profile.as_os_str()),
                    None,
                    &handler,
                )
                .map_err(Into::into)
            }),
            Box::new(move |hr, env| {
                hr?;
                let _ = tx.send(env);
                Ok(())
            }),
        )?;
        let env = rx.recv()?.ok_or("No WebView2 environment")?;
        let (tx, rx) = channel();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe { env.CreateCoreWebView2Controller(hwnd, &handler).map_err(Into::into) }),
            Box::new(move |hr, c| {
                hr?;
                let _ = tx.send(c);
                Ok(())
            }),
        )?;
        let controller = rx.recv()?.ok_or("No WebView2 controller")?;
        unsafe { controller.SetIsVisible(false)?; }
        let inbox = Rc::new(RefCell::new(Vec::new()));
        let queue = inbox.clone();
        unsafe {
            let page = controller.CoreWebView2()?;
            let settings = page.Settings()?;
            settings.SetAreDevToolsEnabled(false)?;
            settings.SetAreDefaultContextMenusEnabled(false)?;
            settings.SetIsStatusBarEnabled(false)?;
            settings.SetIsZoomControlEnabled(false)?;
            let forms = settings.cast::<ICoreWebView2Settings4>()?;
            forms.SetIsPasswordAutosaveEnabled(false)?;
            forms.SetIsGeneralAutofillEnabled(false)?;
            settings
                .cast::<ICoreWebView2Settings3>()?
                .SetAreBrowserAcceleratorKeysEnabled(false)?;
            controller
                .cast::<ICoreWebView2Controller4>()?
                .SetAllowExternalDrop(false)?;
            controller
                .cast::<ICoreWebView2Controller2>()?
                .SetDefaultBackgroundColor(COREWEBVIEW2_COLOR::default())?;
            let mut token = 0;
            let first = Cell::new(true);
            page.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut uri = PWSTR::null();
                        args.Uri(&mut uri)?;
                        let url = CoTaskMemPWSTR::from(uri).to_string();
                        args.SetCancel(
                            !first.replace(false) || url != if companion { "https://dew.invalid/app.html" } else { "https://dew.invalid/Terra.html" },
                        )?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            page.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetHandled(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            page.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut raw = PWSTR::null();
                        args.WebMessageAsJson(&mut raw)?;
                        let data = CoTaskMemPWSTR::from(raw).to_string();
                        if data.len() < 16384
                            && let Ok(Value::Array(a)) = serde_json::from_str(&data)
                        {
                            queue.borrow_mut().push(Value::Array(a));
                            PostMessageW(Some(hwnd), MESSAGE, WPARAM(0), LPARAM(0))?;
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            controller.SetBounds(RECT {
                right: 400,
                bottom: 200,
                ..Default::default()
            })?;
            let exe = std::env::current_exe()?;
            let dir = exe.parent().ok_or("Missing executable folder")?;
            let folder = if cfg!(test) { dir.parent().unwrap_or(dir) } else { dir }.join("companion");
            let file = if companion { "app.html" } else { "Terra.html" };
            if !folder.join(file).is_file() { return Err("Missing Dew UI files".into()); }
            page.cast::<ICoreWebView2_3>()?.SetVirtualHostNameToFolderMapping(
                w!("dew.invalid"), &HSTRING::from(folder.as_os_str()), COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY)?;
            page.Navigate(&HSTRING::from(format!("https://dew.invalid/{file}")))?;
            if companion { controller.SetIsVisible(true)?; } else { glass(hwnd, -1)?; }
            Ok(Self {
                parent: hwnd,
                controller,
                page,
                inbox,
                last: Value::Null,
                deadline: Instant::now() + Duration::from_secs(6),
                ready: false,
                revision: 0,
                size: (400, 200),
                fitted: false,
                drag: None,
            })
        }
    }

    pub(super) fn focus(&self) {
        unsafe {
            let _ = self.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        }
    }

    pub(super) fn layout(&self, hwnd: HWND, anchor: &mut Option<POINT>, relocate: bool) {
        unsafe {
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let px = |v: i32| (v * dpi + 48) / 96;
            let (w, h) = (px(self.size.0), px(self.size.1));
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let monitor = anchor.map_or_else(
                || MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
                |p| MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST),
            );
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return;
            }
            let area = info.rcWork;
            let mut pt = anchor.unwrap_or(POINT {
                x: area.right - w / 2 - px(24),
                y: area.bottom - px(28),
            });
            if relocate {
                pt.x = if pt.x > (area.left + area.right) / 2 {
                    area.left + w / 2 + px(24)
                } else {
                    area.right - w / 2 - px(24)
                };
                *anchor = Some(pt);
            }
            let origin = position(area, pt, w, h);
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), origin.x, origin.y, w, h, SWP_NOACTIVATE);
            let _ = self.controller.SetBounds(RECT {
                right: w,
                bottom: h,
                ..Default::default()
            });
            let _ = self.controller.NotifyParentWindowPositionChanged();
            // Exclude transparent margins. Startup has no hit area until the first frame.
            let region = if self.fitted {
                let pad = px(12);
                CreateRoundRectRgn(pad, pad, w - pad + 1, h - pad + 1, px(50), px(50))
            } else {
                CreateRectRgn(0, 0, 0, 0)
            };
            if SetWindowRgn(hwnd, Some(region), true) == 0 {
                let _ = DeleteObject(region.into());
            }
        }
    }
}

impl Bar {
    pub(super) fn sync_page(&mut self) {
        let Some(view) = &self.view else { return };
        if !view.fitted && Instant::now() > view.deadline {
            eprintln!("Terra page failed to start, using native bar");
            self.use_native();
            return;
        }
        if !view.ready || !unsafe { IsWindowVisible(self.hwnd) }.as_bool() {
            return;
        }
        let idle = self.idle();
        let pause = self.pause.is_some();
        let speaking = self.playback.is_some();
        let scope = get(self.scope);
        let status = get(self.status);
        let reply = get(self.reply);
        let planners = self.planners.bar_state();
        let account = self.account.display();
        self.feedback.observe(feedback::bar_error(&status, &reply, &planners, &account));
        let state = json!({
            "feedback":self.feedback.state(),
            "approval":self.approval.as_ref().map(|(id,_,active)| json!({"id":id,"active":active})),
            "planners":planners, "account":account, "transcript":self.transcript,"showTranscript":self.show_transcript,"sound":self.sound,"listening":pause,
            "status":status,"reply":reply,"draft":get(self.task),"revision":view.revision,
            "speaking":self.playback.as_ref().is_some_and(|cancel| !cancel.load(Ordering::Acquire)),
            "idle":idle,"busy":self.job.is_some(),"expanded":self.expanded,"consent":self.consent.is_some(),
            "mode":self.mode,"target":scope.split_once('·').map_or(scope.as_str(),|(_,s)|s.trim()),"targetApp":self.app,
            "interrupt":self.interruptible.load(Ordering::Acquire),"settings":idle && self.job.is_none() && self.consent.is_none(),
            "recognizers":self.recognizers,"model":self.model,"toggle":idle||pause,"mic":(idle&&self.model.is_some())||pause||speaking,
            "micLabel":if speaking{"Interrupt speech"}else if pause{"Pause microphone"}else{"Start microphone"}
        });
        let view = self.view.as_mut().unwrap();
        if state != view.last {
            unsafe {
                if view
                    .page
                    .PostWebMessageAsJson(&HSTRING::from(state.to_string()))
                    .is_err()
                {
                    self.use_native();
                    return;
                }
            }
            view.last = state;
        }
    }

    pub(super) fn messages(&mut self) {
        let Some(view) = &self.view else { return };
        let messages = std::mem::take(&mut *view.inbox.borrow_mut());
        for m in messages {
            let idle = self.idle();
            let Some(view) = &mut self.view else { return };
            let Some(action) = m[0].as_str() else { continue };
            if self.approval.is_some() && !matches!(action, "fit" | "stop" | "decision") { continue; }
            if matches!(action, "decision" | "draft" | "send" | "mic" | "allow" | "always" | "account" | "notes")
                && m.as_array().and_then(|v| v.last()).and_then(Value::as_u64) != Some(self.account.epoch)
            { continue; }
            let hwnd = self.hwnd;
            match action {
                "decision" => {
                    use runner::ApprovalInput::*;
                    let Some((id, tx, _)) = &self.approval else { continue };
                    if m[1] != *id { continue; }
                    let decision = match m[2].as_str() {
                        Some("deny") => Deny,
                        Some("approve") => Approve,
                        Some("mic") => Mic,
                        _ => Cancel,
                    };
                    if matches!(decision, Approve | Mic) && (!m[3].is_boolean()
                        || !super::super::monitor::physical_review(m[3] == true)) { continue; }
                    let tx = tx.clone();
                    let decision = if matches!(decision, Approve | Mic) && !self.restore_target(true) {
                        Cancel
                    } else { decision };
                    if decision != Mic { self.close_approval(); }
                    let _ = tx.send(decision);
                }
                "feedback" if m[3] == self.account.epoch => self.feedback.action(&m[1], &m[2]),
                "feedback-form" if m[1] == self.account.epoch => feedback::open_form(hwnd),
                "feedback-logs" if m[1] == self.account.epoch => feedback::open_logs(),
                "ready" => view.ready = true,
                "notes" if m[1]=="list" && self.expanded && self.consent.is_none() => self.account.notes(&m),
                "notes" if matches!(m[1].as_str(),Some("approve"|"skip"|"both"|"old")) && self.expanded && self.consent.is_none() => self.account.notes(&m),
                "test-model" if self.job.is_none() && self.consent.is_none() && m[5]==self.account.epoch =>
                    self.planners.action(&m, self.loading.is_some() || self.playback.is_some()),
                "cancel-test" if self.planners.in_bar && m[2]==self.account.epoch && m[1]==self.planners.revision =>
                    self.planners.action(&json!(["cancel",""]), false),
                "use" if !self.planners.busy() && self.job.is_none() && m[3]==self.account.epoch => self.planners.choose(&m),
                "transcript" if m[1].is_boolean() => {
                    self.show_transcript = m[1]==true;
                    if !self.show_transcript { self.transcript.clear(); }
                }
                "hide" | "companion" => unsafe {
                    let msg=if action=="hide"{host::TOGGLE}else{host::APP};
                    let _=PostMessageW(Some(hwnd),msg,WPARAM(0),LPARAM(0));
                }
                "fit" => {
                    let (Some(w), Some(h)) = (number(&m[1], 80, 700), number(&m[2], 60, 8192)) else {
                        continue;
                    };
                    view.size = (w, h);
                    view.fitted = true;
                    self.layout();
                }
                "drag" => unsafe {
                    let mut r = RECT::default();
                    if GetWindowRect(hwnd, &mut r).is_ok() {
                        view.drag = Some(POINT {
                            x: (r.left + r.right) / 2,
                            y: r.bottom,
                        })
                    }
                },
                "shift" => {
                    if let (Some(p), Some(x), Some(y)) =
                        (view.drag, number(&m[1], -65536, 65536), number(&m[2], -65536, 65536))
                    {
                        let dpi = unsafe { GetDpiForWindow(hwnd) } as i32;
                        self.anchor = Some(POINT {
                            x: p.x + x * dpi / 96,
                            y: p.y + y * dpi / 96,
                        });
                        self.layout();
                    }
                }
                "end" => view.drag = None,
                "exit" => unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                },
                "draft" | "send" if self.consent.is_none() && self.expanded => {
                    let Some(text) = m[1]
                        .as_str()
                        .filter(|s| s.encode_utf16().count() <= 1800 && !s.contains('\0'))
                    else {
                        continue;
                    };
                    if action == "draft" {
                        let Some(n) = m[2].as_u64() else { continue };
                        view.revision = n;
                    }
                    set(self.task, text);
                    if action == "send" {
                        self.start(false)
                    }
                }
                "allow" if self.consent.is_some() => self.command(SEND),
                "always" if self.consent.is_some() && m[1] == true => self.command(MODEL),
                "stop" => self.command(STOP),
                "mic" if self.consent.is_none() => self.command(MIC),
                "expand" => self.command(EXPAND),
                "targets" if idle && self.mode != 3 && self.consent.is_none() => unsafe {
                    let targets = json!({"targets": Self::apps()});
                    let _ = view.page.PostWebMessageAsJson(&HSTRING::from(targets.to_string()));
                },
                "set-mode" if self.idle() && self.consent.is_none() => {
                    if let Some(mode) = m[1].as_u64().filter(|n| *n < 4) {
                        let before = (self.mode, self.app.clone());
                        self.mode = mode as usize;
                        if self.mode == 3 { self.app.clear(); }
                        self.selection_changed(before);
                    }
                },
                "set-target" if self.idle() && self.mode != 3 && self.consent.is_none() => {
                    if let Some(name) = m[1].as_str().filter(|name| Self::apps().contains(*name)) {
                        let before = (self.mode, self.app.clone());
                        self.app = name.to_string();
                        self.selection_changed(before);
                    }
                },
                "interrupt" if m[1].is_boolean()=>self.interruptible.store(m[1]==true,Ordering::Release),
                "model" if !self.planners.busy() && self.idle() && self.job.is_none() && self.consent.is_none() => {
                    match (action, &m[1]) {
                        ("model", Value::String(name)) if name.is_empty() => self.keyboard(),
                        ("model", Value::String(name)) if name == "turbo" => self.load_model("turbo"),
                        ("model", Value::String(name)) if name == "shunya" => self.load_model("shunya"),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
}

// Exercises the real WebView2 bridge with synthetic state and no microphone or brain.
#[test]
#[ignore = "requires an interactive Windows desktop with WebView2"]
fn terra_bridge() {
    let hwnd = create().unwrap();
    unsafe {
        let mut bar = Bar::new(hwnd).unwrap();
        bar.account = super::super::memory::fixture("bridge");
        assert_eq!(bar.mode, 3);
        bar.layout(); // A companion setting can change before the first toggle.
        bar.view = Some(View::open(hwnd).unwrap());
        bar.view.as_ref().unwrap().visible(true);
        bar.model = Some("turbo");
        set(bar.status, "Ready");
        bar.layout();
        BAR.with(|slot| *slot.borrow_mut() = Some(bar));
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let mut step = 0;
        let mut wait = |condition: fn(&Bar) -> bool| {
            step += 1;
            let start = Instant::now();
            loop {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                if BAR.with(|s| condition(s.borrow().as_ref().unwrap())) {
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(6), "bridge timeout at step {step}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let js = |code: &str| {
            BAR.with(|s| {
                let slot = s.borrow();
                let page = &slot.as_ref().unwrap().view.as_ref().unwrap().page;
                page.ExecuteScript(&HSTRING::from(code), None).unwrap();
            })
        };
        let when = |condition: &str, code: &str| {
            js(&format!("(function ready(){{if({condition}){{{code}}}else setTimeout(ready,16)}})()"));
        };
        wait(|b| b.view.as_ref().unwrap().fitted);
        BAR.with(|slot| {
            let slot = slot.borrow();
            let b = slot.as_ref().unwrap();
            for child in [b.mic, b.status, b.scope, b.models, b.expand, b.stop, b.task, b.send, b.reply] {
                assert!(!windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(child).as_bool());
                assert!(!IsWindowVisible(child).as_bool(), "native control overlapping Ripple");
            }
        });
        let expand = BAR.with(|s| s.borrow().as_ref().unwrap().expand);
        SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(EXPAND)), Some(LPARAM(expand.0 as isize)));
        assert!(BAR.with(|s| !s.borrow().as_ref().unwrap().expanded));
        js("document.getElementById('expand').click()");
        wait(|b| b.expanded && b.view.as_ref().unwrap().size.1 > 130);
        js("document.getElementById('gear').click();const modeSelect=document.getElementById('mode');modeSelect.value='0';modeSelect.dispatchEvent(new Event('change'))");
        wait(|b| b.mode == 0);
        when(
            "!document.getElementById('target').disabled && modeSelect.value==='0'",
            "modeSelect.value='3';modeSelect.dispatchEvent(new Event('change'))",
        );
        wait(|b| b.mode == 3 && b.expanded);
        when(
            "document.getElementById('target').disabled && modeSelect.value==='3' && document.getElementById('model').value==='turbo'",
            "const t=document.getElementById('theme'); t.click(); if(document.documentElement.classList.contains('dark')===t.checked) document.getElementById('interrupt').click()",
        );
        wait(|b| !b.interruptible.load(Ordering::Acquire) && b.view.as_ref().unwrap().size.1 > 310);
        SetTimer(Some(hwnd), 1, 50, None);
        js("document.getElementById('showTranscript').click();chrome.webview.postMessage(['cloud',true,0]);chrome.webview.postMessage(['draft','stale',99,1])");
        wait(|b| !b.show_transcript);
        assert!(BAR.with(|s| get(s.borrow().as_ref().unwrap().task).is_empty()));
        js("document.getElementById('gear').click()");
        wait(|b| b.view.as_ref().unwrap().size.1 < 310);
        js("document.getElementById('size').dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowRight'}))");
        wait(|b| b.view.as_ref().unwrap().size.0 == 434);
        // A second WebView must receive just the activity signal, even with a nonempty draft.
        let dashboard = View::create(hwnd, true).unwrap();
        let until = Instant::now() + Duration::from_secs(6);
        let received = |tag: &str| {
            while !dashboard.inbox.borrow().iter().any(|m| m[0] == tag) {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                assert!(Instant::now() < until, "missing dashboard message {tag}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        received("ready");
        dashboard.page.ExecuteScript(&HSTRING::from(
            "window.probe=new BroadcastChannel('dew-mascot');probe.onmessage=e=>chrome.webview.postMessage(['signal',e.data]);chrome.webview.postMessage(['armed'])"
        ), None).unwrap();
        received("armed");
        js("let field=document.getElementById('draft');field.value='test draft';field.dispatchEvent(new Event('input'));document.getElementById('expand').click()");
        received("signal");
        assert!(dashboard.inbox.borrow().iter().any(|m| *m == json!(["signal", "typing"])));
        drop(dashboard);
        wait(|b| !b.expanded && get(b.task) == "test draft");
        let (updates, events) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        BAR.with(|s| {
            let mut slot = s.borrow_mut();
            let b = slot.as_mut().unwrap();
            b.job = Some((stop.clone(), events, std::thread::spawn(|| {})));
        });
        let event = |update, expected: &str| {
            updates.send(update).unwrap();
            let state = BAR.with(|s| {
                let mut slot = s.borrow_mut();
                let b = slot.as_mut().unwrap();
                b.tick();
                b.sync_page();
                assert!(!IsWindowVisible(b.stop).as_bool());
                b.view.as_ref().unwrap().last.clone()
            });
            assert_eq!(state["status"], expected);
            assert_eq!(state["speaking"], expected == "Speaking");
        };
        use FrontendEvent as E;
        use Update::Event;
        event(Event(E::Preparing), "Starting mic");
        let (pause, paused) = channel();
        BAR.with(|cell| {
            let mut slot = cell.borrow_mut();
            let bar = slot.as_mut().unwrap();
            set(bar.reply, "Last reply");
            bar.finished_reply = true;
        });
        event(Event(E::Listening(pause)), "Listening");
        assert_eq!(BAR.with(|s| get(s.borrow().as_ref().unwrap().reply)), "Last reply");
        event(Event(E::VoiceActivity(true)), "Hearing you");
        assert!(BAR.with(|s| get(s.borrow().as_ref().unwrap().reply).is_empty()));
        event(Event(E::Transcript("private".into())), "Hearing you");
        assert!(BAR.with(|s| s.borrow().as_ref().unwrap().transcript.is_empty()));
        when("document.getElementById('status').textContent==='Hearing you' && document.getElementById('mascot').src.endsWith(matchMedia('(prefers-reduced-motion: reduce)').matches?'hearing-still.webp':'hearing.webp') && document.getElementById('mascot').naturalWidth>0", "document.getElementById('talk').click()");
        wait(|b| b.pause.is_none());
        paused.recv().unwrap();
        event(Event(E::Paused(channel().0)), "Paused");
        BAR.with(|s| s.borrow_mut().as_mut().unwrap().follow = None);
        event(Event(E::Working), "Working");
        event(Event(E::Progress("Trying another approach (2/3)".into())), "Trying another approach (2/3)");
        event(Event(E::Progress("Checking what changed".into())), "Checking what changed");
        event(Event(E::Progress("Thinking".into())), "Thinking");
        let playback = Arc::new(AtomicBool::new(false));
        event(Update::Speaking(playback.clone()), "Speaking");
        event(Update::Silent, "Thinking");
        event(Update::Speaking(playback.clone()), "Speaking");
        when(
            "document.getElementById('mascot').getAttribute('src') === (matchMedia('(prefers-reduced-motion: reduce)').matches ? 'media/speaking-still.webp' : 'media/speaking.webp') && document.getElementById('mascot').complete && document.getElementById('mascot').naturalWidth > 0",
            "document.getElementById('talk').click()",
        );
        wait(|b| get(b.status) == "Interrupted" && b.view.as_ref().unwrap().last["speaking"] == false);
        assert!(playback.load(Ordering::Acquire) && !stop.load(Ordering::Acquire));
        event(Update::Silent, "Thinking");
        event(Event(E::FollowUp(channel().0)), "Your turn");
        event(Update::NeedsReply, "Your turn");
        event(Event(E::FollowUp(channel().0)), "Reply needed");
        event(Event(E::Progress("Done".into())), "Done");
        event(Event(E::Progress("Blocked".into())), "Blocked");
        let (choice, decisions) = channel();
        event(Event(E::Approval("test".into(), "Send to fixture?".into(), false, choice)), "Approve action?");
        when("document.getElementById('allow').textContent==='Approve once' && document.getElementById('always').hidden && !document.getElementById('review').hidden",
             "document.getElementById('allow').click();chrome.webview.postMessage(['decision','test','approve',false,0]);chrome.webview.postMessage(['decision','stale','deny',false,0]);chrome.webview.postMessage(['decision','test','deny',false,0])");
        wait(|b| b.approval.is_none());
        assert_eq!(decisions.try_recv().unwrap(), runner::ApprovalInput::Deny);
        assert!(decisions.try_recv().is_err());
        let (tx, rx) = channel();
        BAR.with(|s| {
            let mut slot = s.borrow_mut();
            let bar = slot.as_mut().unwrap();
            bar.consent = Some(tx);
            bar.notice("Share with the planner?");
            bar.sync_page();
        });
        wait(|b| b.view.as_ref().unwrap().last["consent"] == true);
        when("!document.getElementById('review').hidden && !document.getElementById('always').hidden && document.getElementById('allow').textContent==='Allow once'", "document.getElementById('decline').click()");
        wait(|b| b.consent.is_none());
        assert!(rx.recv().unwrap().is_none());
        assert!(stop.load(Ordering::Acquire));
        event(Update::Finished(Ok(())), "Stopped");
        BAR.with(|s| {
            let mut slot = s.borrow_mut();
            let b = slot.as_mut().unwrap();
            let (tx, events) = channel();
            b.job = Some((Arc::new(AtomicBool::new(false)), events, std::thread::spawn(|| {})));
            b.blocked = false;
            tx.send(Update::Finished(Err("Fixture error".into()))).unwrap();
            b.tick();
            assert_eq!(get(b.status), "Error");
            assert_eq!(get(b.reply), "Fixture error");
            let (tx, events) = channel();
            let (answer, decision) = channel();
            let stopped = Arc::new(AtomicBool::new(false));
            let interrupted = Arc::new(AtomicBool::new(false));
            b.job = Some((stopped.clone(), events, std::thread::spawn(|| {})));
            tx.send(Update::Speaking(interrupted.clone())).unwrap();
            tx.send(Update::Consent("Review request".into(), answer)).unwrap();
            b.tick();
            let view = b.view.as_mut().unwrap();
            view.fitted = false;
            view.deadline = Instant::now() - Duration::from_secs(1);
            b.sync_page();
            assert!(b.native && b.view.is_none() && IsWindowVisible(b.mic).as_bool());
            assert_eq!(get(b.task), "test draft");
            assert!(get(b.reply).contains("Review request"));
            assert!(IsWindowVisible(b.stop).as_bool() && IsWindowVisible(b.send).as_bool());
            assert!(b.consent.is_some() && !stopped.load(Ordering::Acquire));
            b.cancel();
            assert!(decision.recv().unwrap().is_none());
            assert!(stopped.load(Ordering::Acquire) && interrupted.load(Ordering::Acquire));
            tx.send(Update::Finished(Ok(()))).unwrap();
            b.tick();
        });
        BAR.with(|s| s.borrow_mut().take());
        DestroyWindow(hwnd).unwrap();
    }
}
