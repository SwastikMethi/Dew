//! One client session with the brain: send frames and element tables, run the
//! brain's commands through the mode gate, answer confirmations and queries.
//!
//! Defaults are the safe ones: dry-run mode (plan, post nothing), full-screen
//! capture unless the user picks Private mode, confirmations denied by a
//! client without UI, Esc twice stops everything.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::backend::{AxAction, Backends};
use crate::lines::{self, Line};
use crate::media::{self, MediaKind};
use crate::owner;
use crate::plan::{self, Mapping};
use crate::privacy::{self, CaptureScope, FrameGuard, TargetBinding};
use crate::protocol::*;
use crate::safety::{self, ConfirmPolicy, Decision, InputArbiter, UserEvent};
use crate::transport::{Incoming, Transport};

pub const STOPPED_DURING_PROMPT: &str = "Stopped during prompt";

#[test]
fn element_recovery_only_retries_actions_known_not_to_have_run() {
    use crate::backend::{Accessibility, Input};
    use crate::privacy::AxNode;
    use std::cell::Cell;
    use std::rc::Rc;
    const APP: TargetBinding = TargetBinding { pid: 42, start_time: 7 };
    struct Ax { calls: Rc<Cell<usize>>, ambiguous: bool }
    impl Accessibility for Ax {
        fn foreground(&self) -> Option<(TargetBinding, isize)> { Some((APP, 123)) }
        fn tree(&mut self, _: TargetBinding, _: [f64; 4], _: [u32; 2]) -> Result<Vec<AxNode>, String> {
            Ok(vec![AxNode { role: "button".into(), title: Some("Extensions".into()), enabled: true,
                owner: Some(APP), rect: [10, 10, 20, 20], ..Default::default() }])
        }
        fn act(&mut self, _: TargetBinding, _: &AxElement, _: &AxAction) -> Result<&'static str, String> {
            self.calls.set(self.calls.get() + 1);
            Err(if self.ambiguous { "uia: act: ax-press: action may have occurred" }
                else { "uia: unavailable: ax-press" }.into())
        }
    }
    struct Pointer(Rc<Cell<usize>>, bool);
    impl Input for Pointer {
        fn name(&self) -> &'static str { "test" }
        fn focused_window(&self) -> Option<usize> { Some(if self.1 { 456 } else { 123 }) }
        fn post(&mut self, events: &[plan::PlannedEvent], _: Mode, target: Option<TargetBinding>) -> Result<&'static str, String> {
            assert_eq!(target, Some(APP));
            assert_eq!(events.len(), 3);
            self.0.set(self.0.get() + 1);
            Ok("hid-events")
        }
        fn release_all(&mut self) -> Result<Vec<String>, String> { Ok(vec![]) }
    }
    for (ambiguous, focus_changed) in [(false, false), (true, false), (false, true)] {
        let calls = Rc::new(Cell::new(0));
        let clicks = Rc::new(Cell::new(0));
        let (mut backends, _) = crate::fakes::backends(None);
        backends.ax = Box::new(Ax { calls: calls.clone(), ambiguous });
        backends.input = Box::new(Pointer(clicks.clone(), focus_changed));
        let mut cfg = ClientConfig::new("test");
        cfg.mode = Mode::Drive;
        cfg.drive_consent = true;
        cfg.scope = CaptureScope::Private { display: 1, binding: APP, name: "test".into() };
        let mut c = Client::new(cfg, crate::transport::mem_pair().0, backends);
        let m = Mapping { region: [0., 0., 100., 100.], frame: [100, 100] };
        c.frames.push_back((1, m, Some(123)));
        let tree = c.b.ax.tree(APP, m.region, m.frame).unwrap();
        let (elements, _) = privacy::element_table(&tree, APP, m.frame);
        c.tables.push_back(("t1".into(), elements));
        let cmd: WireCommand = serde_json::from_value(json!({"cmd_id":"c1","line":"press #1","frame_seq":1,
            "mode":"drive","element":{"table":"t1","n":1}})).unwrap();
        let result = c.run_element(&cmd, &Line::PressElement { n: 1 });
        assert_eq!(result.is_ok(), !ambiguous && !focus_changed);
        assert_eq!(calls.get(), if ambiguous || focus_changed { 1 } else { 2 });
        assert_eq!(clicks.get(), usize::from(!ambiguous && !focus_changed));
        c.bar = true;
        let previous = (calls.get(), clicks.get());
        let error = c.run_element(&cmd, &Line::PressElement { n: 1 }).unwrap_err();
        assert_eq!(error.contains("action may have occurred"), ambiguous);
        assert_eq!((calls.get(), clicks.get()), (previous.0 + 1, previous.1));
        c.frames.push_back((2, m, Some(123)));
        let mut fresh = cmd;
        fresh.frame_seq = Some(2);
        let retry = c.run_element(&fresh, &Line::PressElement { n: 1 });
        assert_eq!(retry.is_ok(), !ambiguous && !focus_changed);
        assert_eq!(clicks.get(), previous.1 + usize::from(!ambiguous && !focus_changed));
    }
}

#[test]
fn spoken_close_posts_one_chord_only_if_the_foreground_stays_the_same() {
    use crate::backend::Input;
    use std::cell::Cell;
    use std::rc::Rc;

    struct CloseInput {
        reads: Cell<usize>,
        change_focus: bool,
        posts: Rc<Cell<usize>>,
    }

    impl Input for CloseInput {
        fn name(&self) -> &'static str {
            "test"
        }

        fn focused_window(&self) -> Option<usize> {
            let n = self.reads.get();
            self.reads.set(n + 1);
            Some(if self.change_focus && n >= 2 { 2 } else { 1 })
        }

        fn post(&mut self, events: &[plan::PlannedEvent], mode: Mode, _: Option<TargetBinding>) -> Result<&'static str, String> {
            assert_eq!(mode, Mode::Drive);
            assert_eq!(events.len(), 4);
            assert!(events.iter().any(|event| matches!(event, plan::PlannedEvent::KeyDown { key } if key == "f4")));
            self.posts.set(self.posts.get() + 1);
            Ok("fake")
        }
    }

    for change_focus in [false, true] {
        let (transport, _brain) = crate::transport::mem_pair();
        let (mut backends, _) = crate::fakes::backends(None);
        let posts = Rc::new(Cell::new(0));
        backends.input = Box::new(CloseInput { reads: Cell::new(0), change_focus, posts: posts.clone() });
        let mut cfg = ClientConfig::new("freefall-windows/0.3");
        cfg.mode = Mode::Drive;
        cfg.drive_consent = true;
        cfg.owner_token = Some("test".into());
        let mut client = Client::new(cfg, transport, backends);
        assert!(client.close_current_window().is_err());
        client.direct_voice = true;
        assert_eq!(client.close_current_window().is_ok(), !change_focus);
        assert_eq!(posts.get(), usize::from(!change_focus));
    }
}

#[test]
fn refused_and_replayed_approvals_cannot_post() {
    let (transport, _brain) = crate::transport::mem_pair();
    let (backends, _) = crate::fakes::backends(None);
    let mut c = Client::new(ClientConfig::new("test"), transport, backends);
    let request = ConfirmRequest { confirm_id: "unique".into(), cmd_id: Some("c1".into()),
        approval_line: None, summary: "Voice: Close this window".into(), countdown_s: 60.0 };
    assert_eq!(c.approval_target(true).err(), Some("Select a window and retry."));
    c.answer_voice(&request, None, CancelReason::Denied, Instant::now()).unwrap();
    let cmd: WireCommand = serde_json::from_value(json!({"cmd_id":"c1","line":"press alt+f4"})).unwrap();
    for _ in 0..2 {
        assert!(c.run(&cmd).unwrap_err().starts_with("Approval missing"));
    }
    assert!(!c.fresh_voice(0));
    assert!(!c.fresh_voice(u64::MAX));
}

#[test]
fn speech_blocks_late_commands_and_drains_the_queue() {
    use crate::backend::Input;
    use crate::transport::mem_pair;

    struct HeardSpeech;
    impl Input for HeardSpeech {
        fn name(&self) -> &'static str {
            "test"
        }
        fn voice_onset(&self) -> u64 {
            1
        }
        fn post(&mut self, _: &[plan::PlannedEvent], _: Mode, _: Option<TargetBinding>) -> Result<&'static str, String> {
            panic!("input must not run after speech onset");
        }
        fn release_all(&mut self) -> Result<Vec<String>, String> {
            Ok(vec!["left".into()])
        }
    }

    let (transport, mut brain) = mem_pair();
    let (mut backends, _) = crate::fakes::backends(None);
    backends.input = Box::new(HeardSpeech);
    let mut client = Client::new(ClientConfig::new("test"), transport, backends);
    client.cfg.mode = Mode::Drive;
    client.cfg.drive_consent = true;
    client.direct_voice = true;
    client.frames.push_back((
        1,
        Mapping { region: [0.0, 0.0, 100.0, 100.0], frame: [100, 100] },
        Some(42),
    ));
    let stale: WireCommand = serde_json::from_value(
        json!({"cmd_id":"stale","line":"click 50 50","frame_seq":1,"mode":"drive"}),
    ).unwrap();
    assert!(client.run(&stale).unwrap_err().contains("foreground changed"));
    let command: WireCommand = serde_json::from_value(json!({"cmd_id":"old","line":"key Return"})).unwrap();
    client.queue.push_back(command.clone());
    client.run_queue().unwrap();
    assert_eq!(client.queue.len(), 1);
    client.interrupt_voice_task().unwrap();
    let Some(Incoming::Text(nack)) = brain.recv(Duration::ZERO).unwrap() else {
        panic!("missing cancellation");
    };
    assert!(nack.contains("computer.input.nack") && nack.contains("old") && nack.contains("left"));
    client.queue.push_back(command);
    client.run_queue().unwrap();
    assert_eq!(client.queue.len(), 1);
}

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `client` in session.create, e.g. "freefall-windows/0.2".
    pub client_name: String,
    pub mode: Mode,
    pub scope: CaptureScope,
    pub drive_consent: bool,
    pub confirm: ConfirmPolicy,
    /// `platform` in session.create (macos, windows, linux): the brain plans
    /// ctrl shortcuts on Windows and Linux. From the client name by default.
    pub platform: Option<String>,
    /// The token the launcher started the brain with. Set: `start` sends
    /// the owner proof and fails unless the brain proves the same token, so
    /// nothing is captured for a program that only holds the port.
    pub owner_token: Option<String>,
}

impl ClientConfig {
    pub fn new(client_name: &str) -> Self {
        ClientConfig {
            client_name: client_name.to_string(),
            mode: Mode::DryRun,
            scope: CaptureScope::FullScreen { display: 1 },
            drive_consent: false,
            confirm: ConfirmPolicy::Deny,
            platform: platform_of(client_name).map(str::to_string),
            owner_token: None,
        }
    }
}

/// `start` with an owner token, when the brain did not prove it holds it.
pub const NOT_OURS: &str = "brain not verified: the program at the brain's address did not prove it is the brain \
     this launch started, so nothing was sent. Another program may hold the port; close Freefall and start it again";

/// The brain's close reason when it serves only the app that started it
/// (in the brain's server/__init__.py).
const OWNER_ONLY_REASON: &str = "serves only the app that started it";

/// Said instead of a bare close when another Freefall's brain holds the port.
pub const ANOTHER_FREEFALL: &str = "another Freefall is running, and its brain serves only the Freefall that started it, \
     so this run sent nothing. Close that Freefall first (on Windows, the \"Freefall brain\" window on the taskbar), \
     then start Freefall again";

fn closed(reason: Option<String>) -> String {
    match reason {
        Some(r) => format!("brain closed the session: {r}"),
        None => "brain closed the session".into(),
    }
}

/// A session refused because another Freefall started the brain gets the
/// plain words; any other error stays as it is.
fn another_freefall(error: String) -> String {
    if error.contains(OWNER_ONLY_REASON) {
        ANOTHER_FREEFALL.into()
    } else {
        error
    }
}

/// Drains the user's input since the last call (the OS monitor).
pub type UserMonitor = Box<dyn FnMut() -> Vec<UserEvent>>;

const KEEP_FRAMES: usize = 16;

struct Observation {
    seq: u32,
    table: u32,
    focus: Option<(Vec<i32>, String, String)>,
    keyboard: Option<usize>,
    view: Option<crate::backend::DesktopView>,
}

fn protected_at(nodes: &[privacy::AxNode], point: (i64, i64)) -> bool {
    nodes.iter().any(|node| {
        let [x, y, w, h] = node.rect;
        (node.secure && x <= point.0 && point.0 < x + w && y <= point.1 && point.1 < y + h)
            || protected_at(&node.children, point)
    })
}

const KEEP_TABLES: usize = 8;

const POINTER_REFUSAL_HINT: &str =
    "Background pointer input refused. Check that the requested point is inside the target window and unobstructed.";
const KEYBOARD_REFUSAL_HINT: &str = "Background keyboard/text input refused. Check that the target window is still open and the intended field is selected.";

struct InputRefusal {
    cmd_id: String,
    hint: &'static str,
}

/// Only attribute refusals when the plan identifies exactly one input family.
fn refusal_hint(events: &[plan::PlannedEvent]) -> Option<&'static str> {
    let (mut pointer, mut keys) = (false, false);
    for e in events {
        match e {
            plan::PlannedEvent::MouseMove { .. }
            | plan::PlannedEvent::MouseDown { .. }
            | plan::PlannedEvent::MouseUp { .. }
            | plan::PlannedEvent::Scroll { .. } => pointer = true,
            plan::PlannedEvent::KeyDown { .. }
            | plan::PlannedEvent::KeyUp { .. }
            | plan::PlannedEvent::Unicode { .. } => keys = true,
            plan::PlannedEvent::Sleep { .. } => {}
        }
    }
    match (pointer, keys) {
        (true, false) => Some(POINTER_REFUSAL_HINT),
        (false, true) => Some(KEYBOARD_REFUSAL_HINT),
        _ => None,
    }
}

pub struct Client<T: Transport> {
    pub cfg: ClientConfig,
    t: T,
    b: Backends,
    started: Instant,
    ids: u64,
    pub session: Option<String>,
    seq: u32,
    frames: VecDeque<(u32, Mapping, Option<usize>)>,
    guard: FrameGuard,
    tables: VecDeque<(String, Vec<AxElement>)>,
    last_table: Option<(Vec<AxElement>, [u32; 2])>,
    observations: VecDeque<Observation>,
    last_command: Option<String>,
    table_serial: u32,
    request_epoch: u64,
    unavailable_button: Option<(TargetBinding, isize, u64, u32, AxElement)>,
    awaiting_replan: bool,
    active_window: Option<(TargetBinding, isize)>,
    arbiter: InputArbiter,
    /// Commands not finished yet, the running one first.
    queue: VecDeque<WireCommand>,
    /// When the `wait` at the front of the queue is over.
    wake: Option<Instant>,
    /// Results not sent yet.
    finished: Vec<CommandResult>,
    approval: Option<(String, ApprovalTarget, String, Option<String>, Instant)>,
    pub(crate) requested_target: Option<ApprovalTarget>,
    approval_commands: std::collections::HashSet<String>,
    pub(crate) last_confirmation: Option<String>,
    pub(crate) correction: Option<String>,
    pub(crate) learning: bool,
    pub(crate) bar: bool,
    pub(crate) mic_active: bool,
    pub(crate) echo_protected: bool,
    pub(crate) direct_voice: bool,
    pub(crate) resume_voice: bool,
    stopped: bool,
    /// The OS user-input monitor (low-level hooks on Windows), polled between
    /// brain messages and before every command, so takeover and Esc twice
    /// fire while a batch runs.
    monitor: Option<UserMonitor>,
    /// Local-only notes (never sent to the brain or a model).
    pub log: Vec<String>,
    pub said: Vec<String>,
    pub(crate) routine: Option<Value>,
    pub labels: Vec<String>,
    pub results: Vec<CommandResult>,
    /// Local Windows diagnostics, kept separate from the session log and wire results.
    refusals: Vec<InputRefusal>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct ApprovalTarget {
    window: usize,
    pub title: String,
    process: TargetBinding,
    controls: Vec<AxElement>,
    pub selection: Vec<(usize, bool, String)>,
    tabs: Vec<Tab>,
    windows: Vec<Window>,
    file: Option<String>,
}

impl<T: Transport> Client<T> {
    pub(crate) fn approval_target(&mut self, refresh: bool) -> Result<ApprovalTarget, &'static str> {
        if !self.b.input.held().is_empty() { return Err("Release held keys and retry."); }
        let mut front = self.b.input.focused_window();
        if refresh && self.bar && front.is_none() {
            self.trace("notice", "Foreground unavailable during capture. Waiting for focus.");
            for _ in 0..12 {
                std::thread::sleep(Duration::from_millis(10));
                front = self.b.input.focused_window();
                if front.is_some() || self.voice_pending() || self.stopped { break; }
            }
        }
        let window = front.ok_or("Select a window and retry.")?;
        let title = self.b.input.window_title().ok_or("Cannot verify window title. Select the window and retry.")?;
        if self.desktop_drive() {
            let active = self.b.ax.foreground().ok_or("Select an app on the shared display and retry.")?;
            if active.1 as usize != window || self.active_window.is_some_and(|old| old != active) {
                return Err("Foreground app changed. Retry.");
            }
            if refresh
                && (self.active_window.is_none() || self.frames.back().is_some_and(|f| f.2.is_none()))
                && (!self.capture_once().unwrap_or(false) || self.active_window != Some(active))
            {
                return Err("Cannot refresh the same window. Retry.");
            }
        }
        let (_, mapping, focus) = self.frames.back().ok_or("No screen frame. Retry.")?;
        if *focus != Some(window) { return Err("Window changed since capture. Retry."); }
        let target = self.element_target().ok_or("Cannot verify app identity. Retry.")?;
        let nodes = self.b.ax.tree(target, mapping.region, mapping.frame)
            .map_err(|_| "Cannot verify window controls. Retry.")?;
        let (controls, _) = privacy::element_table(&nodes, target, mapping.frame);
        let selection = self.b.ax.approval_selection();
        if self.b.input.focused_window() != Some(window) || self.element_target() != Some(target)
            || self.b.input.window_title().as_ref() != Some(&title) {
            return Err("Target changed. Approval cancelled.");
        }
        Ok(ApprovalTarget {window, title, process: target, controls, selection,
            tabs: self.b.ax.tabs(), windows: Vec::new(), file: None})
    }

    pub(crate) fn restore_review_focus(&self, target: &ApprovalTarget) {
        self.b.input.restore_bar_focus(target.window, target.process, self.request_epoch);
    }

    pub(crate) fn verify_action(&mut self, action: &str) -> Result<ApprovalTarget, &'static str> {
        let mut current = self.approval_target(true)?;
        let requested = self.requested_target.as_ref().ok_or("Select the intended window and retry.")?;
        let (kind, spec) = action_spec(action);
        if !same_request(requested, &current, kind) {
            return Err("Target changed. Select the intended window and retry.");
        }
        match kind {
            "window" if !spec.is_empty() => {
                if !self.desktop_drive() { return Err("Select the app in desktop Drive first."); }
                current.windows = resolve_windows(&requested.windows, spec)?;
                if resolve_windows(&self.b.input.window_set(), spec)? != current.windows { return Err("Windows changed. Retry."); }
            }
            "window" => {}
            "tab" => {
                if !requested.windows.iter().any(|w| w.0 == current.window && matches!(w.3.as_str(),
                    "chrome" | "msedge" | "firefox" | "brave" | "opera" | "vivaldi" | "chromium")) {
                    return Err("Select a supported browser window first.");
                }
                resolve_tabs(&current.tabs, spec)?;
            }
            "recycle" => {
                current.file = Some(self.b.input.explorer_file(current.window, spec, None).map_err(|_| "Check Explorer selection, drive or Recycle Bin settings.")?);
            }
            _ => return Err("Unknown verification request."),
        }
        Ok(current)
    }

    pub(crate) fn answer_voice(&mut self, request: &crate::protocol::ConfirmRequest,
                               target: Option<ApprovalTarget>, reason: CancelReason, deadline: Instant) -> Result<(), String> {
        self.approval = request.cmd_id.clone()
            .filter(|id| !id.is_empty() && self.approval_commands.insert(id.clone()))
            .zip(target).filter(|_| Instant::now() < deadline)
            .map(|(id, target)| (id, target, request.summary.clone(), request.approval_line.clone(), deadline));
        self.send(ev::CONFIRM_REPLY, &ConfirmReply {
            confirm_id: request.confirm_id.clone(), approved: self.approval.is_some(),
            reason: (self.approval.is_none() && request.approval_line.is_some()).then_some(reason),
        })
    }

    pub(crate) fn fresh_voice(&self, generation: u64) -> bool {
        generation != 0 && generation != u64::MAX && self.b.input.voice_onset() == generation
    }

    pub fn new(cfg: ClientConfig, t: T, b: Backends) -> Self {
        let guard = FrameGuard::new(&cfg.scope);
        Client {
            cfg,
            t,
            b,
            started: Instant::now(),
            ids: 0,
            session: None,
            seq: 0,
            frames: VecDeque::new(),
            guard,
            tables: VecDeque::new(),
            last_table: None,
            observations: VecDeque::new(),
            last_command: None,
            table_serial: 0,
            request_epoch: 0,
            unavailable_button: None,
            awaiting_replan: false,
            active_window: None,
            arbiter: InputArbiter::new(),
            queue: VecDeque::new(),
            wake: None,
            finished: Vec::new(),
            approval: None,
            requested_target: None,
            approval_commands: Default::default(),
            last_confirmation: None,
            correction: None,
            mic_active: false,
            echo_protected: false,
            learning: false,
            bar: false,
            direct_voice: false,
            resume_voice: false,
            stopped: false,
            monitor: None,
            log: Vec::new(),
            said: Vec::new(),
            routine: None,
            labels: Vec::new(),
            results: Vec::new(),
            refusals: Vec::new(),
        }
    }

    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    fn send(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.ids += 1;
        let text = encode(kind, self.session.as_deref(), self.now(), self.ids, data);
        self.t.send_text(text)
    }

    fn binding(&self) -> Option<TargetBinding> {
        self.cfg.scope.binding()
    }

    fn desktop_drive(&self) -> bool {
        self.cfg.platform.as_deref() == Some("windows")
            && self.cfg.mode == Mode::Drive
            && self.cfg.drive_consent
            && self.cfg.owner_token.is_some()
            && self.binding().is_none()
    }

    fn element_target(&self) -> Option<TargetBinding> {
        self.binding().or_else(|| {
            let active = self.active_window?;
            (self.desktop_drive() && self.b.ax.foreground() == Some(active)).then_some(active.0)
        })
    }

    /// Send `session.create` and wait for `session.created`.
    pub fn start(&mut self, timeout: Duration) -> Result<SessionCreated, String> {
        let mut modes = vec![Mode::DryRun];
        if self.cfg.mode != Mode::DryRun {
            modes.push(self.cfg.mode);
        }
        let target_app = match &self.cfg.scope {
            CaptureScope::Private { name, .. } => Some(name.clone()),
            CaptureScope::FullScreen { .. } => None,
        };
        let mut capabilities = vec![CAPABILITIES[0].to_string()];
        if target_app.is_some() || self.desktop_drive() {
            capabilities.push(CAPABILITIES[1].to_string()); // element tables need a bound target
        }
        // The brain uses the first display until the frame metadata arrives.
        let mut displays = self.b.capture.displays();
        if self.cfg.platform.as_deref() == Some("windows")
            && let CaptureScope::Private { display, .. } = self.cfg.scope
            && let Some(index) = displays.iter().position(|d| d.id == display)
        {
            displays[..=index].rotate_right(1);
        }
        if self.learning { capabilities.push("memory.proposals".into()); }
        if self.routines_enabled() {
            capabilities.push("routines".into());
        }
        let mut create = SessionCreate {
            client: self.cfg.client_name.clone(),
            displays,
            modes,
            mode: self.cfg.mode,
            input_backend: if self.cfg.mode.posts_nothing() {
                "dry-run".into()
            } else {
                self.b.input.name().into()
            },
            target_app,
            capabilities,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            platform: self.cfg.platform.clone(),
            owner_nonce: None,
            owner_proof: None,
        };
        let mut expected = None;
        if let Some(token) = &self.cfg.owner_token {
            let nonce = owner::random_hex()?;
            create.owner_proof = Some(owner::proof(token, owner::Role::App, &nonce));
            expected = Some(owner::proof(token, owner::Role::Brain, &nonce));
            create.owner_nonce = Some(nonce);
        }
        self.send(ev::SESSION_CREATE, &create)?;
        let deadline = Instant::now() + timeout;
        let Some(expected) = expected else {
            while Instant::now() < deadline {
                let event = self.pump(deadline - Instant::now()).map_err(another_freefall)?;
                if let Some(BrainEvent::SessionCreated(c)) = event {
                    return Ok(c);
                }
            }
            return Err("no session.created from the brain".into());
        };
        // Until the brain proves the token, nothing it sends is acted on:
        // only session.created is read and every other event is dropped (no
        // command runs, no element table or confirmation reply goes out), as
        // in the Mac app. A brain started with a token closes a session that
        // does not prove it; one that does not answer is no more ours.
        while Instant::now() < deadline {
            let text = match self.t.recv(deadline - Instant::now()) {
                Ok(None) | Ok(Some(Incoming::Binary(_))) => continue,
                Ok(Some(Incoming::Text(t))) => t,
                Ok(Some(Incoming::Closed)) => {
                    let why = closed(self.t.close_reason());
                    return Err(another_freefall(format!("{NOT_OURS} ({why})")));
                }
                Err(e) => return Err(format!("{NOT_OURS} ({e})")),
            };
            let Ok(BrainEvent::SessionCreated(c)) = BrainEvent::parse(&text) else {
                continue;
            };
            if !c.owner_proof.as_deref().is_some_and(|p| owner::matches(p, &expected)) {
                return Err(NOT_OURS.into());
            }
            self.handle(&BrainEvent::SessionCreated(c.clone()))?;
            return Ok(c);
        }
        Err(format!("{NOT_OURS} (no session.created from the brain)"))
    }

    pub(crate) fn routines_enabled(&self) -> bool {
        cfg!(windows)
            && self.cfg.owner_token.is_some()
            && self.cfg.mode == Mode::Background
            && self.binding().is_some()
            && std::env::var("FREEFALL_FOLLOW_UP").as_deref() == Ok("1")
    }

    pub(crate) fn set_routines(&mut self, rows: &[Value]) -> Result<(), String> {
        self.send(ev::ROUTINES_SET, &json!({ "routines": rows }))
    }

    pub(crate) fn dictate(&self) -> Result<String, String> {
        self.b.input.dictate()
    }

    pub(crate) fn speak(&self, text: &str) -> Result<(), String> {
        self.b.input.speak(text)
    }

    pub(crate) fn start_voice(&mut self) -> Result<(), String> {
        self.b.input.start_voice()?;
        self.echo_protected = false;
        self.mic_active = true;
        Ok(())
    }

    pub(crate) fn stop_voice(&mut self) {
        self.resume_voice = false;
        self.mic_active = false;
        self.b.input.stop_voice();
    }

    pub(crate) fn voice_pending(&self) -> bool {
        self.b.input.voice_onset() != 0
    }

    pub(crate) fn poll_voice(&mut self) -> Result<Option<crate::backend::VoiceEvent>, String> {
        let event = self.b.input.poll_voice()?;
        if let Some(crate::backend::VoiceEvent::Ready { echo_cancelled }) = &event {
            self.echo_protected = *echo_cancelled;
        }
        Ok(event)
    }

    pub(crate) fn accept_voice(&mut self, generation: u64) {
        self.b.input.accept_voice(generation);
    }

    pub(crate) fn interrupt_voice_task(&mut self) -> Result<(), String> {
        let nack = InputNack {
            scope: NackScope::Voice,
            cmd_ids: self.queue.drain(..).map(|c| c.cmd_id).collect(),
            released: self.release_input(),
        };
        self.wake = None;
        self.send(ev::INPUT_NACK, &nack)
    }

    pub(crate) fn enable_conversation_context(&mut self, notes: &[String]) -> Result<(), String> {
        self.send(ev::MEMORY_SET, &json!({"text": conversation_context(notes)}))
    }

    pub(crate) fn trace(&mut self, event: &str, text: &str) {
        if self.bar {
            let _ = self.send(ev::TERRA_TRACE, &json!({"event":event, "text":text}));
        }
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_request(text, false)
    }

    pub(crate) fn request_snapshot(&mut self, refresh: bool) -> Option<ApprovalTarget> {
        let mut snapshot = self.approval_target(refresh).ok()?;
        snapshot.windows = self.b.input.window_set();
        snapshot.windows.sort_by_key(|w| w.0);
        Some(snapshot)
    }

    pub(crate) fn send_request(&mut self, text: &str, voice: bool) -> Result<(), String> {
        self.approval = None;
        if self.bar {
            self.awaiting_replan = false;
            self.unavailable_button = None;
            self.request_epoch = self.b.input.input_epoch();
            self.requested_target = if self.direct_voice && self.cfg.mode == Mode::Drive {
                self.request_snapshot(true)
            } else { None };
            return self.send(ev::INPUT_TEXT_APPEND, &json!({"text": text, "terra_voice": self.direct_voice,
                "verify_targets": true, "source": if voice { "voice" } else { "typed" }}));
        }
        if self.learning {
            return self.send(ev::INPUT_TEXT_APPEND, &json!({"text":text, "terra_voice":self.direct_voice,
                "source": if voice {"voice"} else {"typed"}}));
        }
        if self.direct_voice {
            return self.send(ev::INPUT_TEXT_APPEND, &json!({"text": text, "terra_voice": true}));
        }
        self.send(ev::INPUT_TEXT_APPEND, &json!({ "text": text }))
    }

    pub(crate) fn close_current_window(&mut self) -> Result<(), String> {
        if !self.direct_voice || !self.desktop_drive() {
            return Err("This shortcut requires Windows desktop Drive /talk.".into());
        }
        let target = self.b.input.focused_window().ok_or("No active window.")?;
        if !self.capture_once()? {
            return Err("The screen could not be verified.".into());
        }
        self.poll_user()?;
        if self.stopped || self.voice_pending() {
            return Err("The request was interrupted.".into());
        }
        if self.b.input.focused_window() != Some(target) || !self.b.input.held().is_empty() {
            return Err("The active window changed or an input is held.".into());
        }
        self.run(&WireCommand {
            cmd_id: String::new(),
            line: "press alt+f4".into(),
            seq: None,
            frame_seq: Some(self.seq),
            mode: Some(Mode::Drive),
            target: None,
            reviewed_table: None,
            element: None,
        })?;
        Ok(())
    }

    /// Capture and send one frame if the scope allows it, then the target's
    /// element table (Private mode). Returns whether a frame was sent.
    pub fn capture_once(&mut self) -> Result<bool, String> {
        if self.stopped || self.guard.tripped().is_some() {
            return Ok(false);
        }
        // Live layout first (#748): bounds, windows and input must agree
        // with the OS right now, not with startup coordinates.
        self.b.capture.refresh();
        let display = self.cfg.scope.display();
        let bounds = self.b.capture.display_bounds(display).ok_or("unknown display")?;
        let windows = self.b.capture.windows();
        let plan = match privacy::plan_capture(&self.cfg.scope, bounds, &windows) {
            Ok(p) => p,
            Err(why) => {
                self.log.push(format!("no frame: {why:?}"));
                return Ok(false);
            }
        };
        // Commands run in this same loop, so every input acknowledged so far
        // was posted before this instant and none during the grab.
        let focus = self.b.input.focused_window();
        let keyboard = (self.bar && self.desktop_drive()).then(|| self.b.input.keyboard_window()).flatten();
        let captured = self.now();
        let frame = self.b.capture.grab(display, &plan)?;
        let focus = focus.filter(|_| focus == self.b.input.focused_window());
        if !self.guard.allow(frame.owner, self.b.probe.as_ref()) {
            self.log
                .push(format!("capture stopped: {}", self.guard.tripped().unwrap_or("guard")));
            return Ok(false);
        }
        self.seq += 1;
        let seq = self.seq;
        let size = [frame.width, frame.height];
        self.t
            .send_binary(media::encode(MediaKind::ScreenFrame, self.now(), seq, &frame.jpeg))?;
        let private = plan.keep.is_some();
        let meta = FrameMeta {
            seq,
            width: frame.width,
            height: frame.height,
            display,
            scale: frame.width as f64 / plan.region[2],
            changed_rect: None,
            region: private.then_some(plan.region),
            windows: plan.windows,
            captured: Some(captured),
        };
        self.send(ev::FRAME_META, &meta)?;
        self.frames.push_back((
            seq,
            Mapping {
                region: plan.region,
                frame: size,
            },
            focus,
        ));
        while self.frames.len() > KEEP_FRAMES {
            self.frames.pop_front();
        }
        if let Some(target) = self.binding() {
            self.send_table(target, seq, plan.region, size)?;
        } else if self.cfg.mode == Mode::Drive
            && self.cfg.drive_consent
            && self.cfg.owner_token.is_some()
            && let Some((pointer, frontmost_app)) = self.b.input.drive_state()
        {
            let mut state = serde_json::to_value(ClientState {
                held: self.b.input.held(),
                frontmost_app,
                pointer,
                drive_consent: Some(true),
            }).map_err(|e| e.to_string())?;
            if self.desktop_drive() {
                let active = self.b.ax.foreground();
                if self.active_window != active {
                    self.tables.clear();
                    self.last_table = None;
                    self.active_window = active;
                }
                let mut focus = None;
                if let Some((target, _)) = active {
                    self.send_table(target, seq, plan.region, size)?;
                    if self.bar {
                        focus = self.b.ax.keyboard_focus();
                        if let Some((_, role, title)) = &focus {
                            let context = self.last_table.as_ref().and_then(|(els, _)| els.iter()
                                .find(|el| el.role == *role && el.title.as_ref() == Some(title)))
                                .and_then(|el| el.dialog.clone());
                            state["ax_focus"] = serde_json::to_value(crate::protocol::brain::AxFocus {
                                role: role.clone(), title: title.chars().take(200).collect(), context,
                                after_cmd: self.last_command.clone(),
                            }).map_err(|e| e.to_string())?;
                        }
                    }
                } else {
                    self.publish_table(seq, size, Vec::new(), false)?;
                }
                if self.bar {
                    self.observations.push_back(Observation {
                        seq, table: self.table_serial, keyboard,
                        focus,
                        view: self.b.capture.desktop_view(display, false),
                    });
                    while self.observations.len() > KEEP_FRAMES { self.observations.pop_front(); }
                }
            }
            self.send(ev::CLIENT_STATE, &state)?;
        }
        Ok(true)
    }

    fn send_table(&mut self, target: TargetBinding, seq: u32, region: [f64; 4], size: [u32; 2]) -> Result<(), String> {
        let tree = self.b.ax.tree(target, region, size);
        if self.desktop_drive() && (tree.is_err() || self.element_target() != Some(target)) {
            self.tables.clear();
            self.last_table = None;
            return self.publish_table(seq, size, Vec::new(), false);
        }
        let (elements, truncated) = privacy::element_table(&tree?, target, size);
        self.publish_table(seq, size, elements, truncated)
    }

    fn publish_table(
        &mut self,
        seq: u32,
        size: [u32; 2],
        elements: Vec<AxElement>,
        truncated: bool,
    ) -> Result<(), String> {
        if self.last_table.as_ref() == Some(&(elements.clone(), size))
            && let Some((table, _)) = self.tables.back()
        {
            let table = table.clone();
            return self.send(
                ev::AX_ELEMENTS,
                &AxElements {
                    table,
                    frame_seq: seq,
                    frame: size,
                    elements: None,
                    truncated: None,
                    unchanged: Some(true),
                },
            );
        }
        self.table_serial += 1;
        let table = format!("t{}", self.table_serial);
        self.tables.push_back((table.clone(), elements.clone()));
        while self.tables.len() > KEEP_TABLES {
            self.tables.pop_front();
        }
        self.last_table = Some((elements.clone(), size));
        self.send(
            ev::AX_ELEMENTS,
            &AxElements {
                table,
                frame_seq: seq,
                frame: size,
                elements: Some(elements),
                truncated: truncated.then_some(true),
                unchanged: None,
            },
        )
    }

    /// Receive and handle at most one message, and carry on after a `wait`
    /// that is over. Returns early when a `wait` ends before `timeout`.
    pub fn pump(&mut self, timeout: Duration) -> Result<Option<BrainEvent>, String> {
        let left = |t: Instant| t.saturating_duration_since(Instant::now());
        let timeout = self.wake.map_or(timeout, |t| timeout.min(left(t)));
        let text = match self.t.recv(timeout)? {
            // Only when nothing has arrived: a stop already sent comes first.
            None => return self.run_queue().map(|_| None),
            Some(Incoming::Binary(_)) => return Ok(None), // agent voice: not in this skeleton
            Some(Incoming::Closed) => return Err(closed(self.t.close_reason())),
            Some(Incoming::Text(t)) => t,
        };
        let event = BrainEvent::parse(&text)?;
        self.handle(&event)?;
        Ok(Some(event))
    }

    fn handle(&mut self, event: &BrainEvent) -> Result<(), String> {
        match event {
            BrainEvent::SessionCreated(c) => self.session = Some(c.session.clone()),
            BrainEvent::Label(l) => {
                if matches!(l.label.as_str(), "Paused" | "Voice paused" | "Listening") {
                    // The task ended. As on macOS, what is left never runs and
                    // nothing stays held; the brain forgets its holds here too.
                    self.queue.clear();
                    self.approval = None;
                    self.wake = None;
                    self.release_input();
                }
                self.labels.push(l.label.clone());
            }
            BrainEvent::Say(s) => self.said.push(s.text.clone()),
            BrainEvent::Error(e) => self.log.push(format!("brain error {}: {}", e.code, e.message)),
            BrainEvent::Commands(c) => {
                self.queue.extend(c.cmds.iter().cloned());
                self.run_queue()?;
            }
            BrainEvent::ConfirmRequest(r) => {
                if self.bar && self.direct_voice && !self.stopped && self.cfg.mode == Mode::Drive
                    && self.cfg.owner_token.is_some() && (r.summary.starts_with("Voice: ") || r.summary.starts_with("Verify: ")) {
                    // The runner owns playback and the mic. Never pump recursively here.
                    return Ok(());
                }
                let approved = if self.stopped || self.direct_voice {
                    false
                } else if self.cfg.owner_token.is_some()
                    && self.cfg.platform.as_deref() == Some("windows")
                    && ((self.cfg.drive_consent && self.cfg.mode == Mode::Drive)
                        || (self.cfg.mode == Mode::Background && self.binding().is_some()))
                {
                    self.release_input();
                    let target = match &self.cfg.scope {
                        CaptureScope::Private { name, .. } => name.as_str(),
                        CaptureScope::FullScreen { .. } => "desktop",
                    };
                    let yes = self.b.input.confirm(&format!("{target}: {}", r.summary));
                    self.finish_prompt()?;
                    yes && !self.stopped
                } else {
                    self.cfg.confirm == ConfirmPolicy::Approve
                };
                self.log.push(format!("confirm {:?}: {}", approved, r.summary));
                self.send(
                    ev::CONFIRM_REPLY,
                    &ConfirmReply {
                        confirm_id: r.confirm_id.clone(), reason: None,
                        approved,
                    },
                )?;
            }
            BrainEvent::AxQuery(q) => {
                // Only the bound target's elements; without one, nothing (no other app is read).
                let (elements, frame) = match (self.binding(), self.frames.back().map(|(_, m, _)| *m)) {
                    (Some(target), Some(m)) => {
                        let tree = self.b.ax.tree(target, m.region, m.frame)?;
                        (privacy::element_table(&tree, target, m.frame).0, Some(m.frame))
                    }
                    _ => (Vec::new(), None),
                };
                let app = match &self.cfg.scope {
                    CaptureScope::Private { name, .. } => Some(name.clone()),
                    CaptureScope::FullScreen { .. } => None,
                };
                self.send(
                    ev::AX_RESULT,
                    &AxResult {
                        query_id: q.query_id.clone(),
                        app,
                        elements,
                        frame,
                    },
                )?;
            }
            BrainEvent::TaskUpdated(task) if task.state == "done" && self.routines_enabled() => {
                self.routine.clone_from(&task.routine);
            }
            BrainEvent::MemoryProposed(_) | BrainEvent::TaskUpdated(_) | BrainEvent::Other(_) => {}
        }
        Ok(())
    }

    /// Run queued commands up to a `wait` that is not over, and send their
    /// results. It never sleeps: frames, queries and stop go on meanwhile.
    fn run_queue(&mut self) -> Result<(), String> {
        let mut refresh = false;
        while let Some(c) = self.queue.front().cloned() {
            // The user moves first: a takeover or Esc twice since the last
            // command NACKs the rest, which then never run.
            if self.poll_user()? != Decision::Ignore || self.voice_pending() {
                break;
            }
            if let Ok(Line::Wait { ms }) = lines::parse(&c.line)
                && !self.stopped
            {
                let now = Instant::now();
                if now < *self.wake.get_or_insert(now + Duration::from_millis(ms)) {
                    break;
                }
                self.wake = None;
            }
            let mut result = self.execute(&c);
            let replan = self.bar && self.direct_voice && self.desktop_drive() && replan_error(result.error.as_deref());
            if replan {
                if self.approval_commands.contains(&c.cmd_id) {
                    result.error = Some("Approval expired: target changed".into());
                } else if self.settle_for_replan(&c) {
                    self.awaiting_replan = true;
                    self.tables.clear();
                    self.last_table = None;
                    refresh = true;
                } else {
                    result.error = Some(format!("Replan interrupted: {}", result.error.as_deref().unwrap_or_default()));
                }
            }
            refresh |= result.ok && lines::parse(&c.line).is_ok_and(|line| line.posts_input());
            self.finished.push(result);
            self.queue.pop_front();
            if replan {
                // A queued continuation was planned against the same invalid observation.
                let at = self.now();
                self.finished.extend(self.queue.drain(..).map(|next| CommandResult {
                    cmd_id: next.cmd_id, at, ok: false, observed: None,
                    error: Some("Skipped after target changed".into()),
                }));
            }
        }
        self.send_results()?;
        if self.direct_voice && self.cfg.mode == Mode::Drive && refresh && !self.voice_pending()
            && !self.capture_once()?
        {
            return Err("Drive stopped because capture failed".into());
        }
        Ok(())
    }

    fn settle_for_replan(&mut self, c: &WireCommand) -> bool {
        let mut previous = None;
        for attempt in 0..10 {
            if self.stopped || self.voice_pending() || self.request_epoch == u64::MAX
                || self.b.input.input_epoch() != self.request_epoch || !self.b.input.held().is_empty() {
                return false;
            }
            if attempt == 0 && let Some(hwnd) = self.frames.iter()
                .find(|f| Some(f.0) == c.frame_seq.or(c.seq)).and_then(|f| f.2) {
                // Capturing Terra itself can clear active_window. Only use a saved identity for this exact frame.
                let owner = self.active_window.filter(|w| w.1 as usize == hwnd).map(|w| w.0)
                    .or_else(|| self.requested_target.as_ref().filter(|t| t.window == hwnd).map(|t| t.process));
                if let Some(owner) = owner {
                    self.b.input.restore_bar_focus(hwnd, owner, self.request_epoch);
                }
            }
            let front = self.b.ax.foreground();
            if front.is_some() && front == previous && front.map(|f| f.1 as usize) == self.b.input.focused_window() {
                return true;
            }
            previous = front;
            std::thread::sleep(Duration::from_millis(30));
        }
        false
    }

    fn send_results(&mut self) -> Result<(), String> {
        if self.finished.is_empty() {
            return Ok(());
        }
        let results = std::mem::take(&mut self.finished);
        self.last_command = results.last().map(|r| r.cmd_id.clone());
        self.results.extend(results.iter().cloned());
        self.send(ev::COMMAND_RESULTS, &CommandResults { results })
    }

    fn execute(&mut self, c: &WireCommand) -> CommandResult {
        let outcome = self.run(c);
        let at = self.now();
        match outcome {
            Ok(observed) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: true,
                at,
                error: None,
                observed: Some(observed),
            },
            Err(error) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: false,
                at,
                error: Some(error),
                observed: None,
            },
        }
    }

    fn run(&mut self, c: &WireCommand) -> Result<Value, String> {
        let mut closing = None;
        let mut tabs = None;
        let mut windows = None;
        let mut recycle = None;
        let mut verified = None;
        if self.approval_commands.contains(&c.cmd_id) {
            let Some((id, mut target, summary, line, deadline)) = self.approval.take() else {
                return Err("Approval missing or already consumed".into());
            };
            if line.is_some_and(|line| line != c.line) || Instant::now() >= deadline {
                return Err("Approval expired: target changed".into());
            }
            let file = target.file.take();
            let (kind, spec) = action_spec(&summary);
            let live = self.approval_target(false).map_err(|_| "Approval expired: target changed")?;
            if id != c.cmd_id || !same_request(&target, &live, kind)
                || self.approval_interrupted()? || self.voice_pending() {
                return Err("Approval expired: target changed".into());
            }
            verified = Some((target.window, target.process));
            if summary.starts_with("Verify: ") {
                match (kind, c.line.as_str()) {
                    ("window", "press alt+f4") if !spec.is_empty() => windows = Some((target.windows, spec.to_owned())),
                    ("window", "press alt+f4") => {}
                    ("tab", "press ctrl+w") => tabs = Some((target.window, target.tabs, spec.to_owned())),
                    ("recycle", "press del") => recycle = Some((target.window, file.ok_or("No file identity")?, spec.to_owned())),
                    _ => return Err("Command differs from the verified action".into()),
                }
            }
            if c.line.trim().eq_ignore_ascii_case("press alt+f4") {
                closing = Some(target.window);
            }
        } else if self.approval.take().is_some() {
            return Err("Command differs from the verified action".into());
        }
        if self.stopped {
            return Err("bad_command: stopped by the user".into());
        }
        if self.cfg.mode == Mode::Guide
            && self.cfg.platform.as_deref() == Some("windows")
            && self.cfg.owner_token.is_some()
            && self.binding().is_some()
            && matches!(
                c.line.split_whitespace().next(),
                Some("point" | "circle" | "arrow" | "highlight" | "clear" | "ink")
            )
        {
            let target = self.binding().ok_or("no_target_app")?;
            let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
            let mapping = self
                .frames
                .iter()
                .find(|(n, _, _)| *n == seq)
                .map(|(_, m, _)| *m)
                .ok_or("no_frame_mapping")?;
            self.b.ax.tree(target, mapping.region, mapping.frame)?;
            // The brain resolves "point #N" against its element table and supplies the frame point.
            let resolved;
            let line = if c.line.starts_with("point #")
                && let Some(p) = &c.target
            {
                let label = c
                    .line
                    .split_once('#')
                    .and_then(|(_, rest)| rest.split_once(' '))
                    .map_or("", |(_, text)| text);
                resolved = format!("point {} {} {}", p.x, p.y, label);
                &resolved
            } else {
                &c.line
            };
            if let Some(label) = self.b.ax.guide(line, &mapping, target)?
                && !self
                    .said
                    .iter()
                    .any(|s| s.to_lowercase().contains(&label.to_lowercase()))
            {
                self.said.push(label);
            }
            return Ok(json!({"via": "guide"}));
        }
        let line = lines::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        if !line.posts_input() {
            return Ok(json!({ "via": "noop" }));
        }
        let target = self.binding();
        safety::check_mode(self.cfg.mode, c.mode, self.cfg.drive_consent, target.is_some())?;
        if self.awaiting_replan && !matches!(&line, Line::Release { .. }) {
            if self.b.input.input_epoch() != self.request_epoch {
                return Err("User input during recovery. Select the intended window and retry.".into());
            }
            self.awaiting_replan = false;
        }
        if !line.is_element() { self.unavailable_button = None; }
        if line.is_element() {
            if self.bar && self.direct_voice && self.desktop_drive() && self.element_target().is_none() {
                return Err(FOCUS_CHANGED.into());
            }
            return self.run_element(c, &line);
        }
        if matches!(&line, Line::Release { key } if key == "all") {
            if self.cfg.mode == Mode::DryRun {
                return Ok(json!({ "via": "dry-run", "planned": ["release all"] }));
            }
            // The brain's own `release all` ends a drag where the pointer is.
            let released = self.release(false);
            return Ok(json!({ "via": "hid-events", "released": released }));
        }
        if let Line::Open { target } = &line {
            return self.open(target);
        }
        let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
        let (_, mapping, focus) = self.frames.iter().find(|(s, _, _)| *s == seq)
            .ok_or("no_frame_mapping")?;
        if self.direct_voice && self.cfg.mode == Mode::Drive
            && (focus.is_none() || *focus != self.b.input.focused_window())
        {
            return Err(FOCUS_CHANGED.into());
        }
        if self.bar && self.direct_voice && self.desktop_drive()
            && (line.point().is_some() || matches!(line, Line::Type { .. } | Line::Press { .. } | Line::Hold { .. }))
        {
            let observed = self.observations.iter().find(|o| o.seq == seq).ok_or("stale_target")?;
            let epoch = self.b.input.input_epoch();
            let motion = self.b.input.motion_epoch();
            let display = self.cfg.scope.display();
            let app = self.element_target();
            let nodes = app.and_then(|a| self.b.ax.tree(a, mapping.region, mapping.frame).ok());
            if let Some(start) = line.point() {
                let table = format!("t{}", observed.table);
                let old = self.tables.iter().find(|t| t.0 == table).map(|t| t.1.as_slice()).unwrap_or_default();
                let live = nodes.as_ref().zip(app).map(|(tree, a)| privacy::element_table(tree, a, mapping.frame).0);
                let view = observed.view.as_ref().ok_or("stale_target")?;
                let current = self.b.capture.desktop_view(display, true).ok_or("stale_target")?;
                let check = |point: (i64, i64)| {
                    if !view.matches(&current, point, mapping) { return Err("stale_target"); }
                    if matches!(line, Line::Move { .. } | Line::Scroll { .. }) { return Ok(()); }
                    if nodes.as_ref().is_some_and(|tree| protected_at(tree, point)) {
                        return Err("bad_command: password");
                    }
                    let (x, y) = point;
                    let hit = |els: &[AxElement]| els.iter().filter(|e| e.x <= x && e.y <= y
                        && x < e.x + e.w && y < e.y + e.h).min_by_key(|e| e.w * e.h).cloned();
                    let before = hit(old);
                    let now = live.as_deref().and_then(hit);
                    if before.as_ref().is_some_and(|el| el.enabled == Some(false))
                        || now.as_ref().is_some_and(|el| el.enabled == Some(false))
                        || (now.is_some() && (before != now || c.reviewed_table.as_ref() != Some(&table)))
                        || (verified.is_some() && (before.is_none() || before != now)) {
                        return Err("stale_target");
                    }
                    Ok(())
                };
                check(start)?;
                if let Line::Drag { x2, y2, .. } = line { check((x2, y2))?; }
            } else {
                let now = nodes.as_ref().and_then(|_| self.b.ax.keyboard_focus());
                if [now.as_ref(), observed.focus.as_ref()].into_iter().flatten().any(|f| f.1 == "password") {
                    return Err("bad_command: password".into());
                }
                if app.is_none() || observed.keyboard.is_none() || observed.keyboard != self.b.input.keyboard_window()
                    || now != observed.focus {
                    return Err("stale_target".into());
                }
                self.b.capture.refresh();
            }
            if self.b.capture.display_bounds(display) != Some(mapping.region)
                || self.b.input.focused_window() != *focus || self.element_target() != app {
                return Err(FOCUS_CHANGED.into());
            }
            if epoch == u64::MAX { return Err("interrupted: the input hooks are lost".into()); }
            if self.b.input.input_epoch() != epoch { return Err("interrupted: user takeover".into()); }
            if self.b.input.motion_epoch() != motion { return Err("interrupted: pointer moved during review".into()); }
            if self.voice_pending() { return Err("interrupted: speech detected".into()); }
        }
        let events = plan::plan(&line, mapping)?;
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned }));
        }
        if let Some((window, process)) = verified {
            if *focus != Some(window) || self.b.input.focused_window() != Some(window)
                || self.element_target() != Some(process) || self.voice_pending() || self.stopped {
                return Err("Verified window lost focus".into());
            }
        }
        if let Some((window, token, spec)) = recycle {
            self.b.input.explorer_file(window, &spec, Some(&token))?;
            return Ok(json!({"via":"recycle-bin","verified":true}));
        }
        if let Some((list, spec)) = windows {
            let mut front = verified.map(|t| t.0);
            if resolve_windows(&self.b.input.window_set(), &spec)? != list { return Err("Windows changed.".into()); }
            for (done, w) in list.iter().enumerate() {
                if front.is_none() || self.b.input.focused_window() != front || !self.b.input.window_set().contains(w)
                    || self.approval_interrupted()? || self.voice_pending() {
                    return Err(format!("{done} closed. Focus or target changed."));
                }
                self.b.input.close_window(w.0, w.1).map_err(|e| format!("{done} closed. {e}"))?;
                for _ in 0..24 {
                    std::thread::sleep(Duration::from_millis(50));
                    if self.b.input.window_closed(w.0) { break; }
                }
                if !self.b.input.window_closed(w.0) { return Err(format!("{done} closed. Check for a save prompt.")); }
                if front == Some(w.0) {
                    front = self.b.input.focused_window();
                    if done+1 < list.len() && !list[done+1..].iter().any(|next| Some(next.0)==front) {
                        return Err(format!("{} closed. Focus changed.",done+1));
                    }
                }
            }
            return Ok(json!({"via":"window-close","verified":true}));
        }
        if let Some((window, mut before, spec)) = tabs {
            let ids = resolve_tabs(&before, &spec)?;
            for (done, id) in ids.iter().enumerate() {
                let changed = format!("{done} closed. Tab or focus changed. Check before retrying.");
                let mut live = self.approval_target(false).map_err(|_| changed.clone())?;
                if live.window != window || live.tabs != before || self.voice_pending() || self.approval_interrupted()? {
                    return Err(changed);
                }
                if !before.iter().any(|t| t.1 && t.2 == *id) {
                    self.b.ax.select_tab(id)?;
                    std::thread::sleep(Duration::from_millis(120));
                    live = self.approval_target(false).map_err(|_| changed.clone())?;
                }
                if live.window != window || !same_strip(&before, &live.tabs)
                    || resolve_tabs(&live.tabs, "")? != [id.clone()] || self.approval_interrupted()?
                    || self.voice_pending() || self.b.input.focused_window() != Some(window) { return Err(changed); }
                self.b.input.post(&events, self.cfg.mode, Some(live.process))?;
                before.retain(|t| t.2 != *id);
                let mut confirmed = false;
                for _ in 0..15 {
                    std::thread::sleep(Duration::from_millis(80));
                    if before.is_empty() && self.b.input.window_closed(window) { confirmed = true; break; }
                    if self.b.input.focused_window() != Some(window) { break; }
                    if let Ok(after) = self.approval_target(false) {
                        if !before.is_empty() && same_strip(&before, &after.tabs) {
                            before = after.tabs;
                            confirmed = true;
                            break;
                        }
                        if after.tabs.iter().any(|t| t.2 == *id && t.1) { continue; }
                        if !after.tabs.is_empty() { break; }
                    }
                }
                if !confirmed { return Err(format!("{done} verified. Check for a save prompt. No retry.")); }
            }
            return Ok(json!({"via":"tab-close","verified":true}));
        }
        match self.b.input.post(&events, self.cfg.mode, target.or(verified.map(|v| v.1))) {
            Ok(via) => {
                if let Some(hwnd) = closing {
                    for _ in 0..20 {
                        if self.b.input.window_closed(hwnd) { return Ok(json!({ "via": via, "verified": true })); }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    return Err("Close unverified. Check for a save dialog. No retry.".into());
                }
                Ok(json!({ "via": via }))
            },
            Err(e) => {
                // Part of the events may have gone out: let go of anything
                // the agent still holds before reporting the failure.
                let released = self.release_input();
                if !released.is_empty() {
                    self.log.push(format!("released after a failed post: {released:?}"));
                }
                if self.cfg.platform.as_deref() == Some("windows")
                    && self.cfg.mode == Mode::Background
                    && e == "off_target_window"
                    && let Some(hint) = refusal_hint(&events)
                {
                    self.refusals.push(InputRefusal {
                        cmd_id: c.cmd_id.clone(),
                        hint,
                    });
                }
                Err(e)
            }
        }
    }

    /// Let go of every key and button the agent holds (drive mode), as a stop
    /// does: a held mouse button goes back to where it went down first.
    /// Returns the names released; a failure is logged, never fatal.
    pub fn release_input(&mut self) -> Vec<String> {
        self.release(true)
    }

    fn release(&mut self, back: bool) -> Vec<String> {
        if self.cfg.mode.posts_nothing() {
            return Vec::new();
        }
        let res = if back {
            self.b.input.let_go()
        } else {
            self.b.input.release_all()
        };
        match res {
            Ok(names) => names,
            Err(e) => {
                self.log.push(format!("release failed: {e}"));
                Vec::new()
            }
        }
    }

    /// The OS user-input monitor, polled between brain messages and before
    /// every command.
    pub fn set_user_monitor(&mut self, monitor: UserMonitor) {
        self.monitor = Some(monitor);
    }

    // Prompt input belongs to the UI. Preserve Esc twice and hook failure.
    pub(crate) fn approval_interrupted(&mut self) -> Result<bool, String> {
        use safety::UserEventKind::*;
        if let Some(monitor) = &mut self.monitor {
            for e in monitor() {
                if matches!(e.kind, Stop) || (e.tag != safety::EVENT_TAG && matches!(e.kind, KeyDown { .. } | MouseDown | Scroll)) {
                    self.on_user_event(e)?;
                    return Ok(true);
                }
            }
        }
        Ok(self.stopped)
    }

    pub fn finish_prompt(&mut self) -> Result<(), String> {
        if let Some(monitor) = &mut self.monitor {
            for e in monitor() {
                if matches!(e.kind, safety::UserEventKind::KeyDown { escape: true } | safety::UserEventKind::Stop)
                    && self.on_user_event(e)? == Decision::KillAll
                {
                    return Err(STOPPED_DURING_PROMPT.into());
                }
            }
        }
        Ok(())
    }

    /// Feed everything the user did since the last poll to the session.
    /// Returns the strongest decision (KillAll over Interrupt over Ignore).
    pub fn poll_user(&mut self) -> Result<Decision, String> {
        let events = match self.monitor.as_mut() {
            Some(m) => m(),
            None => return Ok(Decision::Ignore),
        };
        let mut strongest = Decision::Ignore;
        for e in events {
            match self.on_user_event(e)? {
                Decision::KillAll => strongest = Decision::KillAll,
                Decision::Interrupt if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                _ => {}
            }
        }
        Ok(strongest)
    }

    /// `open "name"`: no input events. A session with a target app opens only
    /// that app. Only across-app Drive can launch through the OS.
    fn open(&self, name: &str) -> Result<Value, String> {
        let app = |s: &str| s.trim().to_lowercase().trim_end_matches(".exe").to_string();
        if let CaptureScope::Private { name: target, .. } = &self.cfg.scope
            && app(name) != app(target)
        {
            if self.b.input.preview_link(name)? {
                if self.cfg.mode == Mode::DryRun {
                    return Ok(json!({ "via": "dry-run", "planned": ["open"], "open": "url" }));
                }
                return Err("off_target_app: Windows cannot guarantee opening this link in the bound window without switching focus. Use desktop Drive.".into());
            }
            return Err("off_target_app".into());
        }
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
        }
        if self.cfg.mode == Mode::Drive && self.cfg.drive_consent && self.binding().is_none() {
            let kind = self.b.input.open(name)?;
            let mut result = json!({"via": "system", "open": kind});
            if kind == "app" {
                result["opened_app"] = json!(name);
            }
            return Ok(result);
        }
        Err("bad_command: this client cannot open apps or folders yet".into())
    }

    fn run_element(&mut self, c: &WireCommand, line: &Line) -> Result<Value, String> {
        let target = self.element_target().ok_or("no_target_app")?;
        let r = c.element.as_ref().ok_or("bad_command: element line without a table")?;
        let n = match line {
            Line::PressElement { n } | Line::TypeElement { n, .. } | Line::FocusElement { n } => *n,
            _ => unreachable!(),
        };
        if n != r.n {
            return Err("bad_command: element id differs from the table reference".into());
        }
        let (_, table) = self.tables.iter().find(|(t, _)| *t == r.table).ok_or("stale_target")?;
        let el = table.iter().find(|e| e.n == Some(n)).cloned().ok_or("stale_target")?;
        // Re-read: the element must still be there with the same role, name and frame.
        let m = self.frames.back().map(|(_, m, _)| *m).ok_or("no_frame_mapping")?;
        let tree = self.b.ax.tree(target, m.region, m.frame)?;
        let (now, _) = privacy::element_table(&tree, target, m.frame);
        let same = |e: &AxElement| {
            e.role == el.role
                && (
                    e.title.as_ref(),
                    e.label.as_ref(),
                    e.placeholder.as_ref(),
                    e.id.as_ref(),
                ) == (
                    el.title.as_ref(),
                    el.label.as_ref(),
                    el.placeholder.as_ref(),
                    el.id.as_ref(),
                )
                && (e.x - el.x).abs() <= 1
                && (e.y - el.y).abs() <= 1
                && (e.w - el.w).abs() <= 1
                && (e.h - el.h).abs() <= 1
                && e.dialog == el.dialog
        };
        let mut matches = now.into_iter().filter(same);
        let current = matches.next().ok_or("stale_target")?;
        if self.bar && self.direct_voice && self.desktop_drive() && matches.next().is_some() {
            return Err("stale_target".into());
        }
        let action = match line {
            Line::PressElement { .. } => AxAction::Press,
            Line::FocusElement { .. } => AxAction::Focus,
            Line::TypeElement { text, .. } => AxAction::Insert(text.clone()),
            _ => unreachable!(),
        };
        if current.enabled == Some(false) && action != AxAction::Focus {
            return Err("element_disabled".into());
        }
        // Background mode must not steal foreground focus (#747): a Focus
        // action (or Press on a text field, which focuses) is refused
        // recoverably so the planner can use coordinates or ask for Drive.
        // Dry-run above already planned it without posting anything.
        if self.cfg.mode == Mode::Background
            && (matches!(action, AxAction::Focus)
                || (matches!(action, AxAction::Press)
                    && matches!(current.role.as_str(), "field" | "combobox" | "document")))
        {
            return Err(
                "background_focus: focusing would steal the foreground in Background mode; use coordinates or Drive mode"
                    .into(),
            );
        }
        let read_back = json!({ "role": current.role, "title": current.title, "label": current.label });
        if self.cfg.mode == Mode::DryRun {
            let verb = match action {
                AxAction::Press => "press",
                AxAction::Focus => "focus",
                AxAction::Insert(_) => "insert",
            };
            return Ok(json!({ "via": "dry-run", "planned": [format!("ax {verb} #{n}")], "element": read_back }));
        }
        if self.element_target() != Some(target) {
            return Err("stale_target".into());
        }
        let epoch = self.b.input.input_epoch();
        let foreground = self.b.ax.foreground();
        let seq = c.frame_seq.or(c.seq);
        let button = matches!(action, AxAction::Press) && current.role == "button" && self.cfg.mode == Mode::Drive;
        let fallback = self.unavailable_button.take().is_some_and(|(app, window, input, old, el)| {
            button && app == target && same(&el) && foreground == Some((app, window))
                && input == epoch && seq.is_some_and(|new| new > old)
        });
        let mut via = if fallback {
            Err("uia: unavailable: ax-press".to_owned())
        } else {
            self.b.ax.act(target, &current, &action)
        };
        let unavailable = |e: &String| e.starts_with("uia: unavailable:") || e.starts_with("bad_command: element has no press action");
        // A companion fallback needs a new, separately gated press on the same button.
        if self.bar && !fallback {
            if button && via.as_ref().is_err_and(unavailable)
                && let (Some((app, window)), Some(seq)) = (foreground, seq)
                && app == target && self.frames.iter().any(|f| f.0 == seq && f.2 == Some(window as usize))
                && self.b.input.focused_window() == Some(window as usize)
            {
                self.unavailable_button = Some((app, window, epoch, seq, current));
            }
            return via.map(|v| json!({ "via": v, "element": read_back }));
        }
        if button && via.as_ref().is_err_and(unavailable) {
            let frame_window = self.frames.iter().find(|f| Some(f.0) == c.frame_seq.or(c.seq)).and_then(|f| f.2);
            let unchanged = |this: &Self| {
                foreground.is_some_and(|(owner, hwnd)| owner == target
                    && frame_window == Some(hwnd as usize)
                    && this.b.ax.foreground() == foreground
                    && this.b.input.focused_window() == Some(hwnd as usize))
                    && this.b.input.input_epoch() == epoch
                    && epoch != u64::MAX && !this.voice_pending() && !this.stopped
            };
            if !unchanged(self) { return Err("Focus or input changed; check before retrying.".into()); }
            let tree = self.b.ax.tree(target, m.region, m.frame)?;
            let (fresh, _) = privacy::element_table(&tree, target, m.frame);
            let mut matches = fresh.into_iter().filter(same);
            let refreshed = matches.next().ok_or("stale_target")?;
            if matches.next().is_some() { return Err("Ambiguous target; check before retrying.".into()); }
            if refreshed.enabled == Some(false) || !unchanged(self) { return Err("Target changed; check before retrying.".into()); }
            if !fallback { via = self.b.ax.act(target, &refreshed, &action); }
            if via.as_ref().is_err_and(|e| e.starts_with("uia: unavailable:")) {
                let tree = self.b.ax.tree(target, m.region, m.frame)?;
                let (fresh, _) = privacy::element_table(&tree, target, m.frame);
                let mut matches = fresh.into_iter().filter(same);
                let button = matches.next().ok_or("stale_target")?;
                if matches.next().is_some() { return Err("Ambiguous target; check before retrying.".into()); }
                let inside = button.x >= 0 && button.y >= 0 && button.w > 0 && button.h > 0
                    && button.x.checked_add(button.w).is_some_and(|x| x <= i64::from(m.frame[0]))
                    && button.y.checked_add(button.h).is_some_and(|y| y <= i64::from(m.frame[1]));
                if button.enabled == Some(false) || !inside || !unchanged(self) {
                    return Err("Target changed; check before retrying.".into());
                }
                let line = Line::Click { x: button.x + button.w / 2, y: button.y + button.h / 2,
                    button: lines::Button::Left, count: 1 };
                let events = plan::plan(&line, &m)?;
                return self.b.input.post(&events, Mode::Drive, Some(target))
                    .map(|v| json!({ "via": v, "element": read_back, "recovered_from": "uia unavailable" }));
            }
        }
        let via = via.map_err(|e| format!("{e}; element {} {:?}", current.role, current.label.as_ref().or(current.title.as_ref())))?;
        Ok(json!({ "via": via, "element": read_back }))
    }

    /// Feed one user input event from the OS monitor. Esc twice stops the
    /// session for good; other user input NACKs what is in flight.
    ///
    /// Takeover follows the macOS client: it applies while commands are in
    /// flight or the agent holds a key or button, and not in background or
    /// guide mode (the user keeps working elsewhere there). Esc twice applies
    /// in every mode. Both let go of whatever the agent holds.
    pub fn on_user_event(&mut self, e: UserEvent) -> Result<Decision, String> {
        let interrupts = !matches!(self.cfg.mode, Mode::Background | Mode::Guide);
        let busy = interrupts && (!self.queue.is_empty() || !self.b.input.held().is_empty());
        let d = self.arbiter.observe(e, busy);
        let scope = match d {
            Decision::Ignore => return Ok(d),
            Decision::Interrupt => NackScope::UserInput,
            Decision::KillAll => {
                self.stopped = true;
                NackScope::Escape
            }
        };
        let released = self.release_input();
        self.wake = None;
        let cmd_ids: Vec<String> = self.queue.drain(..).map(|c| c.cmd_id).collect();
        let at = self.now();
        self.finished.extend(cmd_ids.iter().map(|id| CommandResult {
            cmd_id: id.clone(),
            ok: false,
            at,
            error: Some("bad_command: interrupted by the user".into()),
            observed: None,
        }));
        let nack = InputNack {
            scope,
            cmd_ids,
            released,
        };
        self.send(ev::INPUT_NACK, &nack)?;
        self.send_results()?;
        Ok(d)
    }

    /// `client.state` with the pointer and held keys. `frontmost` is the
    /// frontmost app instance; only the target's name is ever sent.
    pub fn send_state(
        &mut self,
        held: Vec<String>,
        pointer: Point,
        frontmost: Option<TargetBinding>,
    ) -> Result<(), String> {
        let state = ClientState {
            held,
            frontmost_app: privacy::frontmost_for_wire(frontmost, &self.cfg.scope),
            pointer,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
        };
        self.send(ev::CLIENT_STATE, &state)
    }

    /// The CLI prints these once at exit, after releasing input.
    pub fn refusal_hints(&self) -> impl Iterator<Item = String> + '_ {
        self.refusals.iter().map(|r| format!("{}: {}", r.cmd_id, r.hint))
    }
}

/// Exit, an error or a panic: never leave a key or button down.
impl<T: Transport> Drop for Client<T> {
    fn drop(&mut self) {
        let _ = self.release_input();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_hint_needs_one_unambiguous_input_family() {
        use crate::lines::parse;
        use crate::plan::plan;
        let m = Mapping {
            region: [0.0, 0.0, 10.0, 10.0],
            frame: [10, 10],
        };
        let planned = |l: &str| plan(&parse(l).unwrap(), &m).unwrap();
        assert_eq!(refusal_hint(&planned("click 1 1")), Some(POINTER_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned(r#"type "x""#)), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("press a")), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("wait 10")), None, "sleeps only");
        assert_eq!(refusal_hint(&[]), None, "nothing to post");
        let mixed = [planned("click 1 1"), planned("press a")].concat();
        assert_eq!(refusal_hint(&mixed), None, "both families: no guess");
    }
}

const FOCUS_CHANGED: &str = "off_target_window: foreground changed since the frame";

pub(crate) fn replan_error(error: Option<&str>) -> bool {
    matches!(error, Some("stale_target" | "no_frame_mapping" | FOCUS_CHANGED))
}

type Tab = (String, bool, Vec<i32>);
type Window = (usize, TargetBinding, String, String);

fn action_spec(summary: &str) -> (&str, &str) {
    let text = summary.strip_prefix("Verify: ").unwrap_or_default();
    text.split_once(' ').unwrap_or((text, ""))
}

fn same_request(a: &ApprovalTarget, b: &ApprovalTarget, kind: &str) -> bool {
    if a.window != b.window || a.process != b.process || a.title != b.title { return false; }
    match kind {
        "tab" => a.tabs == b.tabs,
        "window" => a.tabs == b.tabs && a.selection == b.selection,
        "recycle" => a.selection == b.selection && a.controls == b.controls,
        _ => a == b,
    }
}

fn resolve_windows(list: &[Window], spec: &str) -> Result<Vec<Window>, &'static str> {
    let mut result = vec![];
    let all = spec.starts_with("app ");
    let names = spec.strip_prefix("name ").or_else(|| spec.strip_prefix("app ")).ok_or("Name a window.")?;
    for name in names.split('|') {
        let app = match name { "google chrome" => "chrome", "microsoft edge" | "edge" => "msedge",
            "calculator" => "calculatorapp", "file explorer" => "explorer", _ => name };
        let mut found = list.iter().filter(|w| w.3 == app || (!all && w.2.to_lowercase() == name));
        if all {
            result.extend(found.cloned());
            result.sort_by_key(|w| w.0);
            if result.is_empty() { return Err("No matching app windows on this screen."); }
            return Ok(result);
        }
        let item = found.next().ok_or("No matching window. Select it and say close this window.")?;
        if found.next().is_some() || result.contains(item) { return Err("Multiple matches. Select one window first."); }
        result.push(item.clone());
    }
    Ok(result)
}

fn same_strip(a: &[Tab], b: &[Tab]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x,y)| x.2 == y.2 && x.0 == y.0)
}

fn resolve_tabs(tabs: &[Tab], spec: &str) -> Result<Vec<Vec<i32>>, &'static str> {
    let current = tabs.iter().position(|t| t.1).ok_or("Select a browser tab first.")?;
    if tabs.iter().filter(|t| t.1).count() != 1 || tabs.iter().enumerate().any(|(i,t)|
        t.2.is_empty() || tabs[..i].iter().any(|p| p.2 == t.2)) { return Err("Cannot identify the current tab."); }
    let mut result = Vec::new();
    if let Some(names) = spec.strip_prefix("name ") {
        for name in names.split('|') {
            let mut matches = tabs.iter().filter(|t| !name.is_empty() && t.0.to_lowercase().contains(name));
            let found = matches.next().ok_or("No matching tab. Check the title.")?;
            if matches.next().is_some() || result.contains(&found.2) { return Err("Multiple tabs match. Select one first."); }
            result.push(found.2.clone());
        }
        return Ok(result);
    }
    let slice = match spec {
        "" => &tabs[current..=current],
        "all" => tabs,
        "both" if tabs.len() == 2 => tabs,
        _ => {
            let error = "Specify which tabs to close.";
            let (side, count) = spec.split_once(' ').ok_or(error)?;
            let n = match count { "two" => 2, "three" => 3, "four" => 4, "five" => 5,
                _ => count.parse::<usize>().map_err(|_| error)? };
            if n == 0 || n > tabs.len() { return Err(error); }
            match side {
                "first" => &tabs[..n], "last" => &tabs[tabs.len()-n..],
                "next" => tabs.get(current+1..current+1+n).ok_or(error)?,
                _ => return Err(error),
            }
        }
    };
    Ok(slice.iter().rev().map(|t| t.2.clone()).collect())
}

#[test]
fn tab_scope_uses_identity_and_verifies_whole_set() {
    let mut t = vec![("Reviews".into(),true,vec![1])];
    assert_eq!(resolve_tabs(&t,"").unwrap(), [vec![1]]);
    t.push(("Reviews".into(),false,vec![2]));
    assert!(resolve_tabs(&t,"name reviews").is_err());
    assert_eq!(resolve_tabs(&t,"").unwrap(), [vec![1]]);
    assert_eq!(resolve_tabs(&t,"last two").unwrap(), [vec![2],vec![1]]);
    t[1].0 = "News".into();
    assert_eq!(resolve_tabs(&t,"name news").unwrap(), [vec![2]]);
    assert!(resolve_tabs(&t,"name news|missing").is_err());
    assert!(!same_strip(&t, &t[..1]));
}

#[test]
fn verified_batch_ignores_own_keys_but_stops_on_user_input() {
    let (transport, _brain) = crate::transport::mem_pair();
    let (backends, _) = crate::fakes::backends(None);
    let mut c = Client::new(ClientConfig::new("test"), transport, backends);
    for tag in [safety::EVENT_TAG, 0] {
        c.set_user_monitor(Box::new(move || vec![UserEvent {
            tag, kind: safety::UserEventKind::KeyDown { escape:false }, t:1.,
        }]));
        assert_eq!(c.approval_interrupted().unwrap(), tag == 0);
    }
}

#[test]
fn named_windows_require_unique_targets_or_explicit_all() {
    let owner = TargetBinding { pid:3, start_time:1 };
    let windows = vec![(4, owner, "A".into(), "chrome".into()), (5,owner,"B".into(),"chrome".into())];
    assert!(resolve_windows(&windows,"name chrome").is_err());
    assert_eq!(resolve_windows(&windows,"app chrome").unwrap(),windows);
    assert_eq!(resolve_windows(&windows,"name b").unwrap(), windows[1..]);
    assert!(resolve_windows(&windows,"name a|missing").is_err());
}

#[test]
fn user_takeover_cancels_replanning_before_input() {
    let (transport, _brain) = crate::transport::mem_pair();
    let mut cfg = ClientConfig::new("test");
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    let mut c = Client::new(cfg, transport, crate::fakes::backends(None).0);
    let cmd: WireCommand = serde_json::from_value(
        json!({"cmd_id":"retry","line":"press ctrl+l","frame_seq":1,"mode":"drive"}),
    ).unwrap();
    c.request_epoch = 1;
    assert!(!c.settle_for_replan(&cmd));
    c.awaiting_replan = true;
    assert!(c.run(&cmd).unwrap_err().contains("User input during recovery"));
}

fn conversation_context(notes: &[String]) -> String {
    let mut text = String::from("Use recent tasks in this session to resolve my follow-ups. Ask one brief clarification when a reference is ambiguous.");
    let mut left = 2000 - text.chars().count();
    for note in notes {
        let size = note.chars().count() + 1;
        if size <= left {
            text.push('\n');
            text.push_str(note);
            left -= size;
        }
    }
    text
}

#[test]
fn context_keeps_history_and_only_complete_notes() {
    let base = conversation_context(&[]);
    assert!(base.starts_with("Use recent tasks"));
    let full = conversation_context(&["短".repeat(1999-base.len()), "overflow".into()]);
    assert_eq!(full.chars().count(), 2000);
    assert!(full.ends_with('短'));
}

#[test]
fn ripple_review_binds_one_effect_and_preserves_mute() {
    use crate::backend::{Input, VoiceEvent};
    use crate::runner::{ApprovalInput::*, FrontendEvent, ask_voice};
    use std::{rc::Rc, cell::Cell};
    struct Fixture {
        starts: Rc<Cell<usize>>,
        changed: Rc<Cell<bool>>,
        voice: Cell<u64>,
    }
    impl Input for Fixture {
        fn name(&self) -> &'static str { "fixture" }
        fn focused_window(&self) -> Option<usize> { Some(42) }
        fn window_title(&self) -> Option<String> { Some(if self.changed.get() {"Other"} else {"Fixture"}.into()) }
        fn post(&mut self, _: &[plan::PlannedEvent], _: Mode, _: Option<TargetBinding>) -> Result<&'static str, String> { panic!() }
        fn release_all(&mut self) -> Result<Vec<String>, String> { Ok(vec![]) }
        fn start_voice(&mut self) -> Result<(), String> {
            self.starts.set(self.starts.get()+1);
            Err("not installed".into())
        }
        fn poll_voice(&self) -> Result<Option<VoiceEvent>, String> {
            if self.voice.get() == 0 {
                self.voice.set(1);
                Ok(Some(VoiceEvent::Transcript("yes".into(), 1, true, None)))
            } else { Ok(None) }
        }
        fn voice_onset(&self) -> u64 { self.voice.get() % 2 }
        fn accept_voice(&mut self, _: u64) { self.voice.set(2); }
    }
    for case in ["approve", "deny", "changed", "late", "mic", "voice", "different", "lost", "stop"] {
        let app = TargetBinding { pid: 42, start_time: 7 };
        let (mut b, handles) = crate::fakes::backends(Some(app));
        let changed = Rc::new(Cell::new(false));
        let starts = Rc::new(Cell::new(0));
        b.input = Box::new(Fixture { starts: starts.clone(), changed: changed.clone(), voice: Cell::new(0) });
        let mut cfg = ClientConfig::new("test");
        cfg.mode = Mode::Drive;
        cfg.drive_consent = true;
        cfg.scope = CaptureScope::Private { display: 1, binding: app, name: "Fixture".into() };
        let (transport, _brain) = crate::transport::mem_pair();
        let mut c = Client::new(cfg, transport, b);
        let m = Mapping { region: [0., 0., 100., 100.], frame: [100, 100] };
        c.frames.push_back((1, m, Some(42)));
        handles.tree.borrow_mut().push(crate::privacy::AxNode { role: "button".into(), title: Some("Send".into()),
            enabled: true, owner: Some(app), rect: [10, 10, 20, 20], ..Default::default() });
        let tree = c.b.ax.tree(app, m.region, m.frame).unwrap();
        c.tables.push_back(("t1".into(), privacy::element_table(&tree, app, m.frame).0));
        c.mic_active = case=="voice";
        c.echo_protected = c.mic_active;
        let request = ConfirmRequest { confirm_id:"one".into(), cmd_id:Some("c1".into()),
            approval_line:Some("press #1".into()), summary:"Voice: Send the message".into(),
            countdown_s: if case=="late" {0.} else {3.} };
        let mut pending = None;
        let mut ui = |event| if let FrontendEvent::Approval(_, prompt, active, tx) = event {
            assert!(prompt.contains("Fixture"));
            assert_eq!(active, case=="voice");
            match case {
                "lost" => {}
                "voice" => pending = Some(tx),
                "deny" => tx.send(Deny).unwrap(),
                "stop" => tx.send(Cancel).unwrap(),
                _ => {
                    if case=="changed" { changed.set(true); }
                    if case=="mic" { tx.send(Mic).unwrap(); }
                    tx.send(Approve).unwrap();
                    tx.send(Approve).unwrap();
                }
            }
        };
        ask_voice(&mut c, &mut Some(&mut ui), &request).unwrap();
        assert_eq!(starts.get(), usize::from(case=="mic"));
        assert_eq!(c.mic_active, case=="voice");
        let cmd: WireCommand = serde_json::from_value(json!({"cmd_id":"c1","mode":"drive","frame_seq":1,
            "line":if case=="different" {"press #2"} else {"press #1"},"element":{"table":"t1","n":1}})).unwrap();
        let ok = matches!(case, "approve" | "voice" | "mic");
        assert_eq!(c.run(&cmd).is_ok(), ok, "{case}");
        assert!(c.run(&cmd).is_err());
        assert_eq!(handles.acted.borrow().len(), usize::from(ok));
    }
}

#[test]
fn ripple_visual_gestures_require_a_current_shared_view() {
    use crate::backend::{Accessibility, Input};
    use crate::privacy::AxNode;
    use std::{cell::Cell, rc::Rc};
    const APP: TargetBinding = TargetBinding { pid: 42, start_time: 7 };
    struct Ax(Rc<Cell<&'static str>>);
    impl Accessibility for Ax {
        fn foreground(&self) -> Option<(TargetBinding, isize)> { Some((APP, 123)) }
        fn keyboard_focus(&self) -> Option<(Vec<i32>, String, String)> {
            (self.0.get() == "password").then(|| (vec![], "password".into(), String::new()))
        }
        fn tree(&mut self, _: TargetBinding, _: [f64; 4], _: [u32; 2]) -> Result<Vec<AxNode>, String> {
            let name = self.0.get();
            if name == "unavailable" { return Err("no controls".into()); }
            if name == "empty" { return Ok(vec![]); }
            let y = if name == "Search" { 100 } else { 740 };
            Ok(vec![AxNode { role: "button".into(), title: Some(name.into()), enabled: true,
                secure: name == "password", owner: Some(APP), rect: [880, y, 40, 40], ..Default::default() }])
        }
        fn act(&mut self, _: TargetBinding, _: &AxElement, _: &AxAction) -> Result<&'static str, String> { panic!() }
    }
    struct Recorder(Rc<Cell<usize>>, Rc<Cell<usize>>);
    impl Input for Recorder {
        fn name(&self) -> &'static str { "visual" }
        fn focused_window(&self) -> Option<usize> { Some(123) }
        fn keyboard_window(&self) -> Option<usize> { Some(self.1.get()) }
        fn drive_state(&self) -> Option<(Point, Option<String>)> { Some((Point { x: 0., y: 0. }, None)) }
        fn post(&mut self, events: &[plan::PlannedEvent], mode: Mode, target: Option<TargetBinding>) -> Result<&'static str, String> {
            assert_eq!(mode, Mode::Drive);
            assert_eq!(target, None);
            if let Some(plan::PlannedEvent::MouseMove { x, y }) = events.first() {
                assert_eq!((*x, *y), (900.5, 760.5));
            }
            self.0.set(self.0.get() + events.len());
            Ok("hid-events")
        }
        fn release_all(&mut self) -> Result<Vec<String>, String> { Ok(vec![]) }
    }
    let mut cfg = ClientConfig::new("freefall-windows/0.3");
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    cfg.owner_token = Some("fixture".into());
    let (mut b, _) = crate::fakes::backends(None);
    let events = Rc::new(Cell::new(0));
    let keyboard = Rc::new(Cell::new(1));
    let control = Rc::new(Cell::new("Search"));
    b.ax = Box::new(Ax(control.clone()));
    b.input = Box::new(Recorder(events.clone(), keyboard.clone()));
    let (t, _peer) = crate::transport::mem_pair();
    let mut c = Client::new(cfg, t, b);
    c.direct_voice = true;
    c.bar = true;
    let command = |seq: u32, line: &str| serde_json::from_value(json!({
        "cmd_id":"c1","mode":"drive","frame_seq":seq,"line":line
    })).unwrap();
    for name in ["Search", "empty", "unavailable"] {
        control.set(name);
        assert!(c.capture_once().unwrap());
        for (line, count) in [("click 900 760", 3), ("double 900 760", 5), ("drag 900 760 200 200", 4),
                              ("scroll 900 760 0 120", 2), ("press return", 2), ("press space", 2),
                              ("press ctrl+l", 4), ("type \"Google Chrome\"", 1)] {
            events.set(0);
            c.run(&command(c.seq, line)).unwrap_or_else(|e| panic!("{name} {line}: {e}"));
            assert_eq!(events.get(), count);
        }
    }
    events.set(0);
    let click = command(c.seq, "click 900 760");
    let typing = command(c.seq, "type \"test\"");
    control.set("Send");
    assert!(c.run(&click).is_err());
    control.set("password");
    assert!(c.run(&click).unwrap_err().contains("password"));
    assert!(c.run(&typing).unwrap_err().contains("password"));
    control.set("empty");
    keyboard.set(2);
    assert!(c.run(&typing).is_err());
    let changed = |c: &mut Client<_>, i| {
        c.observations.back_mut().unwrap().view.as_mut().unwrap().pixels[i] = [255; 3];
    };
    changed(&mut c, 20 * 128 + 20);
    assert!(c.run(&command(c.seq, "drag 900 760 200 200")).is_err());
    changed(&mut c, 76 * 128 + 90);
    assert!(c.run(&click).is_err());
    assert!(c.run(&command(c.seq, "click 1300 760")).is_err());
    for _ in 0..KEEP_FRAMES { c.capture_once().unwrap(); }
    assert_eq!(c.run(&click).unwrap_err(), "no_frame_mapping");
    assert_eq!(events.get(), 0);
}
