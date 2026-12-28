//! End to end on a real Windows desktop (the windows-latest runner): the real
//! backends against the Win32 fixture app and the real brain with a scripted
//! fake model. Private mode, background mode: the client reads the fixture's
//! UI Automation tree, the scripted planner types into the Name field and
//! presses the button by element number, and the fixture reports the press.
//! Also: a full-screen frame, and the hooks seeing Esc twice.
//!
//! These inject input and capture the screen, so they only run when
//! FREEFALL_WINDOWS_E2E=1 (CI sets it); elsewhere they return at once. With
//! it set, the Private-mode test needs FREEFALL_PYTHON pointing at a Python
//! with the brain installed, and fails without it rather than skipping.
#![cfg(windows)]

use std::cell::RefCell;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use freefall_client_core::backend::{Accessibility, AxAction, Capture, Frame};
use freefall_client_core::privacy::{self, AxNode, CapturePlan, CaptureScope, TargetBinding, WindowInfo};
use freefall_client_core::protocol::{AxElement, BrainEvent, DisplayInfo, Mode};
use freefall_client_core::safety::{Decision, InputArbiter};
use freefall_client_core::transport::WsTransport;
use freefall_client_core::{Client, ClientConfig};
use freefall_windows::{CLIENT_NAME, win};

const SECRET: &str = "fixture-secret-7f3a";

fn enabled() -> bool {
    if std::env::var("FREEFALL_WINDOWS_E2E").as_deref() != Ok("1") {
        eprintln!("skipped: set FREEFALL_WINDOWS_E2E=1 on a Windows desktop you can give to the test");
        return false;
    }
    true
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

struct Proc(Child);

impl Drop for Proc {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn lines(child: &mut Child) -> Receiver<String> {
    let (tx, rx) = channel();
    let out = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// The real brain with the scripted fake model, reading its replies from `script`.
/// Only called once `enabled()`: with FREEFALL_WINDOWS_E2E=1 a missing
/// FREEFALL_PYTHON fails the test, so a CI step without it cannot pass by
/// skipping.
fn brain(script: &PathBuf) -> (Proc, String) {
    let python = std::env::var("FREEFALL_PYTHON")
        .expect("FREEFALL_WINDOWS_E2E=1 needs FREEFALL_PYTHON: a Python with the brain installed");
    let root = repo();
    let data = root.join(".scratch").join("fake-brain-windows");
    std::fs::create_dir_all(&data).unwrap();
    let mut child = Command::new(python)
        .arg(root.join("clients").join("scripts").join("fake_brain.py"))
        .args(["--provider", "fake:scripted", "--data-dir"])
        .arg(&data)
        .current_dir(&root)
        .env("FREEFALL_FAKE_SCRIPT_FILE", script)
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start the fake brain");
    let rx = lines(&mut child);
    let line = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("fake brain printed no port");
    let port = line
        .trim()
        .strip_prefix("PORT ")
        .unwrap_or_else(|| panic!("fake brain said {line:?}"))
        .to_string();
    (Proc(child), format!("ws://127.0.0.1:{port}/v1/session"))
}

struct Fixture {
    _proc: Proc,
    pid: u32,
    out: Receiver<String>,
}

fn fixture() -> Fixture { named_fixture("") }

fn named_fixture(name: &str) -> Fixture {
    let mut child = Command::new(env!("CARGO_BIN_EXE_freefall-fixture"))
        .env("DEW_FIXTURE_BUTTON", name)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the fixture");
    let out = lines(&mut child);
    let ready = out.recv_timeout(Duration::from_secs(10)).expect("fixture not ready");
    let pid = ready
        .strip_prefix("ready pid=")
        .and_then(|p| p.parse().ok())
        .unwrap_or_else(|| panic!("{ready:?}"));
    Fixture {
        _proc: Proc(child),
        pid,
        out,
    }
}

/// Records every tree the real backend returns.
struct RecordingAx {
    inner: Box<dyn Accessibility>,
    trees: Rc<RefCell<Vec<Vec<AxNode>>>>,
    reads: Rc<RefCell<Vec<TargetBinding>>>,
}

impl Accessibility for RecordingAx {
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.reads.borrow_mut().push(target);
        let t = self.inner.tree(target, region, frame)?;
        self.trees.borrow_mut().push(t.clone());
        Ok(t)
    }
    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        self.inner.act(target, element, action)
    }
}

/// Owner, width and height of one captured frame.
type FrameRecord = (Option<TargetBinding>, u32, u32);

/// Records the owner and size of every frame.
struct RecordingCapture {
    inner: Box<dyn Capture>,
    frames: Rc<RefCell<Vec<FrameRecord>>>,
}

impl Capture for RecordingCapture {
    fn displays(&self) -> Vec<DisplayInfo> {
        self.inner.displays()
    }
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        self.inner.display_bounds(display)
    }
    fn windows(&self) -> Vec<WindowInfo> {
        self.inner.windows()
    }
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        let f = self.inner.grab(display, plan)?;
        assert_eq!(&f.jpeg[..2], &[0xFF, 0xD8], "a JPEG");
        self.frames.borrow_mut().push((f.owner, f.width, f.height));
        Ok(f)
    }
}

fn values(nodes: &[AxNode], out: &mut Vec<String>) {
    for n in nodes {
        out.extend(n.value.clone());
        out.extend(n.title.clone());
        out.extend(n.label.clone());
        values(&n.children, out);
    }
}

#[test]
fn private_background_session_types_and_presses_through_ui_automation() {
    if !enabled() {
        return;
    }
    let script = repo().join(".scratch").join("windows-e2e-script.txt");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(&script, "done \"nothing yet\"\n").unwrap();
    let (_brain, url) = brain(&script);
    win::init().unwrap();
    let fx = fixture();

    let deadline = Instant::now() + Duration::from_secs(10);
    let target = loop {
        match win::find_target("freefall-fixture") {
            Ok(t) => break t,
            Err(e) if Instant::now() > deadline => panic!("{e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    assert_eq!(target.pid, fx.pid);

    // A Background session: focus-stealing UIA actions are refused (#747);
    // typing (SetValue) and pressing (Invoke) still run.
    let mut b = win::backends(Some(target), true).unwrap();
    let trees = Rc::new(RefCell::new(Vec::new()));
    let reads = Rc::new(RefCell::new(Vec::new()));
    let frames = Rc::new(RefCell::new(Vec::new()));
    b.ax = Box::new(RecordingAx {
        inner: b.ax,
        trees: trees.clone(),
        reads: reads.clone(),
    });
    b.capture = Box::new(RecordingCapture {
        inner: b.capture,
        frames: frames.clone(),
    });

    let mut cfg = ClientConfig::new(CLIENT_NAME);
    cfg.mode = Mode::Background;
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: target,
        name: "freefall-fixture".into(),
    };
    assert_eq!(cfg.platform.as_deref(), Some("windows"));
    let t = WsTransport::connect(&url, Duration::from_secs(5)).unwrap();
    let mut c = Client::new(cfg, t, b);
    c.start(Duration::from_secs(10)).unwrap();
    assert!(c.capture_once().unwrap(), "first Private-mode frame: {:?}", c.log);

    // Number the elements exactly as the client did, then script the planner.
    let (owner, w, h) = *frames.borrow().last().unwrap();
    assert_eq!(owner, Some(target), "Private-mode frames come from the target only");
    let tree = trees.borrow().last().unwrap().clone();
    let (table, _) = privacy::element_table(&tree, target, [w, h]);
    let field = table
        .iter()
        .find(|e| e.role == "field")
        .unwrap_or_else(|| panic!("no field in {table:?}"));
    let button = table
        .iter()
        .find(|e| e.title.as_deref() == Some("Press me"))
        .unwrap_or_else(|| panic!("no button in {table:?}"));
    assert_eq!(
        table.iter().filter(|e| e.role == "field").count(),
        1,
        "the password field is never listed: {table:?}"
    );
    std::fs::write(
        &script,
        format!(
            "type #{} \"hello from freefall\"\npress #{}\ndone \"typed and pressed\"\n",
            field.n.unwrap(),
            button.n.unwrap()
        ),
    )
    .unwrap();

    c.send_text("fill in the name and press the button").unwrap();
    let deadline = Instant::now() + Duration::from_secs(40);
    let mut last = Instant::now();
    loop {
        assert!(
            Instant::now() < deadline,
            "task did not finish: {:?} {:?}",
            c.results,
            c.log
        );
        if let Some(BrainEvent::TaskUpdated(t)) = c.pump(Duration::from_millis(100)).unwrap()
            && t.state == "done"
        {
            break;
        }
        if last.elapsed() > Duration::from_millis(500) {
            c.capture_once().unwrap();
            last = Instant::now();
        }
    }
    let via: Vec<String> = c
        .results
        .iter()
        .map(|r| r.observed.as_ref().map(|o| o["via"].to_string()).unwrap_or_default())
        .collect();
    assert!(c.results.iter().all(|r| r.ok), "{:?}", c.results);
    assert!(via.iter().any(|v| v.contains("ax-value")), "{via:?}");
    assert!(via.iter().any(|v| v.contains("ax-press")), "{via:?}");
    let pressed = fx
        .out
        .recv_timeout(Duration::from_secs(5))
        .expect("the fixture saw no press");
    assert_eq!(pressed, "pressed name=hello from freefall");
    assert!(matches!(fx.out.recv_timeout(Duration::from_millis(500)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)), "expected exactly one press");

    // Privacy: the secret never left the client, nothing else was read.
    let mut seen = Vec::new();
    for t in trees.borrow().iter() {
        values(t, &mut seen);
    }
    assert!(
        !seen.iter().any(|v| v.contains(SECRET)),
        "the password field was read: {seen:?}"
    );
    assert!(reads.borrow().iter().all(|r| *r == target));
    assert!(frames.borrow().iter().all(|(o, _, _)| *o == Some(target)));
}

#[test]
fn full_screen_capture_sends_the_primary_display() {
    if !enabled() {
        return;
    }
    // Each step is logged first, so a crash in native code names its call.
    eprintln!("capture e2e: backends");
    win::init().unwrap();
    let mut b = win::backends(None, false).unwrap();
    let bounds = b.capture.display_bounds(1).unwrap();
    eprintln!("capture e2e: display 1 is {bounds:?}, grabbing");
    let plan = privacy::plan_capture(&CaptureScope::FullScreen { display: 1 }, bounds, &[]).unwrap();
    let f = b.capture.grab(1, &plan).unwrap();
    eprintln!("capture e2e: frame {}x{}", f.width, f.height);
    assert_eq!(&f.jpeg[..2], &[0xFF, 0xD8]);
    assert_eq!(f.owner, None);
    assert!(f.width as f64 <= bounds[2] && f.width <= 1920 && f.height > 0);
}

#[test]
fn the_hooks_see_the_users_escape_twice_and_ignore_the_agents() {
    if !enabled() {
        return;
    }
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_ESCAPE,
    };
    let monitor = win::monitor::Monitor::start().unwrap();
    let esc = |extra: usize| {
        let key = |flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_ESCAPE,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: extra,
                },
            },
        };
        let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
        // SAFETY: two initialized keyboard records.
        unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
        std::thread::sleep(Duration::from_millis(50));
    };
    // The agent's own Esc (tagged) twice: ignored.
    esc(freefall_windows::keys::EXTRA_INFO);
    esc(freefall_windows::keys::EXTRA_INFO);
    std::thread::sleep(Duration::from_millis(200));
    let mut a = InputArbiter::new();
    let decisions: Vec<Decision> = monitor.drain().into_iter().map(|e| a.observe(e, true)).collect();
    assert!(!decisions.is_empty(), "the hooks saw nothing");
    assert!(decisions.iter().all(|d| *d == Decision::Ignore), "{decisions:?}");
    // The same keys untagged (as if the user pressed them): Esc twice stops everything.
    esc(0);
    esc(0);
    std::thread::sleep(Duration::from_millis(200));
    let decisions: Vec<Decision> = monitor.drain().into_iter().map(|e| a.observe(e, true)).collect();
    assert!(decisions.contains(&Decision::KillAll), "{decisions:?}");
}

/// Drive mode is not reachable from the binary yet (runner.rs refuses it);
/// this drives the real input backend directly on the runner's desktop.
#[test]
fn drive_holds_are_tracked_released_and_kept_on_the_target() {
    if !enabled() {
        return;
    }
    use freefall_client_core::plan::PlannedEvent;
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    win::init().unwrap();
    let fx = fixture();
    let deadline = Instant::now() + Duration::from_secs(10);
    let target = loop {
        match win::find_target("freefall-fixture") {
            Ok(t) => break t,
            Err(e) if Instant::now() > deadline => panic!("{e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    assert_eq!(target.pid, fx.pid);
    let mut b = win::backends(Some(target), false).unwrap();
    // SAFETY: reads key state only.
    let lshift_down = || unsafe { GetAsyncKeyState(0xA0) } < 0;

    // Full screen drive: hold shift, then a second post is not blocked by
    // the agent's own shift (the modifier guard leaves it out).
    let hold = [PlannedEvent::KeyDown { key: "shift".into() }];
    assert_eq!(b.input.post(&hold, Mode::Drive, None).unwrap(), "hid-events");
    assert!(lshift_down());
    assert_eq!(b.input.held(), ["shift"]);
    assert!(
        b.input
            .post(&[PlannedEvent::Sleep { ms: 1 }], Mode::Drive, None)
            .is_ok(),
        "own hold is not the user's"
    );
    // Esc twice, takeover and exit all go through release_all.
    assert_eq!(b.input.release_all().unwrap(), ["shift"]);
    assert!(!lshift_down(), "shift is up again");
    assert!(b.input.held().is_empty());

    // Private mode drive: a point far outside the fixture's window is refused
    // before anything is sent (the fixture sits at 120,120, 440x200).
    // The integration harness cannot start the standalone --terra-pointer helper.
    // Position the cursor directly so the real click guard runs before any input.
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};
    let mut original = POINT::default();
    // SAFETY: valid output pointer and screen coordinates on the test desktop.
    unsafe {
        GetCursorPos(&mut original).unwrap();
        SetCursorPos(5, 5).unwrap();
    }
    let away = [PlannedEvent::MouseDown {
        button: freefall_client_core::lines::Button::Left,
    }];
    let result = b.input.post(&away, Mode::Drive, Some(target));
    // SAFETY: restore the test desktop position before asserting the result.
    unsafe { SetCursorPos(original.x, original.y).unwrap() };
    assert_eq!(result.unwrap_err(), "off_target_window");
    assert!(b.input.held().is_empty(), "nothing went down");
}

#[test]
fn guide_cues_keep_focus_and_skip_passwords() {
    if !enabled() {
        return;
    }
    use freefall_client_core::plan::Mapping;
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow};
    win::init().unwrap();
    let fx = fixture();
    let target = win::find_target("freefall-fixture").unwrap();
    assert_eq!(fx.pid, target.pid);
    let mut b = win::backends(Some(target), false).unwrap();
    let m = Mapping {
        region: [120., 120., 440., 200.],
        frame: [440, 200],
    };
    b.ax.tree(target, m.region, m.frame).unwrap();
    let state = || {
        let mut cursor = POINT::default();
        // SAFETY: read-only cursor and foreground checks.
        unsafe {
            GetCursorPos(&mut cursor).unwrap();
            (cursor, GetForegroundWindow())
        }
    };
    let before = state();
    assert!(b.ax.guide("circle 155 70 8", &m, target).is_err());
    for line in [
        "point 155 125 \"Button\"",
        "circle 155 125 10",
        "highlight 105 112 120 25",
        "arrow 130 120 160 130",
        "clear",
    ] {
        b.ax.guide(line, &m, target).unwrap_or_else(|e| panic!("{line}: {e}"));
        assert_eq!(state(), before);
    }
}

// Exercise only the fixture's UIA Invoke pattern. Never post global pointer or keyboard input.
#[test]
fn drive_review_counts_only_permitted_fixture_presses() {
    if !enabled() { return; }
    win::init().unwrap();
    for name in ["Search", "Next", "Settings", "Cancel", "Send"] {
        let fx = named_fixture(name);
        let target = win::find_target("freefall-fixture").unwrap();
        assert_eq!(target.pid, fx.pid);
        let mut b = win::backends(Some(target), false).unwrap();
        let read = |ax: &mut dyn Accessibility| {
            let tree = ax.tree(target, [0.,0.,4096.,4096.], [4096,4096]).unwrap();
            privacy::element_table(&tree, target, [4096,4096]).0.into_iter()
                .find(|el| el.role == "button" && el.title.as_deref() == Some(name)).unwrap()
        };
        let el = read(b.ax.as_mut());
        let decision = Command::new(std::env::var("FREEFALL_PYTHON").unwrap())
            .env("DEW_WINDOWS_HOST","1").env("FREEFALL_TERRA_PORTABLE","1")
            .args(["-I","-B","-c",r#"
import asyncio, json, sys
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock
from freefall.server.dispatch import WireGate
from freefall.config import Config
from freefall.safety.gate import TypedLine
from freefall.commands import parse_line
el = json.loads(sys.argv[1])
async def run():
    for answer in ['denied','target_changed',True]:
        s = SimpleNamespace(cfg=Config(), mode='drive', platform='windows', owner=True,
            held=set(),state={},typed_line=TypedLine(),cmd_id='c1',label=AsyncMock(),
            request=AsyncMock(return_value=answer),emit=AsyncMock(),trace_bar=Mock())
        gate = WireGate(s, None)
        gate.terra_request = 'click ' + el['title']
        cmd = parse_line('press #1',elements={1:el})
        verdict = await gate.check(cmd)
        sensitive = el['title']=='Send'
        assert s.request.await_count == int(sensitive)
        if sensitive and answer is not True:
            assert verdict.action=='deny' and gate.failure_code==answer
        else:
            assert verdict.action=='allow'
            print('once')
            return
asyncio.run(run())
"#]).arg(serde_json::to_string(&el).unwrap()).output().unwrap();
        assert!(decision.status.success(), "{}", String::from_utf8_lossy(&decision.stderr));
        assert_eq!(String::from_utf8_lossy(&decision.stdout).trim(), "once");
        assert_eq!(read(b.ax.as_mut()), el);
        b.ax.act(target, &el, &AxAction::Press).unwrap();
        assert_eq!(fx.out.recv_timeout(Duration::from_secs(3)).unwrap(), "pressed name=");
        assert!(fx.out.recv_timeout(Duration::from_millis(150)).is_err());
    }
}

#[test]
fn visual_fixture_click_counts_one_effect() {
    if !enabled() { return; }
    use freefall_client_core::{lines, plan};
    win::init().unwrap();
    let fx = named_fixture("Search");
    let target = win::find_target("freefall-fixture").unwrap();
    assert_eq!(target.pid, fx.pid);
    let mut b = win::backends(None, false).unwrap();
    let region = b.capture.display_bounds(1).unwrap();
    let capture = privacy::plan_capture(&CaptureScope::FullScreen { display: 1 }, region, &[]).unwrap();
    let frame = b.capture.grab(1, &capture).unwrap();
    let map = plan::Mapping { region, frame: [frame.width, frame.height] };
    let before = b.capture.desktop_view(1, false).unwrap();
    // Supply the scripted planner with physical pixels even on a scaled desktop.
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetDlgItem, GetWindowRect};
    let mut rect = windows::Win32::Foundation::RECT::default();
    // SAFETY: read-only fixture queries with a valid output buffer.
    unsafe {
        let hwnd = FindWindowW(windows::core::w!("FreefallFixture"), None).unwrap();
        GetWindowRect(GetDlgItem(Some(hwnd), 3).unwrap(), &mut rect).unwrap();
    }
    let x = (((rect.left + rect.right) as f64 / 2. - region[0]) * frame.width as f64 / region[2]) as i64;
    let y = (((rect.top + rect.bottom) as f64 / 2. - region[1]) * frame.height as f64 / region[3]) as i64;
    let line = format!("click {x} {y}");
    let result = Command::new(std::env::var("FREEFALL_PYTHON").unwrap())
        .env("DEW_WINDOWS_HOST", "1").env("FREEFALL_TERRA_PORTABLE", "1")
        .args(["-I", "-B", "-c", r#"
import asyncio, sys
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock
from freefall.commands import parse_line
from freefall.config import Config
from freefall.safety.gate import TypedLine
from freefall.server.dispatch import WireGate
from freefall.types import Frame
s = SimpleNamespace(cfg=Config(), mode="drive", platform="windows", owner=True, local=False,
    target_app=None, capture_mode="screen", held=set(), state={}, typed_line=TypedLine(),
    cmd_id="c1", label=AsyncMock(), request=AsyncMock(), emit=AsyncMock(), trace_bar=Mock())
g = WireGate(s, None)
g.terra_request = "Open Chrome"
v = asyncio.run(g.check(parse_line(sys.argv[1]), Frame(b"", 1920, 1080, 0), "Task: Open Chrome"))
assert v.action == "allow" and s.request.await_count == 0
"#, &line]).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let live = b.capture.desktop_view(1, true).unwrap();
    assert!(before.matches(&live, (x, y), &map));
    let events = plan::plan(&lines::parse(&line).unwrap(), &map).unwrap();
    // Confine all native messages to the disposable fixture on a shared test machine.
    assert_eq!(b.input.post(&events, Mode::Background, Some(target)).unwrap(), "pid-events");
    assert_eq!(fx.out.recv_timeout(Duration::from_secs(3)).unwrap(), "pressed name=");
    assert!(fx.out.recv_timeout(Duration::from_millis(150)).is_err());
}
