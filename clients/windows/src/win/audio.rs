//! Local Windows speech only. The microphone process exits before playback.
use super::monitor;
use std::io::{BufRead, BufReader, IsTerminal, Write};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Speech::{ISpVoice, SPF_ASYNC, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK, SpVoice};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::{HSTRING, PCWSTR};

const LISTEN: &str = include_str!("listen.ps1");

fn interrupted(esc: u64) -> bool {
    monitor::escapes() != esc || monitor::user_input_count() == u64::MAX
}

pub fn dictate(worker: &Mutex<Option<ParakeetWorker>>) -> Result<String, String> {
    #[cfg(test)]
    if tests::SCRIPT.with(|s| !s.borrow().is_empty()) {
        let words = tests::SCRIPT
            .with(|s| s.borrow_mut().pop_front())
            .ok_or("Unexpected microphone request in test")?;
        return tests::synthetic(words);
    }
    #[cfg(test)]
    return Err("Unexpected microphone request in test".into());
    #[cfg(not(test))]
    {
        if std::env::var("FREEFALL_TERRA_PORTABLE").as_deref() == Ok("1") {
            let mut slot = worker.lock().map_err(|_| "Voice worker lock failed")?;
            if slot.is_none() {
                *slot = Some(ParakeetWorker::start()?);
            }
            let result = slot.as_mut().expect("worker started").listen();
            if result.is_err() {
                *slot = None;
            }
            result
        } else {
            listen(LISTEN).map_err(|e| e.to_string())
        }
    }
}

pub struct ParakeetWorker {
    child: std::process::Child,
    lines: mpsc::Receiver<(String, u64)>,
    onset: Arc<AtomicU64>,
    ready: Arc<AtomicBool>,
}

impl ParakeetWorker {
    pub(super) fn start() -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let root = exe
            .parent()
            .and_then(|p| p.parent())
            .ok_or("Portable directory not found")?;
        let python = crate::brain::bundled_python(&exe).ok_or("Bundled Python not found")?;
        let runtime = root.join("voice-runtime");
        let model = root.join("voice-models").join("parakeet-v3");
        if !runtime.is_dir() || !model.is_dir() {
            return Err("Parakeet runtime or model is missing".into());
        }
        let bootstrap = "import os,sys;sys.path.insert(0,os.environ['FREEFALL_PARAKEET_RUNTIME']);from freefall.audio.windows_parakeet import main;main()";
        let mut child = Command::new(python)
            .args(["-I", "-u", "-c", bootstrap])
            .env("FREEFALL_PARAKEET_RUNTIME", runtime)
            .env("FREEFALL_PARAKEET_MODEL", model)
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let stdout = child.stdout.take().ok_or("Voice output unavailable")?;
        let (tx, lines) = mpsc::channel();
        let onset = Arc::new(AtomicU64::new(0));
        let signal = onset.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if line == r#"{"onset":true}"# {
                    signal.fetch_add(1, Ordering::Release);
                    continue;
                }
                if tx.send((line, signal.load(Ordering::Acquire))).is_err() {
                    break;
                }
            }
            signal.store(u64::MAX, Ordering::Release);
        });
        let ready = Arc::new(AtomicBool::new(false));
        let listening = ready.clone();
        let stderr = child.stderr.take().ok_or("Voice status unavailable")?;
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                match String::from_utf8_lossy(&line).trim_matches(['\0', '\r']) {
                    "READY" => {
                        listening.store(true, Ordering::Release);
                        eprintln!("Listening... Speak now.");
                    }
                    "FALLBACK" => eprintln!("GPU unavailable. Using local CPU speech recognition."),
                    "LOG_FAILED" => eprintln!("Could not write the local voice log."),
                    _ => {}
                }
            }
        });
        Ok(Self { child, lines, onset, ready })
    }

    pub(super) fn start_stream(&mut self) -> Result<(), String> {
        self.send(r#"{"stream":true}"#)
    }

    pub(super) fn onset(&self) -> u64 {
        self.onset.load(Ordering::Acquire)
    }

    pub(super) fn poll(&self) -> Result<Option<freefall_client_core::backend::VoiceEvent>, String> {
        use freefall_client_core::backend::VoiceEvent;
        if self.ready.swap(false, Ordering::AcqRel) {
            return Ok(Some(VoiceEvent::Ready));
        }
        match self.lines.try_recv() {
            Ok((line, generation)) => {
                let value: serde_json::Value = serde_json::from_str(&line).map_err(|_| "Invalid voice response")?;
                if let Some(words) = value.get("text").and_then(|v| v.as_str()) {
                    Ok(Some(VoiceEvent::Transcript(words.into(), generation)))
                } else if value["idle"] == true {
                    Ok(Some(VoiceEvent::Idle))
                } else {
                    Err("Local speech recognition failed".into())
                }
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err("Voice worker stopped".into()),
        }
    }

    fn listen(&mut self) -> Result<String, String> {
        self.request("{}")
    }

    fn send(&mut self, request: &str) -> Result<(), String> {
        let stdin = self.child.stdin.as_mut().ok_or("Voice input unavailable")?;
        writeln!(stdin, "{request}")
            .and_then(|_| stdin.flush())
            .map_err(|e| e.to_string())
    }

    fn request(&mut self, request: &str) -> Result<String, String> {
        let esc = monitor::escapes();
        self.send(request)?;
        let start = Instant::now();
        loop {
            if interrupted(esc) {
                return Err("Listening stopped".into());
            }
            if start.elapsed() > Duration::from_secs(90) {
                return Err("Speech recognition timed out".into());
            }
            match self.lines.recv_timeout(Duration::from_millis(50)) {
                Ok((line, _)) => {
                    if interrupted(esc) {
                        return Err("Listening stopped".into());
                    }
                    let result: serde_json::Value =
                        serde_json::from_str(&line).map_err(|_| "Invalid voice response")?;
                    if let Some(text) = result.get("text").and_then(|v| v.as_str()) {
                        return Ok(text.to_string());
                    }
                    return Err("Local speech recognition failed".into());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("Voice worker stopped".into()),
            }
        }
    }
}

impl Drop for ParakeetWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn listen(script: &str) -> std::io::Result<String> {
    let root = std::env::var_os("SystemRoot").ok_or_else(|| std::io::Error::other("Missing Windows directory"))?;
    let esc = monitor::escapes();
    let mut child =
        Command::new(std::path::PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
    // A hidden PowerShell process cannot reliably write to the parent console.
    let status = child.stderr.take().expect("piped stderr");
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(status).lines().map_while(Result::ok) {
            match line.trim() {
                "RETRY" => eprintln!("Speech unclear. Listening again... Please repeat."),
                "READY" => eprintln!("Listening... Speak now."),
                "UNCLEAR" => return true,
                "LOG_FAILED" => eprintln!("Could not write the local voice log."),
                "SILENCE" => eprintln!("No speech detected in 12 seconds. Check your default microphone."),
                _ => {}
            }
        }
        false
    });
    let start = Instant::now();
    while child.try_wait()?.is_none() {
        if interrupted(esc) || start.elapsed() > Duration::from_secs(45) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            eprintln!("Listening stopped by Esc or timeout.");
            return Ok(String::new());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let result = child.wait_with_output()?;
    let unclear = reader.join().unwrap_or(false);
    if !result.status.success() {
        return Err(std::io::Error::other(
            "Check your Windows microphone and English (US) speech pack",
        ));
    }
    if unclear {
        eprintln!("Speech unclear. Nothing sent.");
        if !interrupted(esc) && std::io::stdin().is_terminal() {
            eprintln!("Type your response instead, or press Enter to stop:");
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            return Ok(line.trim().to_string());
        }
        return Ok(String::new());
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_string())
}

/// Keeps one model loaded on the speech thread, with SAPI recovery before playback.
#[derive(Default)]
pub(super) struct BarVoice {
    engine: Option<(std::process::Child, mpsc::Receiver<String>)>,
    use_sapi: bool,
    turn: u64,
    cloud: bool,
}

impl BarVoice {
    pub(super) fn new(cloud: bool) -> Self {
        Self { cloud, turn: 0, use_sapi: false, engine: None }
    }

    fn start(cloud: bool) -> Option<(std::process::Child, mpsc::Receiver<String>)> {
        let exe = std::env::current_exe().ok()?;
        let root = exe.parent()?.parent()?;
        let runtime = root.join("tts-runtime");
        let model = root.join("voice-models/kokoro");
        if !runtime.is_dir() || !model.join("kokoro-v1.0.int8.onnx").is_file()
            || !model.join("voices-v1.0.bin").is_file() {
            return None;
        }
        let mut child = Command::new(crate::brain::bundled_python(&exe)?)
            .args(["-I", "-B", "-u", "-X", "utf8", "-c", include_str!("../../../../src/freefall/audio/windows_tts.py")])
            .arg(runtime).arg(model).arg(if cloud { "cloud" } else { "local" })
            .creation_flags(0x08000000)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
            .spawn().ok()?;
        let out = child.stdout.take().expect("piped audio status");
        let (tx, rx) = mpsc::sync_channel(2);
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() { break; }
            }
        });
        Some((child, rx))
    }

    fn stop(&mut self) {
        if let Some((mut child, _)) = self.engine.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub(super) fn speak(&mut self, words: &str, fallback: impl Fn(), cancelled: impl Fn() -> bool) -> Result<(), String> {
        if cancelled() { return Ok(()); }
        if !self.use_sapi && self.engine.is_none() {
            self.engine = Self::start(self.cloud);
            self.use_sapi = self.engine.is_none();
        }
        let esc = monitor::escapes();
        let started = Instant::now();
        let mut played = false;
        if let Some((child, events)) = &mut self.engine {
            self.turn += 1;
            let turn = self.turn;
            let mut seq = 0;
            let request = serde_json::to_string(&(turn, words)).map_err(|e| e.to_string())?;
            let input = child.stdin.as_mut().expect("piped audio input");
            if words.len() <= 4000 && writeln!(input, "{request}").is_ok() {
                while started.elapsed() < Duration::from_secs(120) {
                    if cancelled() || interrupted(esc) {
                        self.stop();
                        return Err("Playback stopped".into());
                    }
                    match events.recv_timeout(Duration::from_millis(25)) {
                        Ok(state) if state == "LOCAL" => {
                            self.cloud = false;
                            fallback();
                        }
                        Ok(state) if state == format!("DONE {turn} {seq}") && played => return Ok(()),
                        Ok(state) if state == format!("PLAYING {turn} {seq}") => {
                            played = true;
                            seq += 1;
                        }
                        Ok(state) if state.starts_with("PLAYING") || state.starts_with("DONE") => {
                            self.stop();
                            return Err("Unexpected speech sequence".into());
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        _ => break,
                    }
                }
            }
            self.stop();
            self.use_sapi = true;
        }
        if played {
            return Err("Local playback ended early".into());
        }
        if interrupted(esc) { return Err("Playback stopped".into()); }
        fallback();
        speak_until(words, cancelled)
    }
}

impl Drop for BarVoice {
    fn drop(&mut self) { self.stop(); }
}

pub fn speak(text: &str) -> Result<(), String> {
    speak_until(text, || false)
}

pub(super) fn speak_until(text: &str, cancelled: impl Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        return Ok(());
    }
    let esc = monitor::escapes();
    let start = Instant::now();
    // SAFETY: the client initialized COM. SAPI owns the event and copies the plain text.
    unsafe {
        let voice: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
        voice
            .Speak(&HSTRING::from(text), (SPF_IS_NOT_XML.0 | SPF_ASYNC.0) as u32, None)
            .map_err(|e| e.to_string())?;
        let done = voice.SpeakCompleteEvent();
        loop {
            match WaitForSingleObject(done, 50) {
                WAIT_OBJECT_0 => return Ok(()),
                WAIT_TIMEOUT if !cancelled() && !interrupted(esc) && start.elapsed() < Duration::from_secs(120) => {}
                _ => {
                    let _ = voice.Speak(PCWSTR::null(), SPF_PURGEBEFORESPEAK.0 as u32, None);
                    return Err("Playback stopped".into());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "run beside the installed portable executable with local Parakeet weights"]
    fn parakeet_roundtrip() {
        let mut worker = ParakeetWorker::start().unwrap();
        for (clip, expected) in [
            ("en_open_type", "open the notes fixture and type hello"),
            ("en_stop", "stop"),
            ("silence", ""),
        ] {
            let wav = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/voice")
                .join(format!("{clip}.wav"));
            let result = worker.request(&serde_json::json!({"wav":wav}).to_string()).unwrap();
            assert_eq!(result.to_lowercase().trim_end_matches(['.', '!']), expected);
        }
        worker.child.kill().unwrap();
        assert!(worker.listen().is_err());
    }

    thread_local! {
        pub(super) static SCRIPT: std::cell::RefCell<std::collections::VecDeque<&'static str>> = const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
    }

    pub(super) fn synthetic(words: &str) -> Result<String, String> {
        let setup = r#"
Add-Type -AssemblyName System.Speech
$s=[System.Speech.Synthesis.SpeechSynthesizer]::new()
$wave=[IO.MemoryStream]::new()
$s.SetOutputToWaveStream($wave)
$s.Speak('What is the name of the button')
$s.SetOutputToNull()
$s.Dispose()
$wave.Position=0
"#;
        let setup = setup.replace("What is the name of the button", words);
        listen(&format!("{setup}{LISTEN}")).map_err(|e| e.to_string())
    }

    #[test]
    #[ignore = "requires installed Windows desktop speech and audio output"]
    fn local_speech_roundtrip() {
        super::super::init().unwrap();
        let text = synthetic("What is the name of the button").unwrap();
        assert!(text.to_lowercase().contains("button"), "{text}");
        assert_eq!(synthetic("Open Notepad").unwrap().to_lowercase(), "open notepad");
        assert_eq!(synthetic("Cancel").unwrap().to_lowercase(), "cancel");
        speak("Press me").unwrap();
    }

    #[test]
    #[ignore = "explicit live Terra test against the disposable Windows fixture only"]
    fn terra_conversation() {
        assert_eq!(std::env::var("FREEFALL_PROVIDER").unwrap(), "chatgpt:gpt-6.1-terra");
        assert_eq!(std::env::var("FREEFALL_FOLLOW_UP").unwrap(), "1");
        let args = [
            "--brain",
            "ws://127.0.0.1:18765/v1/session",
            "--private",
            "freefall-fixture",
            "--mode",
            "guide",
            "--seconds",
            "75",
            "--text",
            "/talk",
        ]
        .map(String::from);
        let a = freefall_client_core::runner::parse_args(&args).unwrap();
        SCRIPT.with(|s| {
            s.borrow_mut()
                .extend(["What is the name of the button", "Stop listening"])
        });
        let mut spoken = false;
        super::super::super::run_real(&a, |line| {
            println!("{line}");
            spoken |= line.starts_with("say:") && line.to_lowercase().contains("press me");
        })
        .unwrap();
        assert!(spoken && SCRIPT.with(|s| s.borrow().is_empty()));
    }
}
