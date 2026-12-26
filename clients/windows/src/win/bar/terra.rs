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
    parent: HWND,
    controller: ICoreWebView2Controller,
    page: ICoreWebView2,
    inbox: Rc<RefCell<Vec<Value>>>,
    last: Value,
    deadline: Instant,
    ready: bool,
    revision: u64,
    size: (i32, i32),
    boxes: Vec<[i32; 4]>,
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
    pub(super) fn open(hwnd: HWND) -> std::result::Result<Self, Box<dyn std::error::Error>> {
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
                            !first.replace(false) || !(url == "about:blank" || url.starts_with("data:text/html")),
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
            controller.SetIsVisible(true)?;
            let html =
                include_str!("../../../terra/Terra.html").replace("/*DEW*/", include_str!("../../../terra/bar.js"));
            page.NavigateToString(&HSTRING::from(html))?;
            glass(hwnd, -1)?;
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
                boxes: vec![],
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
            if self.boxes.is_empty() {
                return;
            }
            // Cut out the HTML margins so clicks reach the app behind Terra.
            let region = CreateRectRgn(0, 0, 0, 0);
            for (i, &[l, t, r, b]) in self.boxes.iter().enumerate() {
                let radius = px(if i == 0 {
                    8
                } else if i == 1 {
                    46
                } else {
                    26
                });
                let part = CreateRoundRectRgn(px(l), px(t), px(r) + 1, px(b) + 1, radius, radius);
                CombineRgn(Some(region), Some(region), Some(part), RGN_OR);
                let _ = DeleteObject(part.into());
            }
            if SetWindowRgn(hwnd, Some(region), true) == 0 {
                let _ = DeleteObject(region.into());
            }
        }
    }
}

impl Bar {
    pub(super) fn sync_page(&mut self) {
        let Some(view) = &self.view else { return };
        if view.boxes.is_empty() && Instant::now() > view.deadline {
            eprintln!("Terra page failed to start, using native bar");
            self.view = None;
            self.layout();
            return;
        }
        if !view.ready {
            return;
        }
        let idle = self.idle();
        let pause = self.pause.is_some();
        let speaking = self.playback.is_some();
        let scope = get(self.scope);
        let state = json!({
            "account":self.account.display(),
            "status":get(self.status),"reply":get(self.reply),"draft":get(self.task),"revision":view.revision,
            "idle":idle,"busy":self.job.is_some(),"expanded":self.expanded,"consent":self.consent.is_some(),
            "mode":self.mode,"target":scope.split_once('·').map_or(scope.as_str(),|(_,s)|s.trim()),"targetApp":self.app,
            "cloud":self.cloud,"interrupt":self.interruptible,"settings":idle && self.job.is_none() && self.consent.is_none(),
            "model":self.model,"toggle":idle||pause,"mic":(idle&&self.model.is_some())||pause||speaking,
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
                    self.view = None;
                    self.layout();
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
            if matches!(action, "draft" | "send" | "mic" | "allow" | "account" | "notes")
                && m.as_array().and_then(|v| v.last()).and_then(Value::as_u64) != Some(self.account.epoch)
            { continue; }
            let hwnd = self.hwnd;
            match action {
                "ready" => view.ready = true,
                "notes" if self.expanded && self.consent.is_none() => self.account.notes(&m),
                "account" if self.expanded && self.consent.is_none() => {
                    let epoch = self.account.epoch;
                    self.account.action(m[1].as_str().unwrap_or_default(), m[2].as_str().unwrap_or_default());
                    if epoch != self.account.epoch { self.reset_chat(); }
                }
                "fit" => {
                    let (Some(w), Some(h)) = (number(&m[1], 80, 700), number(&m[2], 60, 8192)) else {
                        continue;
                    };
                    let Ok(boxes) = serde_json::from_value::<Vec<[i32; 4]>>(m[3].clone()) else {
                        continue;
                    };
                    if !(2..=3).contains(&boxes.len())
                        || boxes
                            .iter()
                            .any(|&[l, t, r, b]| l < 0 || t < 0 || l >= r || t >= b || r > w + 1 || b > 8192)
                    {
                        continue;
                    }
                    view.size = (w, h);
                    view.boxes = boxes;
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
                "model" | "cloud" | "interrupt" if self.idle() && self.job.is_none() && self.consent.is_none() => {
                    match (action, &m[1]) {
                        ("model", Value::String(name)) if name == "turbo" => self.load_model("turbo"),
                        ("model", Value::String(name)) if name == "shunya" => self.load_model("shunya"),
                        ("cloud", Value::Bool(on)) => self.set_cloud(*on),
                        ("interrupt", Value::Bool(on)) => self.interruptible = *on,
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
        bar.view = Some(View::open(hwnd).unwrap());
        bar.model = Some("turbo");
        set(bar.status, "Ready");
        bar.layout();
        BAR.with(|slot| *slot.borrow_mut() = Some(bar));
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let wait = |condition: fn(&Bar) -> bool| {
            let start = Instant::now();
            loop {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                if BAR.with(|s| condition(s.borrow().as_ref().unwrap())) {
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(6), "bridge timeout");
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
        wait(|b| b.view.as_ref().unwrap().boxes.len() == 2);
        js("document.getElementById('expand').click()");
        wait(|b| b.expanded && b.view.as_ref().unwrap().size.0 > 330);
        js("const m=document.getElementById('mode');m.value='0';m.dispatchEvent(new Event('change'))");
        wait(|b| b.mode == 0);
        js("if(!document.getElementById('target').disabled && getComputedStyle(document.getElementById('mode')).backgroundColor===getComputedStyle(document.getElementById('model')).backgroundColor){const m=document.getElementById('mode');m.value='3';m.dispatchEvent(new Event('change'))}");
        wait(|b| b.mode == 3 && b.expanded);
        js(
            "document.getElementById('gear').click(); document.getElementById('theme').click(); if(document.getElementById('target').disabled && document.getElementById('mode').value==='3' && document.getElementById('model').value==='turbo' && document.documentElement.classList.contains('dark')===document.getElementById('theme').checked) document.getElementById('interrupt').click()",
        );
        wait(|b| !b.interruptible && b.view.as_ref().unwrap().size.1 > 310);
        SetTimer(Some(hwnd), 1, 50, None);
        // Drive each step only after the page has rendered the native reply.
        js(r#"(()=>{
            const el=id=>document.getElementById(id), submit=el('accountSubmit');
            document.querySelector('#memory summary').click();
            el('email').value='a@example.invalid';
            chrome.webview.addEventListener('message',function step({data:{account:a}}){
                if(!a||a.pending)return;
                if(a.code && submit.textContent==='Verify code'){
                    el('draft').value='guest draft';
                    el('draft').dispatchEvent(new Event('input'));
                    el('otp').value='123456';
                    submit.click();
                }else if(a.epoch===1 && !el('otp').value && !el('draft').value &&
                         el('accountStatus').textContent.includes('a@example.invalid') &&
                         document.querySelector('#noteList textarea')?.value==='Keep replies short.' &&
                         el('shortNote').hidden && a.proposal && !el('noteApproval').hidden &&
                         el('approvalText').textContent==='I have asthma' && el('approvalInfo').textContent.includes('Supabase')){
                    el('approveNote').click();
                }else if(a.justSaved && !el('memorySaved').hidden &&
                         el('memorySaved').textContent.includes('Memory saved')){
                    chrome.webview.removeEventListener('message',step);
                    submit.click();
                }
            });
            submit.click();
        })()"#);
        wait(|b| b.account.epoch==1 && b.account.display()["saving"]==false);
        BAR.with(|s| {
            let mut slot=s.borrow_mut();
            let bar=slot.as_mut().unwrap();
            let (tx,_rx)=std::sync::mpsc::channel();
            bar.account.recall("I have asthma".into(),tx);
            // Wait in the test while the synthetic lookup runs.
            let start=Instant::now();
            while bar.account.display()["saving"]==true {
                bar.account.poll();
                assert!(start.elapsed()<Duration::from_secs(2));
                std::thread::yield_now();
            }
            assert!(bar.account.propose(freefall_client_core::protocol::MemoryProposed {
                project_name:None,task_id:1,proposal_id:"a".repeat(32),kind:"fact".into(),topic_key:"health".into(),
                body:"I have asthma".into(),sensitive:true
            }));
            bar.sync_page();
        });
        wait(|b| b.account.epoch == 2 && b.account.display()["email"].is_null() && get(b.task).is_empty());
        js("chrome.webview.postMessage(['draft','stale',99,1]);document.getElementById('memory').open=false");
        js(
            "const source=document.getElementById('source'); source.value='Cloud'; source.dispatchEvent(new Event('change'))",
        );
        wait(|b| b.cloud);
        assert!(BAR.with(|s| get(s.borrow().as_ref().unwrap().task).is_empty()));
        js("source.value='Local';source.dispatchEvent(new Event('change'));document.getElementById('gear').click()");
        wait(|b| !b.cloud && b.view.as_ref().unwrap().size.1 < 310);
        js("document.getElementById('size').dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowRight'}))");
        wait(|b| b.view.as_ref().unwrap().size.0 > 360);
        js(
            "let field=document.getElementById('draft');field.value='test draft';field.dispatchEvent(new Event('input'));document.getElementById('expand').click()",
        );
        wait(|b| !b.expanded && get(b.task) == "test draft");
        let (tx, rx) = channel();
        BAR.with(|s| {
            let mut slot = s.borrow_mut();
            let bar = slot.as_mut().unwrap();
            bar.consent = Some(tx);
            bar.notice("Share with the planner?");
            bar.sync_page();
        });
        wait(|b| b.view.as_ref().unwrap().boxes.len() == 3);
        js("document.getElementById('stop').click()");
        wait(|b| b.consent.is_none());
        assert!(!rx.recv().unwrap());
        BAR.with(|s| s.borrow_mut().take());
        DestroyWindow(hwnd).unwrap();
    }
}
