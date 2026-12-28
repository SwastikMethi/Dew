//! The command line both client binaries share.
//!
//! ```text
//! freefall-windows --fake [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
//!                  [--mode dry-run|background|drive] [--private NAME] [--seconds N]
//! ```
//!
//! Dry-run is the default. `--fake` uses the fake backends (fixture frame,
//! scripted accessibility tree, input recorder): nothing on this machine is
//! captured or touched. Without `--fake` the OS backends are used once they
//! exist. A headless client denies every confirmation.

use std::time::{Duration, Instant};

use crate::backend::{Backends, VoiceEvent};
use crate::consent;
use crate::disclosure;
use crate::fakes;
use crate::owner;
use crate::privacy::{CaptureScope, TargetBinding, private_display};
use crate::protocol::{BrainEvent, DEFAULT_BRAIN_URL, Mode};
use crate::session::{ANOTHER_FREEFALL, Client, ClientConfig, UserMonitor};
use crate::transport::{Transport, WsTransport};

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub brain: String,
    pub text: Option<String>,
    pub mode: Mode,
    pub private: Option<String>,
    pub fake: bool,
    pub seconds: u64,
    /// Accept the recipients the run names without being asked (real runs
    /// ask in the terminal before the first frame).
    pub yes: bool,
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    parse_for_client(args, false)
}

pub fn parse_for_client(args: &[String], allow_drive: bool) -> Result<Args, String> {
    let mut a = Args {
        brain: DEFAULT_BRAIN_URL.into(),
        text: None,
        mode: Mode::DryRun,
        private: None,
        fake: false,
        seconds: 30,
        yes: false,
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--brain" => a.brain = value()?,
            "--text" => a.text = Some(value()?),
            "--mode" => a.mode = Mode::parse(&value()?).ok_or("mode is dry-run, background, guide or drive")?,
            "--private" => a.private = Some(value()?),
            "--seconds" => a.seconds = value()?.parse().map_err(|_| "seconds must be a number")?,
            "--fake" => a.fake = true,
            "--yes" => a.yes = true,
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    if a.mode == Mode::Drive && (!allow_drive || a.fake || a.yes || a.text.is_none()) {
        return Err("Drive requires Allow Drive in Windows settings and a real task without --yes".into());
    }
    // Background acts only on a bound app, and only --private binds one: a full
    // screen session would answer every acting line with no_target_app (#1155).
    if a.mode == Mode::Background && a.private.is_none() {
        return Err("background mode acts on one app: add --private APP, for example --private notepad".into());
    }
    if a.text.as_ref().is_some_and(|text| text.trim().is_empty()) {
        return Err("--text needs a non-empty request".into());
    }
    Ok(a)
}

pub const USAGE: &str = "usage: --fake [--brain URL] [--text TEXT] [--mode dry-run|background|guide] [--private NAME] [--seconds N] [--yes]";

/// The fake app instance `--private` binds to in fake runs.
pub const FAKE_TARGET: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const TASK_TIMEOUT: &str = "timed out before the task ended";
/// Brain errors that refuse the request itself: the model has no key, or a
/// scripted demo model was asked to act outside dry-run.
const REFUSED_REQUEST: [&str; 2] = ["missing_key", "dry_run_only"];
/// What a run without `--text` prints: it captured nothing.
pub const NO_SCREEN_SENT: &str = "connected, no screen sent (no --text: connection check only)";
/// Printed for a brain this launch did not start: it holds no token we
/// gave it, so it cannot prove what it is.
pub const NOT_VERIFIED: &str = "brain not verified: this launch did not start the brain";

/// The binaries' exit code for a run: 0 when the task finished (or there was
/// no task, only a connection check), 3 when another Freefall's brain refused
/// the run, 1 with the reason on stderr otherwise.
/// Lines already went to stdout, so a failed task still shows its results.
pub fn exit_code(result: Result<(), String>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            if e.starts_with(ANOTHER_FREEFALL) {
                ANOTHER_FREEFALL_EXIT
            } else {
                1
            }
        }
    }
}

/// The exit code when another Freefall's brain refused this run: the Start
/// menu entry tells the user to close that Freefall instead of starting a
/// second brain that cannot get the port.
pub const ANOTHER_FREEFALL_EXIT: i32 = 3;

pub fn main(client_name: &str, real: fn() -> Result<Backends, String>) -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let backends = if a.fake {
        fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0
    } else {
        match real() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        }
    };
    let mut hooks = RunHooks::fake();
    if !a.fake {
        hooks.consent = Some(consent::Gate::terminal(a.yes));
    }
    exit_code(run_with_output(client_name, &a, backends, hooks, |line| {
        println!("{line}")
    }))
}

/// What an OS binary adds to [`run`]: the real Private-mode target and the
/// user-input monitor (low-level hooks on Windows).
pub struct RunHooks {
    /// The app instance `--private NAME` binds to.
    pub target: TargetBinding,
    /// User input from the OS monitor. The session owns it and polls it
    /// between brain messages and before every command (Esc twice stops
    /// everything, other input takes over).
    pub user_events: UserMonitor,
    /// The consent step before the first frame. None only for `--fake`
    /// runs, which send the fixture frame, never this computer's screen.
    pub consent: Option<consent::Gate>,
    /// The owner token of the brain this run started itself (Windows starts
    /// the bundled brain). None: the token a launcher put in the environment
    /// for this brain URL, if any (`owner::from_env`).
    pub owner_token: Option<String>,
}

impl RunHooks {
    /// The hooks of a `--fake` run: the fake target, no user input, no
    /// consent step.
    pub fn fake() -> Self {
        RunHooks {
            target: FAKE_TARGET,
            user_events: Box::new(Vec::new),
            consent: None,
            owner_token: None,
        }
    }
}

/// Connect, send one request, answer the brain until the task ends or time is up.
/// A timeout or a task the brain stopped is an error; its lines are dropped
/// (the binaries use [`run_with_output`], which prints them first).
pub fn run(client_name: &str, a: &Args, backends: Backends) -> Result<Vec<String>, String> {
    run_with(client_name, a, backends, RunHooks::fake())
}

/// [`run`] with a real target and a user-input monitor.
pub fn run_with(client_name: &str, a: &Args, backends: Backends, hooks: RunHooks) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    run_with_output(client_name, a, backends, hooks, |line| lines.push(line))?;
    Ok(lines)
}

/// [`run_with`] that hands each line to `output` as it comes, so command
/// results and replies stay visible even when the task fails.
pub fn run_with_output(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    output: impl FnMut(String),
) -> Result<(), String> {
    run_with_frontend(client_name, a, backends, hooks, None, None, output)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ApprovalInput { Approve, Deny, Mic, Cancel }

pub const CHOOSE_PROVIDER: &str = "Choose an AI provider in Dew before starting a task.";

pub enum FrontendEvent {
    Approval(String, String, bool, std::sync::mpsc::Sender<ApprovalInput>),
    ApprovalMic(bool),
    ApprovalClosed,
    Preparing,
    Listening(std::sync::mpsc::Sender<()>),
    Paused(std::sync::mpsc::Sender<String>),
    Preview(String),
    Transcript(String),
    Working,
    Progress(String),
    VoiceActivity(bool),
    Scope(String),
    Reply(String),
    TaskFinished(u64),
    Learning(std::sync::mpsc::Sender<bool>),
    Proposal(crate::protocol::MemoryProposed),
    Recall(String, std::sync::mpsc::Sender<Result<Vec<String>, String>>),
    CheckInterrupt(std::sync::mpsc::Sender<bool>),
    PrepareSpeech(String),
    Speak {
        words: String,
        ready: std::sync::mpsc::Sender<Instant>,
        done: std::sync::mpsc::Sender<Result<(), String>>,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    },
    FollowUp(std::sync::mpsc::Sender<String>),
    Notice(String),
}

pub fn run_with_frontend(
    client_name: &str,
    a: &Args,
    backends: Backends,
    mut hooks: RunHooks,
    mut frontend: Option<&mut dyn FnMut(FrontendEvent)>,
    expected: Option<(&str, &str)>,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    // Don't submit a task the client would abandon at once.
    if a.text.is_some() && a.seconds == 0 {
        return Err(TASK_TIMEOUT.into());
    }
    let mut cfg = ClientConfig::new(client_name);
    // A brain this launch started proves its token before anything is sent
    // (Session::start fails otherwise); any other brain is named unverified.
    cfg.owner_token = hooks.owner_token.clone().or_else(|| owner::from_env(&a.brain));
    let verified = cfg.owner_token.is_some();
    cfg.mode = a.mode;
    if !a.fake
        && a.text.is_some()
        && std::env::var("FREEFALL_TERRA_PORTABLE").as_deref() == Ok("1")
        && hooks.owner_token.is_none()
    {
        return Err("Dew requires the verified bundled brain. Close any other Dew session.".into());
    }
    if a.mode == Mode::Drive {
        if !cfg!(windows)
            || hooks.owner_token.is_none()
            || hooks.consent.is_none()
            || a.fake
            || a.yes
            || !consent::drive_allowed()
        {
            return Err("Drive requires saved permission and the verified bundled brain".into());
        }
        cfg.drive_consent = true;
    }
    if let Some(name) = &a.private {
        // Select once. Capture still checks the bound instance on every frame.
        let display = if cfg.platform.as_deref() == Some("windows") {
            match backends.capture.displays().as_slice() {
                [] => return Err("no display".into()),
                [only] => only.id,
                displays => private_display(hooks.target, displays, &backends.capture.windows())
                    .ok_or_else(|| format!("no visible window of {name:?} on any display"))?,
            }
        } else {
            1
        };
        cfg.scope = CaptureScope::Private {
            display,
            binding: hooks.target,
            name: name.clone(),
        };
    }
    let t = WsTransport::connect(&a.brain, Duration::from_secs(5))?;
    let mut c = Client::new(cfg, t, backends);
    c.set_user_monitor(hooks.user_events);
    if cfg!(windows) && verified && !a.fake && frontend.is_some() {
        let (tx, rx) = std::sync::mpsc::channel();
        notify(&mut frontend, FrontendEvent::Learning(tx));
        c.learning = rx.try_recv().unwrap_or(false);
    }
    let created = c.start(Duration::from_secs(5))?;
    if frontend.is_some() && (!verified || hooks.consent.is_none()) {
        return Err("The voice bar requires the verified bundled brain".into());
    }
    if frontend.is_some() && expected.is_none() && created.provider_named != Some(true) {
        return Err(CHOOSE_PROVIDER.into());
    }
    if let Some((spec,_))=expected && (!verified || created.provider.as_deref()!=Some(spec)){
        return Err("Dew could not verify the selected planner. No screen was shared.".into());
    }
    let window = frontend.is_some();
    let destination=|vendor:&str|{
        if let Some((spec,url))=expected && spec.split_once(':').is_some_and(|(name,_)|name==vendor) {
            return (!url.is_empty()).then(||url.to_owned());
        }
        if window && let Some(url) = created.service_origins.as_ref().and_then(|map|map.get(vendor)) {
            return Some(url.clone());
        }
        disclosure::env_base_url(vendor)
    };
    c.learning &= created.memory_proposals == Some(true);
    output(format!("session {} with {}", created.session, created.brain));
    if verified {
        output("brain verified: it is the brain this launch started".into());
    } else {
        output(format!("{NOT_VERIFIED} at {}", a.brain));
    }
    output(disclosure::line(&created, &destination));
    // No request, no frame: a bare launch (the Linux menu entry, the Windows
    // Start menu check) only checks the connection and sends no frame. The
    // binaries give such a run the fake backends, so no screen backend (on
    // Wayland, the screen-share dialog) is even opened.
    let Some(text) = &a.text else {
        output(NO_SCREEN_SENT.into());
        return Ok(());
    };
    // Real runs: the user accepts the recipients before the first frame.
    if let Some(gate) = &mut hooks.consent {
        if frontend.is_some() {
            let (key,question) = disclosure::window_disclosure(&created,&destination,a.private.as_deref(),c.learning)?;
            gate.check_window(format!("{:?}:{key}",a.mode),&question,&mut output)?;
        } else {
            let mut recipients = disclosure::recipients(&created, &destination);
            recipients.extend(disclosure::brain_recipient(&a.brain));
            gate.check(&recipients, &mut output)?;
        }
        if a.mode == Mode::Drive || frontend.is_some() {
            c.finish_prompt()?;
        }
    }
    let interactive = cfg!(windows) && !a.fake && verified
        && (frontend.is_some() || std::env::var("FREEFALL_FOLLOW_UP").as_deref() == Ok("1"));
    if frontend.is_some() && !interactive {
        return Err("The voice bar requires the verified bundled brain".into());
    }
    let mut request = text.clone();
    let mut talk = interactive && text == "/talk";
    let mut voice = talk || (interactive && text == "/voice");
    let portable = frontend.is_some() || std::env::var("FREEFALL_TERRA_PORTABLE").as_deref() == Ok("1");
    c.bar = frontend.is_some() && portable;
    let bar_voice_policy = c.bar;
    let drive = a.mode == Mode::Drive && portable;
    let budget = Duration::from_secs(a.seconds);
    if voice {
        if talk {
            output("Windows listens locally between replies. Transcripts and screen context go to the selected planner. Say stop listening, press Esc, or stay silent to finish.".into());
        }
        let Some(words) = voice_turn(&mut c, &mut frontend, &mut talk, &mut voice, drive, budget, &mut output)? else { return Ok(()) };
        request = words;
    }
    let sent = c.capture_once()?;
    for line in log_lines("capture", c.log.drain(..)) {
        output(line);
    }
    if !sent {
        // A refused first capture (Private-mode plan or guard) used to leave
        // no trace: the run exited 0 with nothing on screen (#793).
        if frontend.is_some() {
            return Err("Capture failed. Check the selected window and try again.".into());
        }
        if a.mode == Mode::Drive {
            return Err("Drive stopped because capture failed".into());
        }
        output("first capture sent no frame".into());
    }
    let mut history = Vec::new();
    let mut routines = Vec::new();
    if c.routines_enabled()
        && let Some(app) = &a.private
    {
        routines = crate::routines::load(app)?;
        c.set_routines(&routines)?;
        if !routines.is_empty() {
            output(format!(
                "Saved routines (run NAME): {}",
                crate::routines::names(&routines)
            ));
        }
    }
    loop {
        if frontend.is_some() {
            c.poll_user()?;
            if c.stopped() { return Ok(()); }
        }
        notify(&mut frontend, FrontendEvent::Working);
        c.routine = None;
        // The verified Terra brain uses this request path for its voice confirmation rules.
        c.direct_voice = (voice && portable) || bar_voice_policy;
        if !refresh_context(&mut c, &mut frontend, &request)? { return Ok(()); }
        c.send_request(&request, voice)?;
        let spoken = voice;
        voice = talk;
        let start = Instant::now();
        let mut streamed = 0;
        let early = (spoken && frontend.is_some()).then_some(&mut streamed);
        let outcome = wait_for_task(&mut c, None, early, Duration::from_secs(a.seconds), || start.elapsed(), &mut output, &mut frontend);
        // Exit: let go of anything the agent still holds (the Drop does it too,
        // for error paths; this one reports what was released).
        let released = c.release_input();
        if outcome.is_err() || c.voice_pending() || c.results.iter().any(|r| !r.ok) {
            notify(&mut frontend, FrontendEvent::PrepareSpeech(String::new()));
        }
        let failed_action = c.results.iter().any(|result| !result.ok);
        for r in c.results.drain(..) {
            if !c.bar && let Some(error) = &r.error {
                notify(&mut frontend, FrontendEvent::Notice(error.clone()));
            }
            output(format!(
                "{} ok={} {}",
                r.cmd_id,
                r.ok,
                r.error.as_deref().unwrap_or_default()
            ));
        }
        if c.resume_voice && c.voice_pending() && !c.stopped() {
            cancel_voice_task(&mut c)?;
            streamed = 0;
        }
        let answer = c.said[streamed..].join(" ");
        for (index, s) in c.said.drain(..).enumerate() {
            if index >= streamed && let Some(events) = frontend.as_deref_mut() {
                events(FrontendEvent::Reply(s.clone()));
            }
            output(format!("say: {s}"));
        }
        if c.stopped() && frontend.is_none() {
            output("stopped: Esc pressed twice".into());
        }
        if !released.is_empty() {
            output(format!("released: {}", released.join(", ")));
        }
        // Windows Background input refusals, one hint per command (public #900).
        for hint in c.refusal_hints() {
            report(&mut frontend, &mut output, hint);
        }
        // The rest of the session log: capture refusals, brain errors,
        // confirmations and release failures (public #907, #806).
        for line in log_lines("log", c.log.drain(..)) {
            output(line);
        }
        if frontend.is_none() && talk && outcome.is_err() && !c.stopped() && !answer.is_empty() {
            c.speak(&answer)?;
        }
        if let Some(next) = c.correction.take() {
            if c.stopped() || !c.capture_once()? { return Ok(()); }
            request = next;
            voice = true;
            continue;
        }
        outcome?;
        if !interactive || c.stopped() {
            return Ok(());
        }
        if !c.voice_pending() && (streamed == 0 || !answer.is_empty()) && spoken && (talk || frontend.is_some()) && (frontend.is_none() || !failed_action) {
            speak(&mut c, &mut frontend, if answer.is_empty() { "Task finished." } else { &answer })?;
        }
        if talk {
            let Some(words) = voice_turn(&mut c, &mut frontend, &mut talk, &mut voice, drive, budget, &mut output)? else { return Ok(()) };
            request = words;
        } else {
            history.push(request);
            if c.routine.is_some() {
                output("Use /save NAME to store this task and its steps locally for this app.".into());
            }
            loop {
                let line = if let Some(events) = frontend.as_deref_mut() {
                    let (send, recv) = std::sync::mpsc::channel();
                    events(FrontendEvent::FollowUp(send));
                    loop {
                        match recv.recv_timeout(Duration::from_millis(50)) {
                            Ok(line) => break line,
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => c.finish_prompt()?,
                        }
                    }
                } else {
                    let Some(line) = consent::ask_terminal("Follow-up, /voice, /speak, /history, or Enter to finish (capture paused): ") else {
                        return Ok(());
                    };
                    line
                };
                match line.trim() {
                    "" => return Ok(()),
                    "/voice" | "/talk" if frontend.is_some() || line.trim() == "/voice" => {
                        talk = line.trim() == "/talk";
                        voice = true;
                        match voice_turn(&mut c, &mut frontend, &mut talk, &mut voice, drive, budget, &mut output) {
                            Ok(Some(words)) => {
                                request = words;
                                break;
                            }
                            Ok(None) if talk || c.stopped() => return Ok(()),
                            Ok(None) => voice = false,
                            Err(e) if frontend.is_some() => return Err(e),
                            Err(e) => {
                                voice = false;
                                output(e);
                            }
                        }
                    }
                    "/speak" => {
                        if answer.is_empty() {
                            report(&mut frontend, &mut output, "No spoken answer".into());
                        } else if let Err(e) = speak(&mut c, &mut frontend, &answer) {
                            output(e);
                        }
                    }
                    command if command.starts_with("/save ") => {
                        if let (Some(plan), Some(app)) = (&c.routine, &a.private) {
                            match crate::routines::save(app, command[6..].trim(), plan, &mut routines) {
                                Ok(()) => {
                                    c.set_routines(&routines)?;
                                    report(&mut frontend, &mut output, format!("Saved routines: {}", crate::routines::names(&routines)));
                                }
                                Err(e) => report(&mut frontend, &mut output, e),
                            }
                        } else {
                            report(&mut frontend, &mut output, "No replayable steps for this task".into());
                        }
                    }
                    "/history" => {
                        notify(&mut frontend, FrontendEvent::Notice(history.join("\r\n")));
                        for (i, item) in history.iter().enumerate() {
                            output(format!("{}  {}", i + 1, item));
                        }
                    }
                    task => {
                        request = task.to_string();
                        break;
                    }
                }
            }
        }
        if a.mode == Mode::Drive && !consent::drive_allowed() {
            return Err("Drive permission revoked".into());
        }
        c.finish_prompt()?;
        if !c.capture_once()? {
            return Err("Follow-up stopped because capture failed".into());
        }
    }
}

type Frontend<'a> = Option<&'a mut dyn FnMut(FrontendEvent)>;

fn refresh_context<T: Transport>(c: &mut Client<T>, frontend: &mut Frontend<'_>, request: &str) -> Result<bool, String> {
    if let Some(events) = frontend {
        let (tx, rx) = std::sync::mpsc::channel();
        events(FrontendEvent::Recall(request.into(), tx));
        let notes = rx.recv_timeout(Duration::from_millis(1500)).unwrap_or_else(|_| Ok(Vec::new()))?;
        c.poll_user()?;
        if c.stopped() { return Ok(false); }
        c.enable_conversation_context(&notes)?;
    }
    Ok(true)
}

fn notify(frontend: &mut Frontend<'_>, event: FrontendEvent) {
    if let Some(events) = frontend { events(event); }
}

fn report(frontend: &mut Frontend<'_>, output: &mut impl FnMut(String), message: String) {
    notify(frontend, FrontendEvent::Notice(message.clone()));
    output(message);
}

struct Playback {
    queued: Instant,
    ready: std::sync::mpsc::Receiver<Instant>,
    finished: std::sync::mpsc::Receiver<Result<(), String>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Playback {
    fn trace_ready<T: Transport>(&self, c: &mut Client<T>) {
        if let Ok(ready) = self.ready.try_recv() {
            c.trace("playback", &format!("first_buffer_ms={}", ready.duration_since(self.queued).as_millis()));
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.cancel.store(true, std::sync::atomic::Ordering::Release);
    }
}

fn enqueue(frontend: &mut Frontend<'_>, answer: &str) -> Playback {
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (done, finished) = std::sync::mpsc::channel();
    let queued = Instant::now();
    let (ready, started) = std::sync::mpsc::channel();
    notify(frontend, FrontendEvent::Speak { words: answer.into(), ready, done, cancel: cancel.clone() });
    Playback { queued, ready: started, finished, cancel }
}

fn speak<T: Transport>(c: &mut Client<T>, frontend: &mut Frontend<'_>, answer: &str) -> Result<(), String> {
    if frontend.is_none() {
        return c.speak(answer);
    }
    let audio = enqueue(frontend, answer);
    finish_audio(c, frontend, audio)
}

fn finish_audio<T: Transport>(c: &mut Client<T>, frontend: &mut Frontend<'_>, audio: Playback) -> Result<(), String> {
    use std::sync::mpsc;
    loop {
        c.finish_prompt()?;
        if c.voice_pending() {
            audio.cancel.store(true, std::sync::atomic::Ordering::Release);
        }
        audio.trace_ready(c);
        let result = audio.finished.recv_timeout(Duration::from_millis(25));
        if !matches!(result, Err(mpsc::RecvTimeoutError::Timeout)) {
            c.trace("playback", if audio.cancel.load(std::sync::atomic::Ordering::Acquire) {
                "interrupted"
            } else if matches!(result, Ok(Ok(()))) { "completed" } else { "failed" });
        }
        match result {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(_)) if audio.cancel.load(std::sync::atomic::Ordering::Acquire) => return Ok(()),
            Ok(Err(error)) => {
                notify(frontend, FrontendEvent::Notice(error));
                return Ok(());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                notify(frontend, FrontendEvent::Notice("Speech worker stopped".into()));
                return Ok(());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn interrupt_enabled(frontend: &mut Frontend<'_>) -> bool {
    let (check, setting) = std::sync::mpsc::channel();
    notify(frontend, FrontendEvent::CheckInterrupt(check));
    setting.try_recv().unwrap_or(false)
}

fn cancel_voice_task<T: Transport>(c: &mut Client<T>) -> Result<(), String> {
    c.interrupt_voice_task()?;
    let start = Instant::now();
    loop {
        c.poll_user()?;
        if c.stopped() {
            return Ok(());
        }
        if matches!(c.pump(Duration::from_millis(50))?, Some(BrainEvent::Label(l)) if l.label == "Voice paused") {
            break;
        }
        if start.elapsed() >= Duration::from_secs(10) {
            return Err("Stopped because cancellation could not be confirmed".into());
        }
    }
    c.said.clear();
    Ok(())
}

fn drive_talk<T: Transport>(
    c: &mut Client<T>,
    budget: Duration,
    output: &mut impl FnMut(String),
    frontend: &mut Frontend<'_>,
    pause: &mut Pause,
) -> Result<(), String> {
    c.direct_voice = true;
    c.finish_prompt()?;
    c.start_voice()?;
    output("Listening during Drive. Speak to interrupt. Press Esc twice to stop.".into());
    let mut protected = false;
    let mut interrupted_request = None;
    let mut ready = false;
    loop {
        if ready { listening(frontend, pause); } else { notify(frontend, FrontendEvent::Preparing); }
        let mut wait = Instant::now();
        let (words, generation, display) = loop {
            if let Some(next) = c.correction.take() { break (next, 0, None); }
            c.poll_user()?;
            if c.stopped() {
                return Ok(());
            }
            if pause.poll() {
                c.stop_voice();
                return Ok(());
            }
            if ready { pause.activity(c.voice_pending(), frontend); }
            match c.poll_voice()? {
                Some(VoiceEvent::ParakeetFallback) => {
                    notify(frontend, FrontendEvent::Notice("Shunya unavailable. Using Parakeet.".into()));
                }
                Some(VoiceEvent::Preview(text, generation)) => {
                    if c.fresh_voice(generation) { notify(frontend, FrontendEvent::Preview(text)); }
                }
                Some(VoiceEvent::Reconnect) => {
                    c.stop_voice();
                    c.start_voice()?;
                    ready = false;
                    wait = Instant::now();
                    protected = false;
                    notify(frontend, FrontendEvent::Preparing);
                }
                Some(VoiceEvent::Ready { echo_cancelled }) => {
                    protected = echo_cancelled;
                    ready = true;
                    listening(frontend, pause);
                }
                Some(VoiceEvent::Transcript(words, generation, _, display)) if !words.trim().is_empty() => {
                    match checked_words(&words) {
                        Ok(Some(words)) => break (words, generation, display),
                        Ok(None) => return Ok(()),
                        Err(_) => {
                            c.accept_voice(generation);
                            report(frontend, output, "Speech unclear. Please repeat.".into());
                        }
                    }
                }
                Some(VoiceEvent::Transcript(_, generation, _, _)) => {
                    c.accept_voice(generation);
                    report(frontend, output, "Speech unclear. Please repeat.".into());
                }
                _ if !ready && wait.elapsed() >= Duration::from_secs(90) => return Err("Speech recognition timed out".into()),
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        if stop_voice(&words) {
            return Ok(());
        }
        if !consent::drive_allowed() {
            return Err("Drive permission revoked".into());
        }
        if generation != 0 { c.accept_voice(generation); }
        if c.voice_pending() {
            continue;
        }
        if let Some(action) = c.last_confirmation.take()
            && generation != 0 && approval_reply(&words, &action) == Some(true) {
            interrupted_request = None;
            report(frontend, output, "No approval pending. Repeat the request if needed.".into());
            continue;
        }
        notify(frontend, FrontendEvent::Transcript(display.unwrap_or_else(|| words.clone())));
        notify(frontend, FrontendEvent::Working);
        if !c.bar && close_window_request(&words) {
            c.trace("shortcut", &words);
            match c.close_current_window() {
                Ok(()) => report(frontend, output, "Sent Alt+F4 to the current window.".into()),
                Err(reason) => report(frontend, output, format!("Could not close the current window. {reason}")),
            }
            interrupted_request = None;
            continue;
        }
        if !c.capture_once()? {
            return Err("Drive stopped because capture failed".into());
        }
        let prior = interrupted_request.take();
        let retry = c.bar && retry_request(&words);
        let request = match prior {
            Some(previous) if retry && c.requested_target.is_some()
                && c.request_snapshot(false) == c.requested_target => {
                    c.trace("notice", &words);
                    previous
                }
            _ if retry => {
                report(frontend, output, "Please repeat the action and its target.".into());
                continue;
            }
            Some(_) if c.bar => words.clone(),
            Some(previous) => format!("Interrupted request: {previous}\nLatest instruction: {words}\nUse the current screen and avoid repeating completed actions. The latest instruction takes precedence."),
            None => words.clone(),
        };
        if !refresh_context(c, frontend, &words)? { return Ok(()); }
        c.send_request(&request, true)?;
        let start = Instant::now();
        let mut streamed = 0;
        let early = frontend.is_some().then_some(&mut streamed);
        let outcome = wait_for_task(c, Some(&request), early, budget, || start.elapsed(), output, frontend);
        if outcome.is_err() || c.voice_pending() || c.results.iter().any(|r| !r.ok) {
            notify(frontend, FrontendEvent::PrepareSpeech(String::new()));
        }
        let sentences = std::mem::take(&mut c.said);
        let failed_action = c.results.iter().any(|result| !result.ok);
        let unfinished = c.results.is_empty() && c.last_confirmation.is_none() && !retry
            && c.voice_pending() && outcome.is_ok() && !c.stopped() && c.requested_target.is_some();
        for result in c.results.drain(..) {
            if !c.bar && let Some(error) = result.error {
                report(frontend, output, format!("{} ok=false {error}", result.cmd_id));
            }
        }
        for line in log_lines("log", c.log.drain(..)) {
            output(line);
        }
        if c.stopped() {
            return Ok(());
        }
        if c.voice_pending() {
            output("Speech detected. Pausing Drive.".into());
            cancel_voice_task(c)?;
            if !c.bar || unfinished { interrupted_request = Some(words); }
        } else {
            c.release_input();
            if c.correction.is_some() { continue; }
            outcome?;
            if !c.mic_active {
                if !sentences.is_empty() { notify(frontend, FrontendEvent::Reply(sentences.join(" "))); }
                return Ok(());
            }
            output(format!("Drive finished in {} ms", start.elapsed().as_millis()));
            if !sentences.is_empty() && (frontend.is_none() || !failed_action) {
                // Only read-only Guide streams before acknowledgement. Drive waits for success.
                let keep_mic = protected && interrupt_enabled(frontend);
                if !keep_mic { c.stop_voice(); }
                let answer = sentences.join(" ");
                notify(frontend, FrontendEvent::Reply(answer.clone()));
                speak(c, frontend, &answer)?;
                c.finish_prompt()?;
                if c.stopped() { return Ok(()); }
                // Leave the final transcript queued for the normal next turn.
                if !keep_mic {
                    c.start_voice()?;
                    ready = false;
                }
            }
        }
    }
}

fn approval_reply(words: &str, action: &str) -> Option<bool> {
    let reply = spoken_command(words).replace(',', "");
    let specific = reply.strip_prefix("yes ").unwrap_or(&reply);
    let verb = action.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    if matches!(verb.as_str(), "close" | "delete" | "overwrite" | "send" | "submit")
        && (specific == format!("{verb} it") || specific == format!("please {verb} it")) {
        return Some(true);
    }
    match reply.as_str() {
        "yes" | "yes please" | "sure" | "go ahead" | "go ahead please" | "do it" | "please do" => Some(true),
        "yes go ahead" | "yes do it" | "please go ahead" | "go for it" | "do it please" | "okay" | "ok" | "absolutely" | "yeah" => Some(true),
        _ if reply.split_whitespace().any(|w| matches!(w, "no" | "not" | "never" | "don't" | "cancel" | "stop" | "wait" | "instead" | "but" | "open" | "search" | "switch" | "show" | "find")) => Some(false),
        _ => None,
    }
}

#[test]
fn only_whole_spoken_approvals_count() {
    for yes in ["Sure.", "Yes, please", "Go ahead!", "Do it"] {
        assert_eq!(approval_reply(yes, "Close the active window"), Some(true));
    }
    for no in ["Yes, but wait", "don't do it", "not sure", "instead open Chrome", "no"] {
        assert_eq!(approval_reply(no, "Close the active window"), Some(false));
    }
    assert_eq!(approval_reply("Yes, close it.", "Close the active window"), Some(true));
    assert_ne!(approval_reply("Yes, delete it.", "Close the active window"), Some(true));
    assert_eq!(approval_reply("", "Close the active window"), None);
}

pub(crate) fn ask_voice<T: Transport>(c: &mut Client<T>, frontend: &mut Frontend<'_>,
                           request: &crate::protocol::ConfirmRequest) -> Result<Option<String>, String> {
    let started = Instant::now();
    let limit = Duration::from_secs_f64(request.countdown_s.clamp(0., 60.));
    use crate::protocol::CancelReason::*;
    let active = c.mic_active;
    let mut cause = TargetChanged;
    let result = (|| -> Result<_, String> {
        if request.summary.starts_with("Verify: ") {
            let target = c.verify_action(&request.summary)?;
            if c.voice_pending() || c.approval_interrupted()? { return Ok(None); }
            return Ok(Some(target));
        }
        let target = c.approval_target(true)?;
        let action = request.summary.trim_start_matches("Voice: ");
        c.last_confirmation = action.split_whitespace().next().map(str::to_owned);
        let selection = target.selection.iter().filter(|(_, selected, name)| *selected && !name.is_empty())
            .map(|(_, _, name)| name.as_str()).collect::<Vec<_>>();
        let detail = if action.starts_with("Delete the selection") {
            if selection.is_empty() && !action.contains("target is") {
                return Err("Cannot verify the selected item. Select it and try again.".into());
            }
            format!(" {}", selection.join(", ").chars().take(100).collect::<String>())
        } else { String::new() };
        let prompt = format!("{action}{detail} in {}?", target.title.chars().take(90).collect::<String>());
        if c.voice_pending() || c.stopped() { return Ok(None); }
        let (tx, rx) = std::sync::mpsc::channel();
        notify(frontend, FrontendEvent::Approval(request.confirm_id.clone(), prompt.clone(), active, tx));
        let mut audio = active.then(|| enqueue(frontend, &prompt));
        let mut spoken = None;
        cause = Cancelled;
        loop {
            if c.approval_interrupted()? || c.stopped() { return Ok(None); }
            if started.elapsed() >= limit { cause = ApprovalTimeout; return Ok(None); }
            if audio.as_ref().is_some_and(|a| !matches!(a.finished.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty))) {
                audio = None;
            }
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(ApprovalInput::Deny) => { cause = Denied; return Ok(None); }
                Ok(ApprovalInput::Cancel) => return Ok(None),
                Ok(ApprovalInput::Mic) => {
                    spoken = None;
                    audio = None;
                    if c.mic_active || c.start_voice().is_err() { c.stop_voice(); }
                    notify(frontend, FrontendEvent::ApprovalMic(c.mic_active));
                    continue;
                }
                Ok(ApprovalInput::Approve) => {
                    if c.voice_pending() { return Ok(None); }
                    break;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    cause = PromptUnavailable;
                    return Ok(None);
                }
                Err(_) => {}
            }
            if !c.mic_active { continue; }
            if let Some(at) = spoken {
                if c.voice_pending() { return Ok(None); }
                if Instant::now().duration_since(at) >= Duration::from_millis(1200) { break; }
            }
            match c.poll_voice() {
                Ok(Some(VoiceEvent::Transcript(words, generation, quiet, _))) => {
                    if spoken.is_some() || !c.fresh_voice(generation) { return Ok(None); }
                    c.accept_voice(generation);
                    if !quiet || audio.is_some() || !c.echo_protected { continue; }
                    match approval_reply(&words, action) {
                        Some(true) => spoken = Some(Instant::now()),
                        Some(false) => {
                            let next = spoken_command(&words);
                            if ["open ", "search ", "switch to ", "show me ", "find "]
                                .iter().any(|prefix| next.starts_with(prefix)) { c.correction = Some(words); }
                            cause = Denied;
                            return Ok(None);
                        }
                        None => {}
                    }
                }
                Err(_) | Ok(Some(VoiceEvent::Ready { echo_cancelled: false } | VoiceEvent::Reconnect | VoiceEvent::ParakeetFallback)) => {
                    spoken = None;
                    c.stop_voice();
                    notify(frontend, FrontendEvent::ApprovalMic(false));
                }
                Ok(Some(VoiceEvent::Preview(..))) if spoken.is_some() => return Ok(None),
                _ => {}
            }
        }
        cause = TargetChanged;
        c.restore_review_focus(&target);
        if c.approval_target(false)? != target || c.voice_pending() || c.approval_interrupted()? {
            return Ok(None);
        }
        Ok(Some(target))
    })();
    if !active && c.mic_active { c.stop_voice(); }
    notify(frontend, FrontendEvent::ApprovalClosed);
    let approved = result.ok().flatten().filter(|_| started.elapsed() < limit);
    if started.elapsed() >= limit { cause = ApprovalTimeout; }
    let cancelled = approved.is_none();
    c.answer_voice(request, approved, cause, started + limit)?;
    Ok(cancelled.then(|| "Approval interrupted. Check the target and ask again. [cancelled]".into()))
}

fn spoken_command(words: &str) -> String {
    words.trim().trim_end_matches(['.', '?', '!']).to_ascii_lowercase()
}

fn retry_request(words: &str) -> bool {
    matches!(spoken_command(words).trim_end_matches('।').replace(',', "").as_str(),
        "now try it" | "try it again" | "ab karo" | "ab kar do" | "अब करो" | "अब कर दो")
}

#[test]
fn retry_excludes_new_instructions_and_approvals() {
    assert!(retry_request("Now, try it."));
    assert!(retry_request("अब करो।"));
    for words in ["yes", "ab mat karo", "try it again and send", "not now"] {
        assert!(!retry_request(words));
    }
}

fn close_window_request(words: &str) -> bool {
    let words = spoken_command(words);
    let words = words.strip_prefix("please ").unwrap_or(&words);
    matches!(
        words,
        "close the current window" | "close this window" | "close the active window"
            | "press alt+f4" | "press alt f4" | "press alt plus f4"
    )
}

#[test]
fn only_an_explicit_window_close_request_runs_alt_f4() {
    for request in ["Close the current window.", "Please close this window!", "Press Alt+F4"] {
        assert!(close_window_request(request));
    }
    for request in [
        "Don't close the current window",
        "What does Alt+F4 do?",
        "Close all windows",
        "Open Paint then close the current window",
        "The screen says close this window",
    ] {
        assert!(!close_window_request(request));
    }
}

fn stop_voice(words: &str) -> bool {
    matches!(
        spoken_command(words).as_str(),
        "" | "stop" | "stop listening" | "exit" | "goodbye" | "cancel"
    )
}

#[derive(Default)]
struct Pause {
    channel: Option<std::sync::mpsc::Receiver<()>>,
    requested: bool,
    activity: bool,
}

impl Pause {
    fn activity(&mut self, active: bool, frontend: &mut Frontend<'_>) {
        if self.activity != active {
            self.activity = active;
            notify(frontend, FrontendEvent::VoiceActivity(active));
        }
    }

    fn poll(&mut self) -> bool {
        self.requested = self.channel.as_ref().is_some_and(|rx| rx.try_recv().is_ok());
        self.requested
    }
}

#[test]
fn only_the_current_listening_control_can_pause() {
    let mut pause = Pause::default();
    let mut controls = Vec::new();
    {
        let mut collect = |event| {
            if let FrontendEvent::Listening(tx) = event { controls.push(tx); }
        };
        listening(&mut Some(&mut collect), &mut pause);
        listening(&mut Some(&mut collect), &mut pause);
    }
    assert!(controls[0].send(()).is_err());
    assert!(!pause.poll());
    controls[1].send(()).unwrap();
    assert!(pause.poll());
}

fn voice_turn<T: Transport>(
    c: &mut Client<T>, frontend: &mut Frontend<'_>, talk: &mut bool, voice: &mut bool,
    drive: bool, budget: Duration, output: &mut impl FnMut(String),
) -> Result<Option<String>, String> {
    loop {
        let mut pause = Pause::default();
        let words = if drive && *talk {
            drive_talk(c, budget, output, frontend, &mut pause)?;
            None
        } else {
            listen(c, frontend, &mut pause, *talk)?
        };
        if !pause.requested { return Ok(words); }
        let (tx, rx) = std::sync::mpsc::channel();
        notify(frontend, FrontendEvent::Paused(tx));
        let line = loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(line) => break line,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(None),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => c.finish_prompt()?,
            }
        };
        c.finish_prompt()?;
        *talk = line == "/talk";
        *voice = *talk || line == "/voice";
        if !*voice {
            c.direct_voice = false;
            return Ok(Some(line));
        }
    }
}

fn listening(frontend: &mut Frontend<'_>, pause: &mut Pause) {
    if let Some(events) = frontend {
        let (tx, rx) = std::sync::mpsc::channel();
        pause.channel = Some(rx);
        pause.activity = false;
        events(FrontendEvent::Listening(tx));
    }
}

fn listen<T: Transport>(c: &mut Client<T>, frontend: &mut Frontend<'_>, pause: &mut Pause, talk: bool) -> Result<Option<String>, String> {
    c.finish_prompt()?;
    let mut display = None;
    let words = if frontend.is_some() {
        if c.resume_voice {
            listening(frontend, pause);
        } else {
            c.start_voice()?;
            notify(frontend, FrontendEvent::Preparing);
        }
        let mut ready = c.resume_voice;
        let mut start = Instant::now();
        let heard = loop {
            c.poll_user()?;
            if c.stopped() || pause.poll() { break None; }
            pause.activity(c.voice_pending(), frontend);
            match c.poll_voice()? {
                Some(VoiceEvent::ParakeetFallback) => {
                    notify(frontend, FrontendEvent::Notice("Shunya unavailable. Using Parakeet.".into()));
                }
                Some(VoiceEvent::Preview(text, generation)) => {
                    if c.fresh_voice(generation) { notify(frontend, FrontendEvent::Preview(text)); }
                }
                Some(VoiceEvent::Reconnect) => {
                    c.stop_voice();
                    c.start_voice()?;
                    ready = false;
                    start = Instant::now();
                    notify(frontend, FrontendEvent::Preparing);
                }
                Some(VoiceEvent::Ready { echo_cancelled }) => {
                    ready = true;
                    c.resume_voice = talk && echo_cancelled && interrupt_enabled(frontend);
                    listening(frontend, pause);
                }
                Some(VoiceEvent::Transcript(words, generation, _, _)) if words.trim().is_empty() => {
                    c.accept_voice(generation);
                    notify(frontend, FrontendEvent::Notice("Speech unclear. Please repeat.".into()));
                }
                Some(VoiceEvent::Transcript(words, generation, _, shown)) => {
                    c.accept_voice(generation);
                    if !c.voice_pending() || stop_voice(&words) {
                        match checked_words(&words) {
                            Ok(words) => {
                                display = shown;
                                break words;
                            }
                            Err(_) => notify(frontend, FrontendEvent::Notice("Speech unclear. Please repeat.".into())),
                        }
                    }
                }
                _ if !ready && start.elapsed() >= Duration::from_secs(90) => return Err("Speech recognition timed out".into()),
                _ => std::thread::sleep(Duration::from_millis(25)),
            }
        };
        if !c.resume_voice || heard.is_none() { c.stop_voice(); }
        heard
    } else {
        listening(frontend, pause);
        voice_request(c)?
    };
    c.finish_prompt()?;
    if let (Some(words), Some(events)) = (&words, frontend) {
        events(FrontendEvent::Transcript(display.unwrap_or_else(|| words.clone())));
    }
    Ok(words)
}

#[test]
fn voice_controls_are_whole_utterances() {
    assert!(stop_voice("Stop listening."));
    assert!(stop_voice(""));
    assert!(!stop_voice("What does stop mean?"));
    assert_eq!(spoken_command("Confirm!"), "confirm");
    assert_ne!(spoken_command("Do not confirm"), "confirm");
}

fn voice_request<T: Transport>(client: &Client<T>) -> Result<Option<String>, String> {
    eprintln!("Preparing microphone. Wait for Listening.");
    let words = client.dictate()?;
    let checked = checked_words(&words)?;
    if let Some(text) = &checked { eprintln!("Heard: {text}"); }
    Ok(checked)
}

fn checked_words(words: &str) -> Result<Option<String>, String> {
    let words = words.trim();
    if stop_voice(words) {
        return Ok(None);
    }
    let mut previous = None;
    let mut repeated = 0;
    if words.len() > 2000 || words.chars().any(|ch| {
        repeated = if ch.is_alphabetic() && previous == Some(ch) { repeated + 1 } else { 0 };
        previous = Some(ch);
        ch.is_control() || repeated >= 11
    }) {
        return Err("Unusable speech transcript".into());
    }

    Ok(Some(words.to_string()))
}

#[test]
fn voice_transcripts_reject_runaway_letters_but_accept_short_corrections() {
    assert!(checked_words(&format!("चलाओ{}", "ग".repeat(60))).is_err());
    assert_eq!(checked_words("gta6").unwrap().as_deref(), Some("gta6"));
    assert_eq!(checked_words("weather").unwrap().as_deref(), Some("weather"));
}

/// Session log lines for the terminal, each with `prefix`. A run whose
/// target stays hidden logs the same refusal on every capture, so repeats
/// in a row print once with a count.
pub fn log_lines(prefix: &str, log: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut runs: Vec<(String, usize)> = Vec::new();
    for line in log {
        match runs.last_mut() {
            Some((last, n)) if *last == line => *n += 1,
            _ => runs.push((line, 1)),
        }
    }
    runs.into_iter()
        .map(|(line, n)| match n {
            1 => format!("{prefix}: {line}"),
            n => format!("{prefix}: {line} (x{n})"),
        })
        .collect()
}

/// Answer the brain until the task ends. `Ok` when it is done or the user
/// pressed Esc twice (their own stop, reported as a line); an error when the
/// brain stopped it or `budget` ran out. Polls take the remaining budget, so a
/// huge `--seconds` never overflows an `Instant`.
fn wait_for_task<T: Transport>(
    c: &mut Client<T>,
    expected_title: Option<&str>,
    mut streamed: Option<&mut usize>,
    budget: Duration,
    mut elapsed: impl FnMut() -> Duration,
    output: &mut impl FnMut(String),
    frontend: &mut Frontend<'_>,
) -> Result<(), String> {
    let mut last_frame = Duration::ZERO;
    let mut playing: Option<Playback> = None;
    let mut active_task = None;
    let mut proposal = None;
    let mut cancelled = None;
    let mut failure = None;
    loop {
        let remaining = budget.saturating_sub(elapsed());
        if remaining.is_zero() {
            break;
        }
        c.poll_user()?;
        if c.stopped() || c.voice_pending() {
            return Ok(());
        }
        let event = c.pump(remaining.min(Duration::from_millis(100)))?;
        if c.stopped() || c.voice_pending() {
            if matches!(&event, Some(BrainEvent::ConfirmRequest(_) | BrainEvent::Error(_)))
                || matches!(&event, Some(BrainEvent::TaskUpdated(t)) if t.state == "done" || t.state == "stopped") {
                c.requested_target = None;
            }
            return Ok(()); // Esc twice while a batch ran
        }
        match event {
            Some(BrainEvent::ConfirmRequest(ref request)) if c.bar && c.direct_voice
                && c.cfg.mode == Mode::Drive && c.cfg.owner_token.is_some()
                && (request.summary.starts_with("Voice: ") || request.summary.starts_with("Verify: ")) => {
                cancelled = ask_voice(c, frontend, request)?;
                if cancelled.is_some() { notify(frontend, FrontendEvent::Progress("Blocked".into())); }
                c.requested_target = None;
            }
            Some(BrainEvent::Label(l)) => {
                let clean: String = l.label.chars().filter(|c| !c.is_control()).take(40).collect();
                if !clean.is_empty() {
                    notify(frontend, FrontendEvent::Progress(clean.clone()));
                    output(clean);
                }
            }
            // Drive can pre-render locally. Only the success path after wait_for_task can play it.
            Some(BrainEvent::Say(_)) if streamed.is_some() && c.cfg.mode == Mode::Drive
                && active_task.is_some() && failure.is_none() && c.said.len() == 1 => {
                notify(frontend, FrontendEvent::PrepareSpeech(c.said[0].clone()));
            }
            Some(BrainEvent::MemoryProposed(p)) if c.learning && p.task_id > 0 &&
                active_task.as_ref().and_then(serde_json::Value::as_u64) == Some(p.task_id) => {
                proposal = Some(p);
            }
            Some(BrainEvent::TaskUpdated(t)) => {
                if t.state == "active" && expected_title.is_none_or(|title| title == t.title) && active_task.is_none() {
                    active_task = Some(t.task_id.clone());
                }
                if (expected_title.is_none() && active_task.is_none()) || active_task.as_ref() == Some(&t.task_id) {
                    match t.state.as_str() {
                        "done" => {
                            // Only a completed replan supersedes a refused, never-posted step.
                            if c.bar && c.direct_voice && cancelled.is_none() {
                                c.results.retain(|r| !crate::session::replan_error(r.error.as_deref())
                                    && !t.handled_commands.contains(&r.cmd_id));
                            }
                            if !c.results.is_empty() && c.results.iter().all(|result| result.ok &&
                                result.observed.as_ref().and_then(|v| v.get("verified")).and_then(|v| v.as_bool()) == Some(true)) {
                                notify(frontend, FrontendEvent::Progress("Done".into()));
                            }
                            if failure.is_none() && cancelled.is_none() && c.results.iter().all(|r| r.ok)
                                && let Some(p) = proposal.take() {
                                notify(frontend, FrontendEvent::Proposal(p));
                            }
                            if let Some(id) = t.task_id.as_u64() {
                                notify(frontend, FrontendEvent::TaskFinished(id));
                            }
                            if let Some(audio) = playing { finish_audio(c, frontend, audio)?; }
                            return Ok(());
                        }
                        "stopped" if cancelled.is_some() => {
                            c.said.clear();
                            c.said.push(failure.take().unwrap_or_else(|| cancelled.take().unwrap()));
                            return Ok(());
                        }
                        "stopped" => return Err(failure.unwrap_or_else(|| "task stopped".into())),
                        _ => {}
                    }
                }
            }
            // The brain refused the request before any task existed: no task
            // will ever end, so stop now with its words instead of waiting
            // out --seconds and saying "timed out".
            Some(BrainEvent::Error(e)) if REFUSED_REQUEST.contains(&e.code.as_str()) => return Err(e.message),
            // A task error precedes the final state. A recovered error must not end the turn.
            Some(BrainEvent::Error(e)) if (expected_title.is_none() || active_task.is_some()) && !e.message.trim().is_empty() => {
                failure = Some(e.message);
            }
            _ => {}
        }
        // Recheck queued Guide lines on idle polls too. The next line may arrive during playback.
        if c.cfg.mode == Mode::Guide && active_task.is_some() && failure.is_none()
            && let Some(count) = streamed.as_deref_mut() {
            if let Some(audio) = &playing {
                audio.trace_ready(c);
                match audio.finished.try_recv() {
                    Ok(Ok(())) => playing = None,
                    Ok(Err(error)) => {
                        notify(frontend, FrontendEvent::Notice(error));
                        streamed = None;
                        playing = None;
                        continue;
                    }
                    Err(_) => {}
                }
            }
            if playing.is_none() && *count < c.said.len() {
                let text = c.said[*count].clone();
                c.trace("reply", &text);
                notify(frontend, FrontendEvent::Reply(text.clone()));
                playing = Some(enqueue(frontend, &text));
                *count += 1;
            }
        }
        // A read can cross both the refresh interval and the task timeout.
        let now = elapsed();
        if now >= budget {
            break;
        }
        if now.saturating_sub(last_frame) >= Duration::from_secs(1) {
            if !c.capture_once()? && c.cfg.mode == Mode::Drive {
                return Err("Drive stopped because capture failed".into());
            }
            last_frame = elapsed();
        }
    }
    Err(TASK_TIMEOUT.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_lines_prefix_each_line_and_count_repeats() {
        // public #907: a hidden Private-mode target logs one refusal per
        // capture; the exit print says it once with a count.
        let log = [
            "no frame: NoTargetWindow",
            "no frame: NoTargetWindow",
            "brain error x: y",
            "no frame: NoTargetWindow",
        ];
        assert_eq!(
            log_lines("log", log.map(String::from)),
            [
                "log: no frame: NoTargetWindow (x2)",
                "log: brain error x: y",
                "log: no frame: NoTargetWindow",
            ]
        );
        assert!(log_lines("capture", Vec::new()).is_empty());
    }

    #[test]
    fn a_session_with_an_owner_token_needs_the_brains_matching_proof() {
        use crate::protocol::{encode, ev};
        use crate::transport::{Incoming, mem_pair};
        use serde_json::{Value, json};

        let token = "k".repeat(64);
        // `answer`: what the brain puts in owner_proof for the nonce it got.
        let start = |answer: fn(&str, &str) -> Option<String>| {
            let (transport, mut brain) = mem_pair();
            let brain_token = token.clone();
            let brain_side = std::thread::spawn(move || {
                let Ok(Some(Incoming::Text(create))) = brain.recv(Duration::from_secs(5)) else {
                    panic!("no session.create");
                };
                let create: Value = serde_json::from_str(&create).unwrap();
                let data = &create["data"];
                let nonce = data["owner_nonce"].as_str().unwrap().to_string();
                assert_eq!(nonce.len(), 64);
                assert_eq!(
                    data["owner_proof"].as_str().unwrap(),
                    owner::proof(&brain_token, owner::Role::App, &nonce),
                    "the client proves the token, never sends it"
                );
                assert!(!create.to_string().contains(&brain_token));
                let mut created = json!({"session": "s_1", "brain": "test"});
                if let Some(p) = answer(&brain_token, &nonce) {
                    created["owner_proof"] = p.into();
                }
                brain
                    .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                    .unwrap();
            });
            let mut cfg = ClientConfig::new("test");
            cfg.owner_token = Some(token.clone());
            let mut c = Client::new(cfg, transport, fakes::backends(None).0);
            let result = c.start(Duration::from_secs(5)).map(|_| ());
            brain_side.join().unwrap();
            result
        };
        assert_eq!(start(|t, n| Some(owner::proof(t, owner::Role::Brain, n))), Ok(()));
        let not_ours = Err(crate::session::NOT_OURS.to_string());
        assert_eq!(start(|_, _| None), not_ours, "a brain without the token");
        // The app's proof sent back (a replay) is not the brain's.
        assert_eq!(start(|t, n| Some(owner::proof(t, owner::Role::App, n))), not_ours);
    }

    #[test]
    fn nothing_the_brain_sends_before_its_proof_is_acted_on() {
        use crate::protocol::{encode, ev};
        use crate::transport::{Incoming, mem_pair};
        use serde_json::{Value, json};

        let token = "k".repeat(64);
        let (transport, mut brain) = mem_pair();
        let brain_token = token.clone();
        let brain_side = std::thread::spawn(move || {
            let Ok(Some(Incoming::Text(create))) = brain.recv(Duration::from_secs(5)) else {
                panic!("no session.create");
            };
            let create: Value = serde_json::from_str(&create).unwrap();
            let nonce = create["data"]["owner_nonce"].as_str().unwrap().to_string();
            // Before session.created: a click, an element query and a
            // confirmation. A brain that is not ours must not get any of them run.
            let click = json!({"cmds": [{"cmd_id": "c_1", "line": "click 10 10", "mode": "background"}]});
            brain
                .send_text(encode(ev::COMMANDS, Some("s_1"), 0.0, 1, &click))
                .unwrap();
            let query = json!({"query_id": "q_1"});
            brain
                .send_text(encode(ev::AX_QUERY, Some("s_1"), 0.0, 2, &query))
                .unwrap();
            let confirm = json!({"confirm_id": "k_1", "summary": "send it", "countdown_s": 5.0});
            brain
                .send_text(encode(ev::CONFIRM_REQUEST, Some("s_1"), 0.0, 3, &confirm))
                .unwrap();
            let proof = owner::proof(&brain_token, owner::Role::Brain, &nonce);
            let created = json!({"session": "s_1", "brain": "test", "owner_proof": proof});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 4, &created))
                .unwrap();
            // Everything the client sent after its session.create.
            let mut sent = Vec::new();
            while let Ok(Some(Incoming::Text(t))) = brain.recv(Duration::from_millis(300)) {
                sent.push(t);
            }
            sent
        });
        let (backends, h) = fakes::backends(Some(FAKE_TARGET));
        let mut cfg = ClientConfig::new("test");
        cfg.owner_token = Some(token);
        cfg.mode = Mode::Background;
        cfg.confirm = crate::safety::ConfirmPolicy::Approve;
        let mut c = Client::new(cfg, transport, backends);
        let created = c.start(Duration::from_secs(5)).unwrap();
        assert_eq!(created.session, "s_1");
        drop(c);
        let sent = brain_side.join().unwrap();
        assert!(sent.is_empty(), "nothing went back to the brain: {sent:?}");
        assert!(h.posted.borrow().is_empty(), "no input was posted");
        assert!(h.ax_reads.borrow().is_empty(), "no element table was read");
    }

    #[test]
    fn a_brain_that_serves_another_freefall_is_named_plainly() {
        use crate::session::ANOTHER_FREEFALL;
        assert!(ANOTHER_FREEFALL.starts_with("another Dew is running"));
        assert_eq!(exit_code(Err(ANOTHER_FREEFALL.into())), 3);
        assert_eq!(exit_code(Err("cannot reach the brain: refused".into())), 1);
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    /// What a stub brain received: frames, and the kinds of text messages.
    struct Received {
        frames: usize,
        kinds: Vec<String>,
    }

    /// A WebSocket brain on a free loopback port that answers
    /// `session.created` with `created` and ends any task at once.
    fn stub_brain(created: serde_json::Value) -> (String, std::thread::JoinHandle<Received>) {
        use crate::protocol::{encode, ev};
        use tungstenite::Message;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/v1/session", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            let mut got = Received {
                frames: 0,
                kinds: Vec::new(),
            };
            while let Ok(msg) = ws.read() {
                match msg {
                    Message::Binary(_) => got.frames += 1,
                    Message::Text(text) => {
                        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
                        let kind = v["type"].as_str().unwrap_or_default().to_string();
                        let reply = match kind.as_str() {
                            ev::SESSION_CREATE => Some(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created)),
                            ev::INPUT_TEXT_APPEND => {
                                let task = serde_json::json!({"task_id": 1, "state": "done", "title": "t"});
                                Some(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, 2, &task))
                            }
                            _ => None,
                        };
                        got.kinds.push(kind);
                        if let Some(reply) = reply {
                            ws.send(Message::text(reply)).unwrap();
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            got
        });
        (url, handle)
    }

    fn anthropic_brain() -> serde_json::Value {
        serde_json::json!({
            "session": "s_1", "brain": "freefall/0.2",
            "provider": "anthropic:claude-sonnet-5", "decider": "local", "stt": "off", "voice_local": false
        })
    }

    /// The hooks of a real run, with a consent gate that answers `answers`
    /// in order and records each question.
    fn real_hooks(
        path: &std::path::Path,
        answers: &[Option<&str>],
    ) -> (RunHooks, std::rc::Rc<std::cell::RefCell<Vec<String>>>) {
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = asked.clone();
        let mut answers: Vec<Option<String>> = answers.iter().rev().map(|a| a.map(String::from)).collect();
        let gate = consent::Gate::new(
            Some(path.to_path_buf()),
            false,
            Box::new(move |q: &str| {
                log.borrow_mut().push(q.to_string());
                answers.pop().flatten()
            }),
        );
        let hooks = RunHooks {
            consent: Some(gate),
            ..RunHooks::fake()
        };
        (hooks, asked)
    }

    fn consent_file(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("freefall-runner-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join(consent::FILE)
    }

    #[test]
    fn a_bare_launch_connects_and_sends_no_frame() {
        // The Linux menu entry runs `freefall` with no arguments: it used to
        // send one full-screen frame before looking at --text.
        let (url, brain) = stub_brain(anthropic_brain());
        let a = parse_args(&s(&["--brain", &url])).unwrap();
        let path = consent_file("bare");
        let (hooks, asked) = real_hooks(&path, &[]);
        let mut out = Vec::new();
        run_with_output("test", &a, fakes::backends(None).0, hooks, |l| out.push(l)).unwrap();
        let got = brain.join().unwrap();
        assert_eq!(got.frames, 0, "{out:?}");
        assert_eq!(got.kinds, [crate::protocol::ev::SESSION_CREATE]);
        assert!(
            out.iter().any(|l| l.starts_with("connected, no screen sent")),
            "{out:?}"
        );
        assert!(asked.borrow().is_empty(), "nothing to consent to");
    }

    #[test]
    fn a_real_run_names_the_recipients_and_waits_for_a_yes_before_the_first_frame() {
        let path = consent_file("ask");
        let args = |url: &str| parse_args(&s(&["--brain", url, "--text", "hi", "--seconds", "5"])).unwrap();

        // No one answers (no terminal): no frame, no request.
        let (url, brain) = stub_brain(anthropic_brain());
        let (hooks, asked) = real_hooks(&path, &[None]);
        let err = run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |_| {}).unwrap_err();
        let got = brain.join().unwrap();
        assert!(err.starts_with("no screen sent"), "{err}");
        assert_eq!(got.frames, 0);
        assert_eq!(got.kinds, [crate::protocol::ev::SESSION_CREATE]);
        assert!(asked.borrow()[0].contains("to Anthropic"), "{:?}", asked.borrow());
        assert!(!path.exists());

        // Enter: the frame and the request go out, and the yes is kept.
        let (url, brain) = stub_brain(anthropic_brain());
        let (hooks, _) = real_hooks(&path, &[Some("\n")]);
        let mut out = Vec::new();
        run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |l| out.push(l)).unwrap();
        let got = brain.join().unwrap();
        assert!(got.frames >= 1, "{out:?}");
        assert!(out.contains(&"consent: accepted for Anthropic".to_string()), "{out:?}");

        // The same recipients on the next run: no question.
        let (url, brain) = stub_brain(anthropic_brain());
        let (hooks, asked) = real_hooks(&path, &[]);
        run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |_| {}).unwrap();
        assert!(brain.join().unwrap().frames >= 1);
        assert!(asked.borrow().is_empty());

        // A hosted safety check adds OpenAI: ask again before any frame.
        let mut more = anthropic_brain();
        more["decider"] = "openai:gpt-6-luna".into();
        let (url, brain) = stub_brain(more);
        let (hooks, asked) = real_hooks(&path, &[Some("n\n")]);
        let err = run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |_| {}).unwrap_err();
        assert_eq!(err, "no screen sent: you did not accept");
        assert_eq!(brain.join().unwrap().frames, 0);
        assert!(asked.borrow()[0].contains("OpenAI is new"), "{:?}", asked.borrow());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn yes_is_a_flag() {
        assert!(parse_args(&s(&["--yes"])).unwrap().yes);
        assert!(!parse_args(&s(&[])).unwrap().yes);
    }

    #[test]
    fn a_refused_request_ends_at_once_with_the_brains_words() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let cases = [
            (
                "freefall-windows/0.2",
                "missing_key",
                "No key for OpenRouter. Run setx OPENROUTER_API_KEY <your key> in a terminal, then start Dew again.",
            ),
            (
                "freefall-linux/0.2",
                "missing_key",
                "No key for OpenRouter. Run export OPENROUTER_API_KEY=<your key>, then start Dew from that terminal.",
            ),
            (
                "freefall-linux/0.2",
                "dry_run_only",
                "The demo model only runs in dry run.",
            ),
        ];
        for (client, code, message) in cases {
            let (transport, mut brain) = mem_pair();
            let mut c = Client::new(ClientConfig::new(client), transport, fakes::backends(None).0);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            let error = json!({"code": code, "message": message});
            brain.send_text(encode(ev::ERROR, Some("s_1"), 1.0, 2, &error)).unwrap();
            // The clock stands still for a few reads: without the fix the
            // loop waits out the whole budget and says "timed out".
            let budget = Duration::from_secs(30);
            let mut clock = [0, 0, 0, 0].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, None, None, budget, || clock.next().unwrap_or(budget), &mut |_| {}, &mut None);
            assert_eq!(outcome, Err(message.to_string()), "{client} {code}");
        }
    }

    #[test]
    fn drive_listening_accepts_stop_after_long_silence() {
        use crate::backend::Input;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        struct Voice(Arc<AtomicUsize>);
        impl Input for Voice {
            fn name(&self) -> &'static str { "test" }
            fn start_voice(&mut self) -> Result<(), String> { Ok(()) }
            fn poll_voice(&self) -> Result<Option<VoiceEvent>, String> {
                Ok(Some(match self.0.fetch_add(1, Ordering::SeqCst) {
                    0 => VoiceEvent::Ready { echo_cancelled: false },
                    1 => { std::thread::sleep(Duration::from_secs(13)); VoiceEvent::Idle },
                    2 => VoiceEvent::Transcript(format!("चलाओ{}", "ग".repeat(60)), 0, false, None),
                    _ => VoiceEvent::Transcript("stop listening".into(), 0, false, None),
                }))
            }
            fn post(&mut self, _: &[crate::plan::PlannedEvent], _: Mode,
                    _: Option<crate::privacy::TargetBinding>) -> Result<&'static str, String> {
                panic!("no desktop input expected")
            }
            fn release_all(&mut self) -> Result<Vec<String>, String> { Ok(vec![]) }
        }
        let count = Arc::new(AtomicUsize::new(0));
        let (mut backends, _) = fakes::backends(None);
        backends.input = Box::new(Voice(count.clone()));
        let mut c = Client::new(ClientConfig::new("test"), crate::transport::mem_pair().0, backends);
        let mut messages = Vec::new();
        drive_talk(&mut c, Duration::from_secs(1), &mut |message| messages.push(message), &mut None, &mut Pause::default()).unwrap();
        assert!(messages.iter().any(|message| message == "Speech unclear. Please repeat."));
        assert!(count.load(Ordering::SeqCst) >= 4);
    }

    #[test]
    fn onset_cancels_audio_before_the_transcript() {
        use crate::backend::Input;
        use std::sync::atomic::Ordering;
        struct Onset;
        impl Input for Onset {
            fn name(&self) -> &'static str { "test" }
            fn voice_onset(&self) -> u64 { 1 }
            fn post(&mut self, _: &[crate::plan::PlannedEvent], _: Mode,
                    _: Option<crate::privacy::TargetBinding>) -> Result<&'static str, String> {
                panic!("no desktop input during overlap")
            }
            fn release_all(&mut self) -> Result<Vec<String>, String> { Ok(vec![]) }
        }
        let (mut backends, _) = fakes::backends(None);
        backends.input = Box::new(Onset);
        let mut c = Client::new(ClientConfig::new("test"), crate::transport::mem_pair().0, backends);
        let mut ui = |event| match event {
            FrontendEvent::Speak { done, cancel, .. } => {
                std::thread::spawn(move || {
                    for _ in 0..50 {
                        if cancel.load(Ordering::Acquire) {
                            done.send(Err("interrupted".into())).unwrap();
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                });
            }
            _ => panic!("expected cancellation without playback error"),
        };
        speak(&mut c, &mut Some(&mut ui), "Long answer").unwrap();
    }

    #[test]
    fn guide_streams_before_done_and_does_not_repeat() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;
        let (transport, mut brain) = mem_pair();
        let mut cfg = ClientConfig::new("test");
        cfg.mode = Mode::Guide;
        let mut c = Client::new(cfg, transport, fakes::backends(None).0);
        for (i, (kind, data)) in [
            (ev::SESSION_CREATED, json!({"session":"s_1","brain":"test"})),
            (ev::TASK_UPDATED, json!({"task_id":1,"state":"active","title":"read"})),
            (ev::SAY, json!({"text":"A sentence."})),
        ].iter().enumerate() {
            brain.send_text(encode(kind, Some("s_1"), 0.0, i as u64 + 1, data)).unwrap();
        }
        c.start(Duration::from_secs(1)).unwrap();
        let mut ui = |event| if let FrontendEvent::Speak { words, done, .. } = event {
            if words == "A sentence." {
                brain.send_text(encode(ev::SAY, Some("s_1"), 0.0, 4,
                    &json!({"text":"Another."}))).unwrap();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(50));
                    done.send(Ok(())).unwrap();
                });
            } else {
                assert_eq!(words, "Another.");
                done.send(Ok(())).unwrap();
                brain.send_text(encode(ev::TASK_UPDATED, Some("s_1"), 0.0, 5,
                    &json!({"task_id":1,"state":"done","title":"read"}))).unwrap();
            }
        };
        let mut streamed = 0;
        let start = Instant::now();
        wait_for_task(&mut c, None, Some(&mut streamed), Duration::from_secs(2),
            || start.elapsed(), &mut |_| {}, &mut Some(&mut ui)).unwrap();
        assert_eq!(streamed, 2);
        assert!(c.said[streamed..].is_empty());
    }

    #[test]
    fn drive_only_prepares_speech_until_success() {
        use crate::protocol::{encode, ev};
        use serde_json::json;
        for state in ["done", "stopped"] {
            let (transport, mut brain) = crate::transport::mem_pair();
            let mut cfg = ClientConfig::new("test");
            cfg.mode = Mode::Drive;
            let mut c = Client::new(cfg, transport, fakes::backends(None).0);
            for (i, (kind, data)) in [
                (ev::SESSION_CREATED, json!({"session":"s_1","brain":"test"})),
                (ev::TASK_UPDATED, json!({"task_id":1,"state":"active","title":"drive"})),
                (ev::SAY, json!({"text":"Opened."})),
                (ev::TASK_UPDATED, json!({"task_id":1,"state":state,"title":"drive"})),
            ].iter().enumerate() {
                brain.send_text(encode(kind, Some("s_1"), 0.0, i as u64 + 1, data)).unwrap();
            }
            c.start(Duration::from_secs(1)).unwrap();
            let mut prepared = Vec::new();
            let mut ui = |event| match event {
                FrontendEvent::PrepareSpeech(text) => prepared.push(text),
                FrontendEvent::Speak { .. } => panic!("unacknowledged Drive speech"),
                _ => {}
            };
            let mut streamed = 0;
            let start = Instant::now();
            let result = wait_for_task(&mut c, Some("drive"), Some(&mut streamed), Duration::from_secs(2),
                || start.elapsed(), &mut |_| {}, &mut Some(&mut ui));
            assert_eq!(result.is_ok(), state == "done");
            assert_eq!(prepared, ["Opened."]);
            assert_eq!(streamed, 0);
        }
    }

    #[test]
    fn stopped_request_keeps_the_brain_reason_for_the_active_turn() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        for expected in [Some("Open Google Chrome"), None] {
            let (transport, mut brain) = mem_pair();
            let mut c = Client::new(ClientConfig::new("test"), transport, fakes::backends(None).0);
            let reason = "Open Google Chrome did not run: Windows refused focus";
            let events = [
                (ev::SESSION_CREATED, json!({"session":"s_1", "brain":"test"})),
                (ev::TASK_UPDATED, json!({"task_id":1,"state":"active","title":"Open Google Chrome"})),
                (ev::ERROR, json!({"code":"instant","message":reason})),
                (ev::TASK_UPDATED, json!({"task_id":1,"state":"stopped","title":"Open Google Chrome"})),
            ];
            for (i, (kind, data)) in events.iter().enumerate() {
                brain.send_text(encode(kind, Some("s_1"), 0.0, i as u64 + 1, data)).unwrap();
            }
            c.start(Duration::from_secs(1)).unwrap();
            let started = Instant::now();
            let result = wait_for_task(&mut c, expected, None, Duration::from_secs(2), || started.elapsed(), &mut |_| {}, &mut None);
            assert_eq!(result, Err(reason.into()));
        }
    }

    #[test]
    fn proposals_require_negotiation_and_the_completed_active_turn() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;
        for (enabled, id, state, count) in [(true,1,"done",1),(false,1,"done",0),(true,2,"done",0),(true,1,"stopped",0)] {
            let (transport, mut brain) = mem_pair();
            let mut c = Client::new(ClientConfig::new("test"), transport, fakes::backends(None).0);
            c.learning = enabled;
            let note = json!({"proposal_id":"a".repeat(32),"task_id":id,"body":"Keep replies short",
                              "kind":"preference","topic_key":"reply_length","sensitive":false});
            for (i,(kind,data)) in [
                (ev::SESSION_CREATED,json!({"session":"s_1","brain":"test"})),
                (ev::TASK_UPDATED,json!({"task_id":1,"state":"active","title":"Keep replies short"})),
                (ev::MEMORY_PROPOSED,note),
                (ev::TASK_UPDATED,json!({"task_id":1,"state":state,"title":"Keep replies short"}))
            ].into_iter().enumerate(){
                brain.send_text(encode(kind, Some("s_1"), 0.0, i as u64+1, &data)).unwrap();
            }
            c.start(Duration::from_secs(1)).unwrap();
            let mut seen = 0;
            let mut ui = |e| if matches!(e, FrontendEvent::Proposal(_)) { seen+=1 };
            let start = Instant::now();
            let result = wait_for_task(&mut c, None, None, Duration::from_secs(1), ||start.elapsed(), &mut |_|{}, &mut Some(&mut ui));
            assert_eq!(result.is_ok(),state=="done");
            assert_eq!(seen,count);
            assert!(!c.log.join("").contains("Keep replies"));
        }
    }

    #[test]
    fn interrupted_task_updates_cannot_end_the_correction() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        for state in ["done", "stopped"] {
            let (transport, mut brain) = mem_pair();
            let mut c = Client::new(ClientConfig::new("test"), transport, fakes::backends(None).0);
            let created = json!({"session":"s_1", "brain":"test"});
            brain.send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created)).unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            for (i, (id, task_state)) in [(1, "stopped"), (2, "active"), (1, "done"), (2, state)]
                .into_iter().enumerate()
            {
                let task = json!({"task_id":id, "state":task_state, "title":"same request","handled_commands":["uia failed"]});
                brain.send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, i as u64 + 2, &task)).unwrap();
            }
            c.bar = true;
            c.direct_voice = true;
            for error in ["uia failed", "stale_target", "off_target_window: foreground changed since the frame", "Approval expired: target changed"] {
                c.results.push(crate::protocol::CommandResult {
                    cmd_id: error.into(), ok: false, at: 1., error: Some(error.into()), observed: None,
                });
            }
            let started = Instant::now();
            let result = wait_for_task(&mut c, Some("same request"), None, Duration::from_secs(2), || started.elapsed(), &mut |_| {}, &mut None);
            assert_eq!(result, if state == "done" { Ok(()) } else { Err("task stopped".into()) });
            assert_eq!(c.results.len(), if state == "done" { 1 } else { 4 });
            assert_eq!(c.results.last().unwrap().error.as_deref(), Some("Approval expired: target changed"));
        }
    }

    #[test]
    fn refresh_only_while_the_task_is_pending() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let check = |states: &[&str], seconds, expected, frames| {
            let (transport, mut brain) = mem_pair();
            let (backends, h) = fakes::backends(Some(FAKE_TARGET));
            let mut cfg = ClientConfig::new("test");
            cfg.scope = CaptureScope::Private {
                display: 1,
                binding: FAKE_TARGET,
                name: "Fixture".into(),
            };
            let mut c = Client::new(cfg, transport, backends);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            c.capture_once().unwrap();
            for (i, state) in states.iter().enumerate() {
                let task = json!({"task_id": 1, "state": state, "title": "test"});
                brain
                    .send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, i as u64 + 2, &task))
                    .unwrap();
            }
            // The first read reaches the one-second refresh boundary.
            let budget = Duration::from_secs(seconds);
            let mut clock = [0, 1, 1, 1].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, None, None, budget, || clock.next().unwrap_or(budget), &mut |_| {}, &mut None);
            assert_eq!(outcome, expected);
            assert_eq!(*h.grabs.borrow(), frames);
            assert_eq!(h.ax_reads.borrow().len(), frames as usize);
        };
        check(&["done"], u64::MAX, Ok(()), 1);
        check(&["stopped"], 2, Err("task stopped".into()), 1);
        check(&["active"], 1, Err(TASK_TIMEOUT.into()), 1);
        check(&["active", "done"], 2, Ok(()), 2);
    }

    #[test]
    fn drive_requires_real_task_and_explicit_permission() {
        let mut args = s(&["--mode", "drive", "--text", "open notepad"]);
        assert!(parse_for_client(&args, true).is_ok());
        assert!(parse_for_client(&args, false).is_err());
        for flag in ["--yes", "--fake"] {
            args.push(flag.into());
            assert!(parse_for_client(&args, true).is_err());
            args.pop();
        }
    }

    #[test]
    fn dry_run_is_the_default_and_drive_is_refused() {
        let a = parse_args(&s(&["--fake", "--text", "hi"])).unwrap();
        assert_eq!(
            (a.mode, a.fake, a.brain.as_str()),
            (Mode::DryRun, true, DEFAULT_BRAIN_URL)
        );
        assert!(parse_args(&s(&["--text", "  "])).is_err());
        assert!(parse_args(&s(&["--mode", "drive"])).is_err());
        assert!(
            parse_args(&s(&["--mode", "background"]))
                .unwrap_err()
                .contains("--private"),
            "full screen binds no app, so background could never act"
        );
        for mode in ["dry-run", "guide"] {
            assert!(parse_args(&s(&["--mode", mode])).is_ok(), "{mode} needs no --private");
        }
        assert!(parse_args(&s(&["--mode"])).is_err());
        assert!(parse_args(&s(&["--bogus"])).is_err());
        assert_eq!(
            parse_args(&s(&["--mode", "background", "--private", "FixtureApp"]))
                .unwrap()
                .private
                .as_deref(),
            Some("FixtureApp")
        );
    }
}
