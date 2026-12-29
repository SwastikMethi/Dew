use super::{PCWSTR, HWND, w};
use freefall_client_core::owner::random_hex;
use serde_json::{Value, json};
use std::sync::mpsc::{self, Receiver};
use windows::Win32::{UI::Shell::ShellExecuteW, UI::WindowsAndMessaging::SW_SHOWNORMAL};

type Issue<'a> = (&'static str, &'a str, &'static str);

fn memory_error(account: &Value) -> Option<Issue<'_>> {
    account["sync"].as_str().filter(|s| !matches!(*s, "" | "Saved." | "Deleted."))
        .map(|message| ("memory", message, "unknown"))
}

pub(super) fn companion_error<'a>(error: &'a str, account: &'a Value, planners: &'a Value) -> Option<Issue<'a>> {
    if !error.is_empty() {
        return Some(("settings", error, "unknown"));
    }
    if let Some(message) = account["message"].as_str().filter(|s| {
        account["pending"] != true && !matches!(*s, "" | "Enter the code from your email." | "Signed in for this run only.")
    }) {
        return Some(("account", message, "unknown"));
    }
    let event = &planners["event"];
    if let Some(message) = event["error"].as_str().filter(|s| !s.is_empty() && planners["inBar"] != true) {
        let operation = match event["operation"].as_str() {
            Some("speech") => "speech",
            Some("local-model") => "local-model",
            _ => "provider",
        };
        return Some((operation, message, "unknown"));
    }
    if let Some(message) = planners["vaultError"].as_str().filter(|s| !s.is_empty()) {
        let operation = if planners["vaultRestore"] == true { "restore-key" } else { "saved-key" };
        let code = match planners["vaultCode"].as_str() {
            Some("verification-expired") => "verification-expired",
            Some("key-changed") => "key-changed",
            Some("network") => "network",
            Some("unavailable") => "unavailable",
            _ => "unknown",
        };
        return Some((operation, message, code));
    }
    memory_error(account)
}

pub(super) fn bar_error<'a>(status: &str, reply: &'a str, planners: &'a Value, account: &'a Value) -> Option<Issue<'a>> {
    if !reply.is_empty() {
        if matches!(status, "Mic unavailable" | "Check model") || reply.starts_with("Speech worker stopped") {
            return Some(("speech", reply, "unavailable"));
        }
        if matches!(status, "Error" | "Blocked") || reply.starts_with("Task stopped:") || reply.starts_with("Task ended without verification") {
            let code = if reply.ends_with("[policy_block]") { "policy-block" } else { "unknown" };
            return Some(("task", reply, code));
        }
    }
    if let Some(message) = planners["error"].as_str().filter(|s| !s.is_empty()) {
        return Some(("provider", message, "unknown"));
    }
    if account["retry"] == true {
        return Some(("account", "Sync unavailable.", "unavailable"));
    }
    memory_error(account)
}

#[derive(Default)]
pub(super) struct Feedback {
    key: Option<(&'static str, String)>,
    report: Option<Report>,
}

struct Report {
    id: String,
    operation: &'static str,
    code: &'static str,
    state: &'static str,
    pending: Option<Receiver<bool>>,
}

impl Feedback {
    pub(super) fn observe(&mut self, error: Option<(&'static str, &str, &str)>) {
        let Some((operation, key, code)) = error else {
            *self = Self::default();
            return;
        };
        if self.key.as_ref().is_some_and(|(op, k)| *op == operation && k == key) {
            return;
        }
        self.key = Some((operation, key.into()));
        let code = match code {
            "verification-expired" => "verification-expired",
            "key-changed" => "key-changed",
            "network" => "network",
            "policy-block" => "policy-block",
            "unavailable" => "unavailable",
            _ => "unknown",
        };
        self.report = random_hex().ok().map(|id| Report {
            id: id[..32].into(), operation, code, state: "ready", pending: None,
        });
    }

    pub(super) fn state(&mut self) -> Value {
        let Some(report) = &mut self.report else { return Value::Null };
        if let Some(rx) = &report.pending {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => (),
                result => {
                    report.state = if result == Ok(true) { "sent" } else { "retry" };
                    report.pending = None;
                }
            }
        }
        json!({"id":report.id,"version":env!("CARGO_PKG_VERSION"),
            "operation":report.operation,"code":report.code,"state":report.state})
    }

    pub(super) fn action(&mut self, action: &Value, id: &Value) {
        let Some(report) = &mut self.report else { return };
        if *id != report.id { return; }
        if *action == "dismiss" {
            self.report = None;
        } else if *action == "send" && matches!(report.state, "ready" | "retry") {
            let body = json!({"incident":report.id,"version":env!("CARGO_PKG_VERSION"),
                "operation":report.operation,"code":report.code});
            let (tx, rx) = mpsc::channel();
            report.state = "sending";
            report.pending = Some(rx);
            let _ = std::thread::Builder::new().spawn(move || {
                let result = super::super::memory::request_json("getdew.pages.dev",
                    "POST", "/app-feedback", body, "Content-Type: application/json\r\n");
                let _ = tx.send(result.is_ok_and(|reply| reply["saved"] == true));
            });
        }
    }
}

pub(super) fn open_form(hwnd: HWND) {
    unsafe {
        ShellExecuteW(Some(hwnd), w!("open"), w!("https://getdew.pages.dev/#feedback"),
            PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

pub(super) fn open_logs() {
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        let path = std::path::PathBuf::from(dir).join("Dew/Diagnostics");
        let _ = super::host::detailed_logs(&path.join("Detailed"), "open");
    }
}

#[test]
fn feedback_incident_stays_stable_until_error_changes() {
    let mut feedback = Feedback::default();
    let error = Some(("task", "private task text", "invalid code"));
    feedback.observe(error);
    let state = feedback.state();
    assert_eq!(state["code"], "unknown");
    assert_eq!(state["version"], env!("CARGO_PKG_VERSION"));
    assert!(!state.to_string().contains("private task text"));
    feedback.action(&json!("dismiss"), &json!("stale"));
    assert_eq!(feedback.state(), state);
    feedback.action(&json!("dismiss"), &state["id"]);
    feedback.observe(error);
    assert!(feedback.state().is_null());
    feedback.observe(None);
    feedback.observe(error);
    assert_ne!(feedback.state()["id"], state["id"]);
}

#[test]
fn feedback_sources_and_success_states() {
    let empty = json!({});
    for status in ["Saved.", "Deleted.", ""] {
        let account = json!({"sync":status});
        assert!(companion_error("", &account, &empty).is_none());
        assert!(bar_error("Ready", "", &empty, &account).is_none());
    }
    for status in ["Check model", "Mic unavailable"] {
        assert_eq!(bar_error(status, "Driver failed", &empty, &empty).unwrap().0, "speech");
    }
    assert_eq!(bar_error("Error", "Task stopped: refused [policy_block]", &empty, &empty).unwrap().2, "policy-block");
    assert!(bar_error("Your turn", "Task complete", &empty, &empty).is_none());
    let vault = json!({"vaultError":"Verify again", "vaultRestore":true, "vaultCode":"verification-expired"});
    assert_eq!(companion_error("", &empty, &vault), Some(("restore-key","Verify again","verification-expired")));
    let account = json!({"message":"Could not send code. Try again."});
    assert_eq!(companion_error("", &account, &vault).unwrap().0, "account");
    for op in ["provider", "local-model", "speech"] {
        let state = json!({"event":{"error":"Request failed", "operation":op}});
        assert_eq!(companion_error("", &empty, &state).unwrap().0, op);
    }
}

#[test]
fn feedback_retry_preserves_id_and_blocks_duplicate_clicks() {
    let mut feedback = Feedback::default();
    feedback.observe(Some(("task", "private text", "unknown")));
    let id = feedback.state()["id"].clone();
    for delivered in [false, true] {
        let (tx, rx) = mpsc::channel();
        let report = feedback.report.as_mut().unwrap();
        report.state = "sending";
        report.pending = Some(rx);
        feedback.action(&json!("send"), &id);
        assert_eq!(feedback.state()["state"], "sending");
        tx.send(delivered).unwrap();
        assert_eq!(feedback.state()["state"], if delivered { "sent" } else { "retry" });
        assert_eq!(feedback.state()["id"], id);
    }
    feedback.action(&json!("send"), &id);
    assert_eq!(feedback.state()["state"], "sent");
}
