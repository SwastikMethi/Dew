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
        summary: "Voice: Close this window".into(), countdown_s: 60.0 };
    c.answer_voice(&request, None).unwrap();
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
    table_serial: u32,
    active_window: Option<(TargetBinding, isize)>,
    arbiter: InputArbiter,
    /// Commands not finished yet, the running one first.
    queue: VecDeque<WireCommand>,
    /// When the `wait` at the front of the queue is over.
    wake: Option<Instant>,
    /// Results not sent yet.
    finished: Vec<CommandResult>,
    approval: Option<(String, ApprovalTarget)>,
    approval_commands: std::collections::HashSet<String>,
    pub(crate) correction: Option<String>,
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

#[derive(PartialEq)]
pub(crate) struct ApprovalTarget {
    window: usize,
    pub title: String,
    process: TargetBinding,
    controls: Vec<AxElement>,
    pub selection: Vec<(usize, bool, String)>,
}

impl<T: Transport> Client<T> {
    pub(crate) fn approval_target(&mut self) -> Option<ApprovalTarget> {
        if !self.b.input.held().is_empty() { return None; }
        let window = self.b.input.focused_window()?;
        let title = self.b.input.window_title()?;
        let (_, mapping, focus) = self.frames.back()?;
        if *focus != Some(window) { return None; }
        let target = self.element_target()?;
        let nodes = self.b.ax.tree(target, mapping.region, mapping.frame).ok()?;
        let (controls, _) = privacy::element_table(&nodes, target, mapping.frame);
        let selection = self.b.ax.approval_selection();
        (self.b.input.focused_window() == Some(window) && self.element_target() == Some(target))
            .then_some(ApprovalTarget {window, title, process: target, controls, selection})
    }

    pub(crate) fn answer_voice(&mut self, request: &crate::protocol::ConfirmRequest,
                               target: Option<ApprovalTarget>) -> Result<(), String> {
        self.approval = request.cmd_id.clone()
            .filter(|id| !id.is_empty() && self.approval_commands.insert(id.clone()))
            .zip(target);
        self.send(ev::CONFIRM_REPLY, &ConfirmReply {
            confirm_id: request.confirm_id.clone(), approved: self.approval.is_some(),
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
            table_serial: 0,
            active_window: None,
            arbiter: InputArbiter::new(),
            queue: VecDeque::new(),
            wake: None,
            finished: Vec::new(),
            approval: None,
            approval_commands: Default::default(),
            correction: None,
            mic_active: false,
            echo_protected: false,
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

    pub(crate) fn enable_conversation_context(&mut self) -> Result<(), String> {
        self.send(ev::MEMORY_SET, &json!({
            "text": "Use recent tasks in this session to resolve my follow-ups. Ask one brief clarification when a reference is ambiguous."
        }))
    }

    pub(crate) fn trace(&mut self, event: &str, text: &str) {
        if self.bar {
            let _ = self.send(ev::TERRA_TRACE, &json!({"event":event, "text":text}));
        }
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_request(text, false)
    }

    pub(crate) fn send_request(&mut self, text: &str, voice: bool) -> Result<(), String> {
        self.approval = None;
        if self.bar {
            return self.send(ev::INPUT_TEXT_APPEND, &json!({"text": text, "terra_voice": self.direct_voice,
                "source": if voice { "voice" } else { "typed" }}));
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
            let state = ClientState {
                held: self.b.input.held(),
                frontmost_app,
                pointer,
                drive_consent: Some(true),
            };
            self.send(ev::CLIENT_STATE, &state)?;
            if self.desktop_drive() {
                let active = self.b.ax.foreground();
                if self.active_window != active {
                    self.tables.clear();
                    self.last_table = None;
                    self.active_window = active;
                }
                if let Some((target, _)) = active {
                    self.send_table(target, seq, plan.region, size)?;
                } else {
                    self.publish_table(seq, size, Vec::new(), false)?;
                }
            }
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
                    && self.cfg.owner_token.is_some() && r.summary.starts_with("Voice: ") {
                    // The runner owns playback and the mic. Never pump recursively here.
                    return Ok(());
                }
                let approved = if self.stopped || self.direct_voice || self.bar {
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
                        confirm_id: r.confirm_id.clone(),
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
            BrainEvent::TaskUpdated(_) | BrainEvent::Other(_) => {}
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
            let result = self.execute(&c);
            refresh |= result.ok && lines::parse(&c.line).is_ok_and(|line| line.posts_input());
            self.finished.push(result);
            self.queue.pop_front();
        }
        self.send_results()?;
        if self.direct_voice && self.cfg.mode == Mode::Drive && refresh && !self.voice_pending()
            && !self.capture_once()?
        {
            return Err("Drive stopped because capture failed".into());
        }
        Ok(())
    }

    fn send_results(&mut self) -> Result<(), String> {
        if self.finished.is_empty() {
            return Ok(());
        }
        let results = std::mem::take(&mut self.finished);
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
        if self.approval_commands.contains(&c.cmd_id) {
            let Some((id, target)) = self.approval.take() else {
                return Err("Approval missing or already consumed".into());
            };
            if id != c.cmd_id || self.approval_target().as_ref() != Some(&target)
                || self.approval_interrupted()? || self.voice_pending() {
                return Err("Approval expired: target changed".into());
            }
        } else {
            self.approval = None;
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
        if line.is_element() {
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
            return Err("off_target_window: foreground changed since the frame".into());
        }
        let events = plan::plan(&line, mapping)?;
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned }));
        }
        match self.b.input.post(&events, self.cfg.mode, target) {
            Ok(via) => Ok(json!({ "via": via })),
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
                if matches!(e.kind, Stop | KeyDown { .. } | MouseDown | Scroll) {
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
        };
        let current = now.into_iter().find(same).ok_or("stale_target")?;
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
        let via = self.b.ax.act(target, &current, &action)?;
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
