//! Only the native bar handles account tokens. The WebView receives display state.
use freefall_client_core::protocol::MemoryProposed;
use serde_json::{Value, json};
use std::{
    ffi::c_void,
    ptr,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};
use windows::{
    Win32::{Foundation::ERROR_NOT_FOUND, Networking::WinHttp::*, Security::Credentials::*},
    core::{HSTRING, PCWSTR, PWSTR, w},
};

#[derive(Clone)]
struct Project {
    host: String,
    key: String,
    rest: fn(&Project, &str, &str, Value, &str) -> Result<Value, u32>,
    post: fn(&Project, &str, Value, Option<&str>) -> Result<Value, u32>,
}

fn valid_token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 16384 && s.bytes().all(|b| b.is_ascii_graphic())
}

impl Project {
    fn new(url: &str, key: &str) -> Option<Self> {
        let host = url.trim_end_matches('/').strip_prefix("https://")?;
        let id = host.strip_suffix(".supabase.co")?;
        if id.is_empty()
            || id.len() > 63
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || !key.strip_prefix("sb_publishable_").is_some_and(valid_token)
        {
            return None;
        }
        Some(Self {
            host: host.into(),
            key: key.into(),
            post: https,
            rest: |p, m, path, b, t| http(p, m, path, b, Some(t)),
        })
    }

    fn target(&self) -> HSTRING {
        HSTRING::from(format!("Dew/Supabase/{}", self.host))
    }

    fn read(&self) -> Result<Option<String>, ()> {
        let mut cred = ptr::null_mut();
        unsafe {
            match CredReadW(&self.target(), CRED_TYPE_GENERIC, None, &mut cred) {
                Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(None),
                Err(_) => Err(()),
                Ok(()) => {
                    let size = (*cred).CredentialBlobSize as usize;
                    let value = if size == 0 {
                        None
                    } else {
                        String::from_utf8(std::slice::from_raw_parts((*cred).CredentialBlob, size).to_vec())
                            .ok()
                            .filter(|s| valid_token(s))
                    };
                    CredFree(cred.cast());
                    value.map(Some).ok_or(())
                }
            }
        }
    }

    fn save(&self, token: &str) -> bool {
        let target = self.target();
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            TargetName: PWSTR(target.as_ptr().cast_mut()),
            CredentialBlob: token.as_ptr().cast_mut(),
            CredentialBlobSize: token.len() as u32,
            ..Default::default()
        };
        unsafe { CredWriteW(&cred, 0).is_ok() }
    }

    fn clear(&self) -> bool {
        unsafe {
            CredDeleteW(&self.target(), CRED_TYPE_GENERIC, None)
                .map_or_else(|e| e.code() == ERROR_NOT_FOUND.to_hresult(), |_| true)
        }
    }
}

struct Handle(*mut c_void);
impl Handle {
    fn new(raw: *mut c_void) -> Result<Self, u32> {
        if raw.is_null() { Err(0) } else { Ok(Self(raw)) }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn https(project: &Project, path: &str, body: Value, bearer: Option<&str>) -> Result<Value, u32> {
    http(project, "POST", &format!("/auth/v1/{path}"), body, bearer)
}

fn http(project: &Project, method: &str, path: &str, body: Value, bearer: Option<&str>) -> Result<Value, u32> {
    let mut headers = format!("apikey: {}\r\nContent-Type: application/json\r\n", project.key);
    if let Some(token) = bearer {
        headers.push_str(&format!("Authorization: Bearer {token}\r\n"))
    }
    if path.starts_with("/rest/") {
        headers.push_str("Prefer: return=representation\r\nCache-Control: no-cache\r\n");
    }
    request_json(&project.host, method, path, body, &headers)
}

pub(super) const VAULT_VERIFY: u32 = 1001;
pub(super) const VAULT_CHANGED: u32 = 1002;

pub(super) fn request_json(host: &str, method: &str, path: &str, body: Value, headers: &str) -> Result<Value, u32> {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let n = body.len() as u32;
    let null = PCWSTR::null();
    let unavailable = |_| 0u32;
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("Dew"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null,
            null,
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 5000, 5000, 10000, 10000).map_err(unavailable)?;
        let conn = Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), 443, 0))?;
        let req = Handle::new(WinHttpOpenRequest(
            conn.0,
            &HSTRING::from(method),
            &HSTRING::from(path),
            null,
            null,
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
        )
        .map_err(unavailable)?;
        WinHttpSendRequest(
            req.0,
            Some(&headers.encode_utf16().collect::<Vec<_>>()),
            (n > 0).then_some(body.as_ptr().cast()),
            n,
            n,
            0,
        )
        .map_err(unavailable)?;
        WinHttpReceiveResponse(req.0, ptr::null_mut()).map_err(unavailable)?;
        let mut status = 0u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null,
            Some(ptr::addr_of_mut!(status).cast()),
            &mut 4,
            ptr::null_mut(),
        )
        .map_err(unavailable)?;
        let vault_error = status == 400 && path == "/rest/v1/rpc/dew_connection";
        if !(200..300).contains(&status) && !vault_error {
            return Err(status);
        }
        let mut data = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let mut read = 0;
            WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut read).map_err(unavailable)?;
            if read == 0 {
                break;
            }
            data.extend_from_slice(&buf[..read as usize]);
            let limit = if vault_error { 4096 } else if path.starts_with("/rest/") { 4194304 } else { 65536 };
            if data.len() > limit {
                return Err(if vault_error { status } else { 0 });
            }
        }
        if vault_error {
            return Err(vault_status(&data));
        }
        if data.is_empty() {
            Ok(Value::Null)
        } else {
            serde_json::from_slice(&data).map_err(|_| 0u32)
        }
    }
}

struct Session {
    id: String,
    email: String,
    access: String,
    refresh: String,
    renew: Instant,
}

fn vault_status(data: &[u8]) -> u32 {
    let Ok(body) = serde_json::from_slice::<Value>(data) else { return 400 };
    match body["message"].as_str() {
        Some("Verify by email again") => VAULT_VERIFY,
        Some("Connection changed" | "Connection not found") => VAULT_CHANGED,
        Some("Sign in again") => 401,
        _ => 400,
    }
}

#[test]
fn saved_key_error_codes() {
    assert_eq!(vault_status(br#"{"message":"Verify by email again"}"#), VAULT_VERIFY);
    assert_eq!(vault_status(br#"{"message":"Connection changed"}"#), VAULT_CHANGED);
    assert_eq!(vault_status(br#"{"message":"unexpected private details"}"#), 400);
}

fn email_ok(s: &str) -> bool {
    s.len() <= 254
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
        && s.split_once('@')
            .is_some_and(|(name, domain)| !name.is_empty() && !domain.is_empty() && !domain.contains('@'))
}

impl Session {
    fn parse(v: &Value) -> Option<Self> {
        let user = &v["user"];
        if user["is_anonymous"] != false {
            return None;
        }
        let email = user["email"].as_str().filter(|s| email_ok(s))?;
        let ttl = v["expires_in"].as_u64().filter(|n| (2..=604800).contains(n))?;
        Some(Self {
            id: user["id"].as_str().filter(|s| !s.is_empty())?.into(),
            email: email.into(),
            access: v["access_token"].as_str().filter(|s| valid_token(s))?.into(),
            refresh: v["refresh_token"].as_str().filter(|s| valid_token(s))?.into(),
            renew: Instant::now() + Duration::from_secs(ttl - 60.min(ttl / 2)),
        })
    }
}

const OTP: &str = "otp";
const VERIFY: &str = "verify";
const REFRESH: &str = "token?grant_type=refresh_token";

#[derive(Default)]
pub(super) struct Account {
    paused: bool,
    notes: Notes,
    project: Option<Project>,
    session: Option<Session>,
    pending: Option<(&'static str, Receiver<Result<Value, u32>>)>,
    challenge: String,
    saved: bool,
    clear_failed: bool,
    retry: bool,
    message: &'static str,
    pub(super) epoch: u64,
}

// Development builds share the parent .env without passing credentials to the brain.
fn workspace_project() -> Option<Project> {
    let exe = std::env::current_exe().ok()?;
    let root = exe.ancestors().nth(3)?;
    if !(root.join("Dew/clients/windows").is_dir() && root.join("Dew-local/bin").is_dir()) {
        return None;
    }
    let config = std::fs::read_to_string(root.join(".env")).ok()?;
    let get = |key: &str| {
        config.trim_start_matches('\u{feff}').lines().find_map(|line| {
            let (k, v) = line.split_once('=')?;
            (k.trim() == key).then(|| v.trim().trim_matches(['"', '\'']))
        })
    };
    Project::new(get("DEW_SUPABASE_URL")?, get("DEW_SUPABASE_PUBLISHABLE_KEY")?)
}

impl Account {
    pub(super) fn configured() -> Self {
        let project = std::env::var("DEW_SUPABASE_URL")
            .ok()
            .and_then(|url| Project::new(&url, &std::env::var("DEW_SUPABASE_PUBLISHABLE_KEY").ok()?))
            .or_else(|| Project::new(option_env!("DEW_BUNDLED_URL")?, option_env!("DEW_BUNDLED_KEY")?))
            .or_else(workspace_project);
        let mut account = Self {
            project,
            ..Self::default()
        };
        account.restore();
        account
    }

    pub(super) fn vault(&self) -> Option<impl FnOnce(Value) -> Result<Value, u32> + Send + 'static + use<>> {
        if self.retry {
            return None;
        }
        let p = self.project.clone()?;
        let token = self.session.as_ref()?.access.clone();
        Some(move |body: Value| {
            if body.is_null() {
                (p.rest)(
                    &p,
                    "GET",
                    "/rest/v1/provider_connections?select=provider,destination,model,revision",
                    body,
                    &token,
                )
            } else {
                (p.rest)(&p, "POST", "/rest/v1/rpc/dew_connection", body, &token)
            }
        })
    }

    pub(super) fn display(&self) -> Value {
        json!({"paused":self.paused,"justSaved":self.notes.saved_at.is_some_and(|at| at.elapsed()<Duration::from_millis(2400)), "proposal":self.notes.approval.as_ref().map(|(id,n,_,_)|json!({"id":id,"body":n["body"],"project_name":n["project_name"],"old":n["old"],"saved":n["saved"].is_string()})),
        "notes":self.notes.rows,"sync":self.notes.status,"saving":self.notes.pending.is_some(),"configured":self.project.is_some(),"email":self.session.as_ref().map(|s|&s.email),
            "code":!self.challenge.is_empty() && !self.pending.as_ref().is_some_and(|(path,_)| *path==OTP),"pending":self.pending.is_some(),"clearFailed":self.clear_failed,
            "retry":self.retry,"message":self.message,"epoch":self.epoch})
    }

    fn request(&mut self, path: &'static str, body: Value) {
        let Some(project) = self.project.clone() else { return };
        let (tx, rx) = mpsc::channel();
        self.pending = Some((path, rx));
        self.retry = false;
        self.message = match path {
            OTP => "Sending code…",
            VERIFY => "Checking code…",
            _ => "Checking session…",
        };
        std::thread::spawn(move || {
            let _ = tx.send((project.post)(&project, path, body, None));
        });
    }

    fn restore(&mut self) {
        let Some(project) = &self.project else { return };
        let stored = project.read();
        self.saved = !matches!(stored, Ok(None));
        match stored {
            Ok(Some(token)) => self.request(REFRESH, json!({"refresh_token":token})),
            Ok(None) => {
                self.retry = false;
                self.message = ""
            }
            Err(()) => {
                self.retry = true;
                self.message = "Cannot read Windows credentials."
            }
        }
    }

    fn logout(&mut self, message: &'static str) {
        // Dropping the receiver prevents a late verification or refresh from restoring a session.
        self.pending = None;
        self.challenge.clear();
        self.epoch += 1;
        self.notes = Notes::default();
        let Some(project) = self.project.clone() else { return };
        self.retry = false;
        self.saved = self.saved && !project.clear();
        self.clear_failed = self.saved;
        self.message = if self.clear_failed {
            "Windows could not remove the saved login. Try signing out again."
        } else {
            message
        };
        if let Some(session) = self.session.take() {
            std::thread::spawn(move || {
                let _ = (project.post)(&project, "logout?scope=local", json!({}), Some(&session.access));
            });
        }
    }

    pub(super) fn action(&mut self, action: &str, value: &str) {
        if self.project.is_none() {
            return;
        }
        if action == "logout" {
            self.logout("");
            return;
        }
        if action == "back" && !self.challenge.is_empty() {
            self.pending = None;
            self.challenge.clear();
            self.message = "";
            return;
        }
        if self.pending.is_some() || self.clear_failed {
            return;
        }
        match action {
            "retry" if self.retry => {
                if let Some(s) = &self.session {
                    self.request(REFRESH, json!({"refresh_token":s.refresh}))
                } else {
                    self.restore()
                }
            }
            "reverify" if !self.retry && self.challenge.is_empty() => {
                let Some(session) = &self.session else { return };
                self.challenge = session.email.clone();
                self.request(OTP, json!({"email":self.challenge,"create_user":false}));
            }
            "otp" if self.session.is_none() && !self.retry => {
                let email = value.trim();
                if !email_ok(email) {
                    self.message = "Enter a valid email address.";
                    return;
                }
                self.challenge = email.into();
                self.request(OTP, json!({"email":email,"create_user":true}));
            }
            "verify" if !self.challenge.is_empty() => {
                let code = value.trim();
                if !(6..=10).contains(&code.len()) || !code.bytes().all(|b| b.is_ascii_digit()) {
                    self.message = "Enter the numeric code from your email.";
                    return;
                }
                self.request(VERIFY, json!({"email":self.challenge,"token":code,"type":"email"}));
            }
            _ => {}
        }
    }

    pub(super) fn poll(&mut self) {
        if self
            .notes
            .approval
            .as_ref()
            .is_some_and(|a| a.3.elapsed() >= Duration::from_secs(60))
        {
            self.dismiss();
        }
        self.notes.poll();
        if self.notes.pending.is_none()
            && let Some((request, tx, start)) = self.notes.waiting.take()
        {
            if start.elapsed() < Duration::from_millis(1450) {
                self.notes.recall = Some((request, tx, start));
                self.sync("GET", String::new(), Value::Null);
            } else {
                self.notes.status = OFFLINE
            }
        }
        let Some((path, rx)) = &self.pending else {
            if !self.retry
                && let Some(s) = &self.session
                && Instant::now() >= s.renew
            {
                self.request(REFRESH, json!({"refresh_token":s.refresh}));
            }
            return;
        };
        let path = *path;
        let result = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Err(0),
            Ok(result) => result,
        };
        self.pending = None;
        if path == OTP {
            self.message = match result {
                Ok(_) => "Enter the code from your email.",
                Err(429) => "Wait before requesting another code.",
                Err(_) => "Could not send code. Try again.",
            };
            if result.is_err() {
                self.challenge.clear()
            }
            return;
        }
        let Some(session) = result.as_ref().ok().and_then(Session::parse) else {
            if path == REFRESH {
                if matches!(result, Err(400 | 401 | 403 | 422)) {
                    self.logout("Session expired. Sign in again.");
                } else {
                    self.retry = true;
                    self.notes = Notes::default();
                    self.message = "Session unavailable. Retry or sign out.";
                }
            } else {
                self.message = match result {
                    Err(400 | 401 | 403 | 422) => "Invalid or expired code. Retry or request another.",
                    Err(429) => "Too many attempts. Try again later.",
                    _ => "Could not verify. Try again.",
                }
            }
            return;
        };
        if self.session.as_ref().is_some_and(|s| s.id != session.id)
            || (path == VERIFY && !session.email.eq_ignore_ascii_case(&self.challenge))
        {
            self.logout("Account mismatch. Sign in again.");
            return;
        }
        if self.session.is_none() {
            self.epoch += 1
        }
        self.challenge.clear();
        let project = self.project.as_ref().unwrap();
        self.message = if project.save(&session.refresh) {
            self.saved = true;
            ""
        } else if !self.saved || project.clear() {
            self.saved = false;
            "Signed in for this run only."
        } else {
            "Could not update Windows credentials."
        };
        self.session = Some(session);
        self.notes(&json!(["notes", "list"]));
    }
}

#[cfg(test)]
pub(super) fn packaged_account() -> Account {
    let (Some(url), Some(key)) = (option_env!("DEW_BUNDLED_URL"), option_env!("DEW_BUNDLED_KEY")) else {
        panic!("Packaged account tests require Dew public Supabase configuration");
    };
    let project = Project::new(url, key).unwrap();
    let settings = http(&project, "GET", "/auth/v1/settings", Value::Null, None).unwrap();
    assert_eq!(settings["external"]["email"], true);
    Account {
        project: Some(project),
        ..Default::default()
    }
}

#[cfg(test)]
pub(super) fn fixture(label: &str) -> Account {
    let project = Project {
        host: format!("test-{}-{label}.invalid", std::process::id()),
        key: "sb_publishable_test".into(),
        rest: |_, _, path, _, _| {
            if path.contains("&kind=eq.project_summary") {
                return Ok(json!([]));
            }
            Ok(
                json!([{"id":"10000000-0000-0000-0000-000000000001","owner_id":"a@example.com","kind":"preference","body":"Keep replies short.","revision":1,"topic_key":"reply_length"}]),
            )
        },
        post: |_, path, body, token| {
            let user = match path {
                OTP if body["create_user"] == true || (body["create_user"] == false && body["email"] == "a@example.com") => return Ok(json!({})),
                VERIFY if body["type"] == "email" && body["token"] == "123456" => body["email"].as_str().unwrap(),
                REFRESH if body["refresh_token"] == "rotate-me" => "a@example.com",
                "logout?scope=local" if token == Some("native-only") => return Ok(Value::Null),
                _ => return Err(403),
            };
            Ok(
                json!({"access_token":"native-only","refresh_token":if path==REFRESH{"rotated"}else{"rotate-me"},
                "expires_in":3600,"user":{"id":user,"email":user,"is_anonymous":false}}),
            )
        },
    };
    Account {
        project: Some(project),
        ..Account::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn finish(a: &mut Account) {
        let start = Instant::now();
        while a.pending.is_some() {
            a.poll();
            assert!(start.elapsed() < Duration::from_secs(4));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    #[test]
    fn verify_again_in_same_account() {
        let mut a = fixture("reverify");
        a.action(OTP, "a@example.com");
        finish(&mut a);
        a.action(VERIFY, "123456");
        finish(&mut a);
        a.action("reverify", "other@example.com");
        finish(&mut a);
        assert_eq!(a.challenge, "a@example.com");
        a.action(VERIFY, "123456");
        finish(&mut a);
        assert_eq!(a.epoch, 1);
        assert!(a.challenge.is_empty());
        a.action("logout", "");
    }
    #[test]
    fn guest_and_configuration() {
        let mut a = Account::default();
        a.action(OTP, "a@example.com");
        assert!(a.pending.is_none() && a.session.is_none());
        let good = "https://demo.supabase.co";
        let key = "sb_publishable_test";
        assert!(Project::new(good, key).is_some());
        for url in [
            "http://demo.supabase.co",
            "https://@demo.supabase.co",
            "https://demo.supabase.co/other",
            "https://demo.supabase.co.evil",
        ] {
            assert!(Project::new(url, key).is_none());
        }
        for k in ["sb_secret_admin", "eyJ", "sb_publishable_a\r\nx:y"] {
            assert!(Project::new(good, k).is_none());
        }
        assert!(Session::parse(&json!({"user":{"is_anonymous":true}})).is_none());
    }
    #[test]
    fn expired_code_retry_and_account_switch() {
        let mut a = fixture("switch");
        a.action(OTP, "invalid");
        assert!(a.pending.is_none());
        for email in ["a@example.com", "b@example.com"] {
            a.action(OTP, email);
            finish(&mut a);
            a.action(VERIFY, "000000");
            finish(&mut a);
            assert!(a.session.is_none() && a.message.contains("expired"));
            a.action(VERIFY, "123456");
            finish(&mut a);
            assert_eq!(a.display()["email"], email);
            for private in ["123456", "native-only", "rotate-me"] {
                assert!(!a.display().to_string().contains(private));
            }
            a.action("logout", "");
            assert!(a.session.is_none() && !a.display().to_string().contains(email));
        }
        assert_eq!(a.epoch, 4);
    }
    #[test]
    fn late_response_cannot_restore_account() {
        let mut a = fixture("late");
        a.action(OTP, "a@example.com");
        finish(&mut a);
        a.action(VERIFY, "123456");
        a.action("back", "");
        a.poll();
        assert!(a.session.is_none() && a.pending.is_none() && a.challenge.is_empty());
        assert_eq!(a.epoch, 0);
    }
    #[test]
    #[ignore = "uses a temporary Windows credential"]
    fn restart_rotation_and_offline_logout() {
        let mut a = fixture("vault");
        let project = a.project.clone().unwrap();
        assert!(project.save("rotate-me"));
        a.restore();
        finish(&mut a);
        assert_eq!(a.display()["email"], "a@example.com");
        assert_eq!(project.read().unwrap().as_deref(), Some("rotated"));
        a.session.as_mut().unwrap().renew = Instant::now();
        a.project.as_mut().unwrap().post = |_, _, _, _| Err(0);
        a.poll();
        finish(&mut a);
        assert!(a.retry);
        a.action("logout", "");
        assert!(project.read().unwrap().is_none());
        assert!(project.save("rejected"));
        a.project = Some(project.clone());
        a.restore();
        finish(&mut a);
        assert!(a.session.is_none() && project.read().unwrap().is_none());
    }
}

const TABLE: &str = "/rest/v1/memories";
const OFFLINE: &str = "Memory sync unavailable. Try Refresh.";
type Reply = mpsc::Sender<Result<Vec<String>, String>>;
type NotesUpdate = Result<(Vec<Value>, &'static str), u32>;
#[derive(Default)]
struct Notes {
    saved_at: Option<Instant>,
    turn: Option<(String, Vec<Value>)>,
    approval: Option<(String, Value, String, Instant)>,
    rows: Vec<Value>,
    status: &'static str,
    pending: Option<Receiver<NotesUpdate>>,
    recall: Option<(String, Reply, Instant)>,
    waiting: Option<(String, Reply, Instant)>,
}

fn valid_body(body: &str, summary: bool) -> bool {
    !body.trim().is_empty() && body.chars().count() <= if summary { 900 } else { 300 } && !body.contains('\0')
}

fn uuid(value: &Value) -> bool {
    value.as_str().is_some_and(|id| {
        id.len() == 36
            && id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
    })
}

const CLARIFY: &str = "Which project? Repeat your request with the full project name in quotes.";

fn select_project<'a>(projects: &'a [Value], request: &str) -> Result<Option<&'a Value>, u32> {
    let text = request.to_lowercase();
    let mut found = None;
    let quoted: Vec<_> = text.split('"').skip(1).step_by(2).collect();
    for row in projects {
        let name = row["project_name"].as_str().ok_or(0u32)?.to_lowercase();
        let mentioned = text.match_indices(&name).any(|(i, _)| {
            !text[..i].ends_with(char::is_alphanumeric) && !text[i + name.len()..].starts_with(char::is_alphanumeric)
        });
        let exact = quoted.contains(&name.as_str());
        if exact || (mentioned && !quoted.iter().any(|q| q.contains(&name))) {
            if found.is_some() {
                return Err(300);
            }
            found = Some(row);
        }
    }
    Ok(found)
}

fn valid_row(row: &Value, owner: &str) -> bool {
    let summary = row["kind"] == "project_summary";
    row["owner_id"] == owner
        && row["revision"].as_u64().is_some_and(|n| n > 0)
        && uuid(&row["id"])
        && row["body"].as_str().is_some_and(|b| valid_body(b, summary))
        && if summary {
            uuid(&row["project_id"])
                && row["topic_key"] == "summary"
                && row["project_name"]
                    .as_str()
                    .is_some_and(|n| !n.trim().is_empty() && n.chars().count() <= 120)
        } else {
            matches!(row["kind"].as_str(), Some("preference" | "fact" | "workflow"))
        }
}

fn revision_filter(r: &Value) -> String {
    format!("?id=eq.{}&revision=eq.{}", r["id"].as_str().unwrap(), r["revision"])
}

// A shared topic or noun alone is never enough for an automatic overwrite.
fn fact_key(text: &str) -> String {
    let lower = text.trim().trim_end_matches(['.', '!', ',']).to_lowercase();
    let s = lower
        .strip_prefix("now ")
        .or_else(|| lower.strip_prefix("earlier "))
        .or_else(|| lower.strip_prefix("previously "))
        .unwrap_or(&lower);
    let s = s.strip_prefix("i ").unwrap_or(s);
    let s = s.strip_prefix("now ").or_else(|| s.strip_prefix("also ")).unwrap_or(s);
    let s = s.strip_prefix("used to ").unwrap_or(s);
    let (verb, rest) = s.split_once(' ').unwrap_or((s, ""));
    let verb = match verb {
        "had" | "own" | "owned" | "have" => "have",
        "lived" => "live",
        "preferred" => "prefer",
        "used" => "use",
        "worked" => "work",
        "liked" => "like",
        "was" => "am",
        _ => verb,
    };
    let rest = rest
        .strip_prefix("a ")
        .or_else(|| rest.strip_prefix("an "))
        .unwrap_or(rest);
    format!("{verb} {rest}")
}

fn subject(text: &str) -> String {
    let key = fact_key(text);
    let key = key
        .strip_prefix("bought ")
        .map(|item| format!("have {item}"))
        .unwrap_or(key);
    match key.as_str() {
        "have car" | "have bike" | "have bicycle" | "have motorcycle" | "have scooter" | "have truck" => {
            "vehicle".into()
        }
        _ if key.starts_with("live in ") => "residence".into(),
        _ if key.starts_with("work at ") => "employer".into(),
        _ => String::new(),
    }
}

fn review_rows(note: &mut Value, rows: &[&Value], current: Option<&Value>) {
    note["old"] = json!(rows.iter().map(|r| &r["body"]).collect::<Vec<_>>());
    note["targets"] = json!(rows.iter().map(|r| revision_filter(r)).collect::<Vec<_>>());
    if let Some(row) = current {
        note["body"] = row["body"].clone();
        note["saved"] = json!(revision_filter(row));
    }
}

fn rank(rows: &[Value], request: &str) -> Vec<String> {
    let request = request.to_lowercase();
    let mut notes = Vec::new();
    for row in rows {
        let kind = row["kind"].as_str().unwrap();
        if kind == "project_summary" {
            if let Some(name) = row["project_name"].as_str() {
                notes.push((1, 0, format!("project: {} {}", json!(name), row["body"])));
            }
            continue;
        }
        let body = row["body"].as_str().unwrap();
        let terms = format!("{} {}", row["topic_key"].as_str().unwrap_or_default(), body).to_lowercase();
        let words = terms
            .split(|c: char| !c.is_alphanumeric())
            .collect::<std::collections::HashSet<_>>();
        let score = request
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| {
                w.chars().count() > 2
                    && !matches!(
                        *w,
                        "the"
                            | "and"
                            | "for"
                            | "can"
                            | "you"
                            | "with"
                            | "from"
                            | "that"
                            | "this"
                            | "please"
                            | "what"
                            | "how"
                            | "are"
                            | "your"
                    )
                    && words.contains(w)
            })
            .count();
        if kind == "preference" || score > 0 {
            notes.push((
                if kind == "preference" { 2 } else { 0 },
                score,
                format!("{kind}: {}", json!(body)),
            ));
        }
    }
    notes.sort_by_key(|(pref, score, _)| std::cmp::Reverse((*pref, *score)));
    notes.into_iter().map(|(_, _, body)| body).collect()
}

impl Notes {
    fn poll(&mut self) {
        if self
            .recall
            .as_ref()
            .is_some_and(|(_, _, start)| start.elapsed() >= Duration::from_millis(1450))
        {
            self.recall = None;
            self.pending = None;
            self.status = OFFLINE;
            return;
        }
        let Some(rx) = &self.pending else { return };
        let result = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Err(0),
            Ok(r) => r,
        };
        self.pending = None;
        let recall = self.recall.take();
        match result {
            Err(300) if recall.is_some() => {
                let _ = recall.unwrap().1.send(Err(CLARIFY.into()));
            }
            Err(_) => {
                self.status = if recall.is_some() {
                    OFFLINE
                } else {
                    "Sync unavailable. Changes unconfirmed. Refresh to check."
                }
            }
            Ok((rows, status)) => {
                if let Some((request, tx, _)) = recall {
                    if tx.send(Ok(rank(&rows, &request))).is_ok() && !secret(&request) {
                        self.turn = Some((request, rows));
                    }
                    if self.status == OFFLINE {
                        self.status = ""
                    }
                } else {
                    self.rows = rows;
                    if status == "Saved." {
                        self.saved_at = Some(Instant::now());
                    }
                    self.status = status;
                }
            }
        }
    }
}

impl Account {
    pub(super) fn recall(&mut self, request: String, tx: Reply) {
        self.dismiss();
        if !self.learning() {
            return;
        }
        if self.notes.pending.is_some() {
            self.notes.waiting = Some((request, tx, Instant::now()));
            return;
        }
        self.notes.recall = Some((request, tx, Instant::now()));
        self.sync("GET", String::new(), Value::Null);
    }

    pub(super) fn notes(&mut self, m: &Value) {
        if m[1] == "skip" && self.notes.approval.as_ref().is_some_and(|a| m[2] == a.0) {
            self.dismiss();
            return;
        }
        if self.session.is_none() || self.retry || self.notes.pending.is_some() {
            return;
        }
        let action = m[1].as_str().unwrap_or_default();
        if self.paused && matches!(action, "approve" | "both" | "old" | "add" | "short" | "edit") {
            self.notes.status = "Resume memory before saving.";
            return;
        }
        if matches!(action, "add" | "short" | "edit" | "delete") {
            self.dismiss()
        }
        match action {
            "approve" | "both" | "old" if self.notes.approval.as_ref().is_some_and(|a| m[2] == a.0) => {
                let (_, mut note, filter, start) = self.notes.approval.take().unwrap();
                if start.elapsed() >= Duration::from_secs(60) {
                    return;
                }
                if let Some(old) = note["old"].as_array() {
                    let Some(index) = m[3].as_u64().and_then(|n| usize::try_from(n).ok()) else {
                        return;
                    };
                    if index >= old.len() {
                        return;
                    }
                    let target = note["targets"][index].as_str().unwrap().to_owned();
                    if let Some(current) = note["saved"].as_str() {
                        if action == "approve" {
                            self.sync("DELETE", target, json!(current));
                        } else if action == "old" {
                            self.sync("DELETE", current.into(), json!(target));
                        }
                        return;
                    }
                    note.as_object_mut()
                        .unwrap()
                        .retain(|key, _| matches!(key.as_str(), "kind" | "topic_key" | "body"));
                    match action {
                        "both" => self.save_note(note, String::new()),
                        "approve" => self.save_note(note, target),
                        _ => {}
                    }
                } else if action == "approve" {
                    self.save_note(note, filter)
                }
            }
            "list" => self.sync("GET", String::new(), Value::Null),
            "add" => {
                let body = m[2].as_str().unwrap_or_default().trim();
                if secret(body) || !valid_body(body, false) {
                    self.notes.status = "Check note length and content.";
                    return;
                }
                let Ok(id) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
                    return;
                };
                self.sync(
                    "POST",
                    String::new(),
                    json!({"kind":"preference","topic_key":format!("manual_{}",id.as_nanos()),"body":body}),
                );
            }
            "short" => self.sync(
                "POST",
                String::new(),
                json!({"kind":"preference","topic_key":"reply_length","body":"Keep replies short."}),
            ),
            "edit" | "delete" => {
                let Some(row) = self
                    .notes
                    .rows
                    .iter()
                    .find(|r| r["id"] == m[2] && r["revision"] == m[3])
                else {
                    self.notes.status = "Note changed. Refresh before editing.";
                    return;
                };
                let filter = format!("?id=eq.{}&revision=eq.{}", row["id"].as_str().unwrap(), row["revision"]);
                if action == "delete" {
                    self.sync("DELETE", filter, Value::Null);
                    return;
                }
                let body = m[4].as_str().unwrap_or_default().trim();
                if secret(body) || !valid_body(body, row["kind"] == "project_summary") {
                    self.notes.status = "Check note length and content.";
                    return;
                }
                self.sync("PATCH", filter, json!({"body":body}));
            }
            _ => {}
        }
    }

    fn sync(&mut self, method: &'static str, filter: String, body: Value) {
        let (Some(p), Some(s)) = (self.project.clone(), &self.session) else {
            return;
        };
        let owner = s.id.clone();
        let access = s.access.clone();
        let request = self.notes.recall.as_ref().map(|r| r.0.clone());
        let (tx, rx) = mpsc::channel();
        self.notes.pending = Some(rx);
        std::thread::spawn(move || {
            let run = || {
                let mut status = "";
                if method != "GET" {
                    let body = if method == "DELETE"
                        && let Some(keep) = body.as_str()
                    {
                        let kept = (p.rest)(&p, "GET", &format!("{TABLE}{keep}"), Value::Null, &access)?;
                        if !kept
                            .as_array()
                            .is_some_and(|a| a.len() == 1 && valid_row(&a[0], &owner))
                        {
                            return Ok((
                                Vec::new(),
                                "Note changed elsewhere. Refresh before resolving this conflict.",
                            ));
                        }
                        Value::Null
                    } else {
                        body
                    };
                    status = match (p.rest)(&p, method, &format!("{TABLE}{filter}"), body, &access) {
                        Ok(v) if v.as_array().is_some_and(|a| a.len() == 1 && valid_row(&a[0], &owner)) => {
                            if method == "DELETE" { "Deleted." } else { "Saved." }
                        }
                        Ok(v) if v == json!([]) => "Note changed or deleted elsewhere. Your change was not saved.",
                        Err(409) => "Note already exists. Review the latest version.",
                        _ => return Err(0u32),
                    };
                }
                let fetch = |fields: &str, scope: &str| -> Result<Vec<Value>, u32> {
                    let mut rows = Vec::new();
                    loop {
                        let path = format!(
                            "{TABLE}?select={fields}&order=updated_at.desc,id.asc&limit=100&offset={}{}",
                            rows.len(),
                            scope
                        );
                        let Value::Array(page) = (p.rest)(&p, "GET", &path, Value::Null, &access)? else {
                            return Err(0);
                        };
                        if page.len() > 100 || page.iter().any(|r| r["owner_id"] != owner) {
                            return Err(0);
                        }
                        let last = page.len() < 100;
                        rows.extend(page);
                        if last {
                            break;
                        }
                        if rows.len() >= 10000 {
                            return Err(0);
                        }
                    }
                    Ok(rows)
                };
                let mut scope = String::new();
                let mut selected = None;
                if let Some(text) = &request {
                    let projects = fetch(
                        "id,project_id,project_name,owner_id,revision",
                        "&kind=eq.project_summary",
                    )?;
                    scope = "&kind=neq.project_summary".into();
                    if let Some(row) = select_project(&projects, text)? {
                        if !uuid(&row["id"]) {
                            return Err(0);
                        }
                        scope = format!("&or=(kind.neq.project_summary,id.eq.{})", row["id"].as_str().unwrap());
                        selected = Some(row.clone());
                    }
                }
                let rows = fetch(
                    "id,owner_id,kind,topic_key,project_id,project_name,body,revision",
                    &scope,
                )?;
                if rows.iter().any(|r| !valid_row(r, &owner)) {
                    return Err(0);
                }
                if request.is_some() {
                    let mut summaries = rows.iter().filter(|r| r["kind"] == "project_summary");
                    match (selected, summaries.next()) {
                        (None, None) => (),
                        (Some(a), Some(b))
                            if a["id"] == b["id"]
                                && a["project_id"] == b["project_id"]
                                && a["project_name"] == b["project_name"]
                                && a["revision"] == b["revision"]
                                && summaries.next().is_none() => {}
                        _ => return Err(0),
                    }
                }
                Ok((rows, status))
            };
            let _ = tx.send(run());
        });
    }
}

#[cfg(test)]
mod note_tests {
    use super::*;
    const ID: &str = "12345678-1234-1234-1234-123456789abc";
    fn device() -> Account {
        let mut a = fixture("notes");
        a.session = Some(Session {
            id: "alice".into(),
            email: "a@example.com".into(),
            access: "access".into(),
            refresh: "unused".into(),
            renew: Instant::now() + Duration::from_secs(600),
        });
        a.project.as_mut().unwrap().rest = |_, method, path, body, token| {
            static DB: std::sync::Mutex<Vec<Value>> = std::sync::Mutex::new(Vec::new());
            assert_eq!(token, "access");
            if path.contains("&kind=eq.project_summary") {
                return Ok(json!([]));
            }
            let mut rows = DB.lock().unwrap();
            match method {
                "GET" => assert!(path.starts_with("/rest/v1/memories?select=")),
                "POST" => {
                    assert!(body.get("owner_id").is_none());
                    rows.push(json!({"id":ID,"owner_id":"alice","kind":body["kind"],"topic_key":body["topic_key"],"body":body["body"],"revision":1}));
                }
                "DELETE" | "PATCH" => {
                    let Some(row) = rows.first_mut() else {
                        return Ok(json!([]));
                    };
                    if path != format!("{TABLE}?id=eq.{ID}&revision=eq.{}", row["revision"]) {
                        return Ok(json!([]));
                    }
                    if method == "DELETE" {
                        return Ok(json!([rows.pop().unwrap()]));
                    }
                    row["body"] = body["body"].clone();
                    row["revision"] = json!(2);
                }
                _ => panic!(),
            }
            Ok(json!(*rows))
        };
        a
    }
    fn finish(a: &mut Account) {
        let now = Instant::now();
        while a.notes.pending.is_some() {
            a.poll();
            assert!(now.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn recall(a: &mut Account) -> Vec<String> {
        let (tx, rx) = mpsc::channel();
        a.recall("hello".into(), tx);
        finish(a);
        rx.try_recv().ok().and_then(Result::ok).unwrap_or_default()
    }
    #[test]
    fn paused_memory_drops_pending_recall_and_rejects_new_saves() {
        let mut a = device();
        a.notes(&json!(["notes", "add", "  "]));
        assert!(a.notes.pending.is_none());
        let (tx, rx) = mpsc::channel();
        a.recall("hello".into(), tx);
        a.pause(true);
        finish(&mut a);
        assert!(rx.try_recv().is_err());
        assert!(!a.learning());
        a.notes(&json!(["notes", "add", "Prefer bullet points"]));
        assert!(a.notes.pending.is_none());
        a.pause(false);
        assert!(a.learning());
    }

    #[test]
    fn two_devices_and_stale_edits() {
        let (mut a, mut b) = (device(), device());
        a.notes(&json!(["notes", "short"]));
        assert!(recall(&mut a)[0].contains("short"));
        assert!(recall(&mut b)[0].contains("short"));
        b.notes(&json!(["notes", "list"]));
        finish(&mut b);
        a.notes(&json!(["notes", "edit", ID, 1, "Use bullets"]));
        finish(&mut a);
        b.notes(&json!(["notes", "edit", ID, 1, "stale"]));
        finish(&mut b);
        assert!(b.notes.status.contains("not saved"));
        assert!(recall(&mut b)[0].contains("bullets"));
        a.notes(&json!(["notes", "delete", ID, 2]));
        finish(&mut a);
        b.notes(&json!(["notes", "edit", ID, 2, "restore"]));
        finish(&mut b);
        assert!(b.notes.status.contains("not saved"));
        assert!(recall(&mut a).is_empty() && recall(&mut b).is_empty());
    }
    #[test]
    fn no_recall_on_failure_or_wrong_owner() {
        let mut a = device();
        a.project.as_mut().unwrap().rest = |_, _, _, _, _| Err(503);
        assert!(recall(&mut a).is_empty());
        assert_eq!(a.notes.status, OFFLINE);
        a.project.as_mut().unwrap().rest =
            |_, _, _, _, _| Ok(json!([{"id":ID,"owner_id":"bob","kind":"preference","body":"private","revision":1}]));
        assert!(recall(&mut a).is_empty());
        assert_eq!(a.notes.status, OFFLINE);
        a.logout("");
        assert!(recall(&mut a).is_empty());
    }
    fn candidate(body: &str) -> MemoryProposed {
        MemoryProposed {
            project_name: None,
            previous: None,
            addition: false,
            proposal_id: "a".repeat(32),
            task_id: 1,
            kind: "preference".into(),
            topic_key: "reply_length".into(),
            body: body.into(),
            sensitive: false,
        }
    }

    #[test]
    fn corrections_match_manual_notes_and_guard_existing_conflicts() {
        let bike = json!({"id":ID,"owner_id":"alice","kind":"preference","topic_key":"manual_1","body":"I own a bike.","revision":2});
        let car = json!({"id":"12345678-1234-1234-1234-123456789abd","owner_id":"alice","kind":"fact","topic_key":"car","body":"I have a car","revision":1});
        let mut a = device();
        a.project.as_mut().unwrap().rest = |_, method, path, body, _| {
            let saved = json!([{"id":ID,"owner_id":"alice","kind":"preference","topic_key":"manual_1","body":"I have a car","revision":3}]);
            if path.contains("&kind=eq.project_summary") {
                return Ok(json!([]));
            }
            if method == "GET" {
                return Ok(saved);
            }
            assert_eq!(method, "PATCH");
            assert_eq!(path, format!("{TABLE}?id=eq.{ID}&revision=eq.2"));
            assert_eq!(body, json!({"body":"I have a car"}));
            Ok(saved)
        };
        let mut p = candidate("I have a car");
        p.kind = "fact".into();
        p.topic_key = "vehicle".into();
        p.previous = Some("I had a bike".into());
        let text = "Earlier I had a bike, now I have a car.";
        a.notes.turn = Some((text.into(), vec![bike.clone()]));
        assert!(!a.propose(p.clone()));
        assert!(a.notes.pending.is_some());
        finish(&mut a);
        assert_eq!(a.notes.status, "Saved.");
        assert_eq!(a.notes.rows.len(), 1);
        assert_eq!(a.notes.rows[0]["id"], ID);
        assert_eq!(a.notes.rows[0]["revision"], 3);
        assert!(recall(&mut a)[0].contains("I have a car"));
        a.notes.turn = Some((text.into(), a.notes.rows.clone()));
        assert!(!a.propose(p.clone()));
        assert!(a.notes.pending.is_none());
        a.notes.turn = Some((text.into(), vec![bike.clone(), car.clone()]));
        assert!(a.propose(p.clone()));
        assert_eq!(a.display()["proposal"]["saved"], true);
        a.notes(&json!(["notes", "both", p.proposal_id, 0, 0]));
        assert!(a.notes.pending.is_none());
        a.notes.turn = Some(("What vehicle do I have?".into(), vec![bike.clone(), car]));
        assert!(a.check_conflicts());
        a.dismiss();
        p.previous = None;
        a.notes.turn = Some(("I have a car".into(), vec![bike]));
        assert!(a.propose(p));
        assert!(a.notes.pending.is_none());
    }

    #[test]
    fn additions_never_replace_and_a_purchase_does_not_imply_a_sale() {
        let mut a = device();
        let bike =
            json!({"id":ID,"owner_id":"alice","kind":"fact","topic_key":"vehicle","body":"I own a bike","revision":1});
        for message in [
            "I bought a car",
            "I also have a car",
            "If I have a car",
            "My friend said I have a car",
        ] {
            let mut proposal = candidate(if message.contains("bought") || message.contains("also") {
                message
            } else {
                "I have a car"
            });
            proposal.kind = "fact".into();
            proposal.topic_key = if message.contains("also") { "vehicle" } else { "car" }.into();
            proposal.addition = message.contains("also");
            a.notes.turn = Some((message.into(), vec![bike.clone()]));
            a.project.as_mut().unwrap().rest = |_, method, _, body, _| {
                if method == "POST" {
                    assert_ne!(body["topic_key"], "vehicle");
                    assert_eq!(body["body"], "I also have a car");
                    return Ok(json!([{"id":ID,"owner_id":"alice","kind":"fact","body":body["body"],"revision":1}]));
                }
                assert_eq!(method, "GET");
                Ok(json!([]))
            };
            assert_eq!(a.propose(proposal), message.contains("bought"));
            assert_eq!(a.notes.pending.is_some(), message.contains("also"));
            finish(&mut a);
            if message.contains("also") {
                assert_eq!(a.notes.status, "Saved.");
            }
            a.dismiss();
        }
    }

    #[test]
    fn consent_and_automatic_learning() {
        for action in [
            "approve", "skip", "timeout", "logout", "dismiss", "auto", "secret", "invented",
        ] {
            let mut a = device();
            a.project.as_mut().unwrap().rest = |_, method, _, body, _| {
                if method == "POST" {
                    assert!(body["body"] == "I have asthma" || body["body"] == "I prefer dark mode");
                    return Ok(
                        json!([{"id":ID,"owner_id":"alice","kind":"preference","body":body["body"],"revision":1}]),
                    );
                }
                Ok(json!([]))
            };
            let text = match action {
                "auto" => "I prefer dark mode",
                "secret" => "My passcode is 123456",
                _ => "I have asthma",
            };
            let mut p = candidate(text);
            if action == "invented" {
                p.body = "I have allergies".into()
            }
            p.sensitive = action == "approve";
            a.notes.turn = Some((text.into(), vec![]));
            let id = p.proposal_id.clone();
            let visible = a.propose(p);
            assert_eq!(visible, !matches!(action, "auto" | "secret" | "invented"));
            if visible {
                assert_eq!(a.display()["proposal"]["body"], text);
                assert!(a.notes.pending.is_none());
                a.notes(&json!(["notes", "approve", "wrong"]));
                assert!(a.notes.pending.is_none());
                match action {
                    "timeout" => a.notes.approval.as_mut().unwrap().3 -= Duration::from_secs(61),
                    "logout" => a.logout(""),
                    "dismiss" => a.dismiss(),
                    "skip" => a.notes(&json!(["notes", "skip", id])),
                    _ => {}
                }
                a.notes(&json!(["notes", "approve", id]));
            }
            assert!(a.display()["proposal"].is_null());
            assert_eq!(a.notes.pending.is_some(), matches!(action, "approve" | "auto"));
            finish(&mut a);
            assert_eq!(a.display()["justSaved"], matches!(action, "approve" | "auto"));
            if let Some(at) = &mut a.notes.saved_at {
                *at -= Duration::from_secs(3);
                assert_eq!(a.display()["justSaved"], false);
            }
        }
    }

    #[test]
    fn scoped_project_recall_and_review() {
        let mut a = device();
        a.project.as_mut().unwrap().rest = |_, method, path, data, _| {
            let mut one = json!({"id":ID,"project_id":ID,"owner_id":"alice","kind":"project_summary","topic_key":"summary","project_name":"Dew","revision":1});
            let mut two = one.clone();
            two["project_name"] = json!("Dew Local");
            two["id"] = json!("12345678-1234-1234-1234-123456789abd");
            two["project_id"] = two["id"].clone();
            if method == "PATCH" {
                assert_eq!(path, format!("{TABLE}?id=eq.{ID}&revision=eq.1"));
                assert_eq!(data["body"], "Use Rust\nWe chose WebView2");
                return Err(503);
            }
            if path.contains("kind=eq.project_summary") {
                assert!(!path.contains("body"));
                return Ok(json!([one, two]));
            }
            one["body"] = json!("Use Rust");
            two["body"] = json!("Use Python");
            let pref = json!({"id":ID,"owner_id":"alice","kind":"preference","body":"Be brief","revision":1});
            if path.contains(&format!("id.eq.{ID}")) {
                Ok(json!([one, pref]))
            } else if path.contains("789abd") {
                Ok(json!([two, pref]))
            } else {
                Ok(json!([pref]))
            }
        };
        let ask = |a: &mut Account, q: &str| {
            let (tx, rx) = mpsc::channel();
            a.recall(q.into(), tx);
            finish(a);
            rx.try_recv().unwrap()
        };
        assert_eq!(ask(&mut a, "Dew Local").unwrap_err(), CLARIFY);
        assert!(a.notes.turn.is_none());
        assert_eq!(ask(&mut a, "Honeydew").unwrap().len(), 1);
        let other = ask(&mut a, "Project \"Dew Local\"").unwrap();
        assert_eq!(other.len(), 2);
        assert!(other[0].contains("brief") && other[1].contains("Python"));
        let first = ask(&mut a, "Dew: We chose WebView2").unwrap();
        assert_eq!(first.len(), 2);
        assert!(first[1].contains("Rust"));
        let mut p = candidate("We chose WebView2");
        p.kind = "project_summary".into();
        p.topic_key = "summary".into();
        p.project_name = Some("Dew".into());
        assert!(!a.propose(p.clone()));
        finish(&mut a);
        assert!(a.notes.status.contains("unconfirmed"));
        assert_eq!(a.display()["justSaved"], false);
        assert!(!ask(&mut a, "Dew").unwrap()[1].contains("WebView2"));
        ask(&mut a, "Project Rain: We chose WebView2").unwrap();
        p.project_name = Some("Rain".into());
        p.sensitive = true;
        assert!(a.propose(p));
        let (_, note, filter, _) = a.notes.approval.as_ref().unwrap();
        assert!(filter.is_empty() && uuid(&note["project_id"]));
    }

    #[test]
    #[ignore = "requires a disposable Supabase test account and a fresh OTP"]
    fn live_project_roundtrip() {
        let p = Project::new(
            &std::env::var("DEW_SUPABASE_URL").unwrap(),
            &std::env::var("DEW_SUPABASE_PUBLISHABLE_KEY").unwrap(),
        )
        .unwrap();
        let email = std::env::var("DEW_TEST_EMAIL").unwrap();
        let token = std::env::var("DEW_TEST_OTP").unwrap();
        let v = https(&p, VERIFY, json!({"type":"email","email":email,"token":token}), None).expect("OTP");
        let session = Session::parse(&v).expect("session");
        assert!(session.email.eq_ignore_ascii_case(&email));
        let access = session.access.clone();
        let mut a = Account {
            project: Some(p.clone()),
            session: Some(session),
            ..Default::default()
        };
        let id = format!("{:?}", windows::core::GUID::new().unwrap()).to_lowercase();
        let name = format!("Test {}", &id[..8]);
        let path = format!("{TABLE}?project_id=eq.{id}");
        let call = |method, path: &str, data| (p.rest)(&p, method, path, data, &access).expect("memory request");
        let test = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let rows = call(
                "POST",
                TABLE,
                json!({"kind":"project_summary","topic_key":"summary",
                "project_id":id,"project_name":name,"body":"Use Rust"}),
            );
            assert!(valid_row(&rows[0], &a.session.as_ref().unwrap().id));
            let (tx, rx) = mpsc::channel();
            a.recall(format!("Project \"{name}\""), tx);
            finish(&mut a);
            assert!(
                rx.try_recv()
                    .unwrap()
                    .unwrap()
                    .iter()
                    .any(|n| n.contains(&name) && n.contains("Use Rust"))
            );
            let filter = format!("{path}&revision=eq.1");
            assert!(call("PATCH", &filter, json!({"body":"Use Python"}))[0]["revision"] == 2);
            assert!(call("PATCH", &filter, json!({"body":"stale"})) == json!([]));
            assert!(call("GET", &path, Value::Null)[0]["body"] == "Use Python");
        }));
        let removed = (p.rest)(&p, "DELETE", &path, Value::Null, &access);
        let logout = https(&p, "logout?scope=local", Value::Null, Some(&access));
        assert!(removed.is_ok() && logout.is_ok(), "check cleanup");
        if let Err(e) = test {
            std::panic::resume_unwind(e)
        }
        assert!(removed.unwrap()[0]["project_id"] == id);
    }

    #[test]
    fn relevance_and_length() {
        assert!(!valid_body(&"x".repeat(301), false));
        assert!(valid_body(&"x".repeat(900), true));
        let rows = json!([{"kind":"fact","body":"Team uses Rust"},{"kind":"project_summary","body":"Rust project"},{"kind":"preference","body":"Be brief"},{"kind":"workflow","body":"Use the calendar"}]);
        let notes = rank(rows.as_array().unwrap(), "Explain the Rust syntax");
        assert_eq!(notes.len(), 2);
        assert!(notes[0].contains("brief") && notes[1].contains("Rust"));
    }
}

fn secret(text: &str) -> bool {
    let s = text.to_lowercase();
    let compact: String = s.chars().filter(|c| c.is_alphanumeric()).collect();
    [
        "password",
        "passcode",
        "passphrase",
        "secret",
        "bearer",
        "authorization",
        "cookie",
        "token",
        "apikey",
        "accesskey",
        "privatekey",
        "servicekey",
        "publishablekey",
        "recoverykey",
        "signingkey",
        "seedphrase",
        "accountnumber",
        "cardnumber",
    ]
    .iter()
    .any(|k| compact.contains(k))
        || ["://", "sk-", "ghp_", "sb_"].iter().any(|k| s.contains(k))
        || s.split(|c: char| !c.is_alphanumeric()).any(|w| {
            matches!(w, "pin" | "otp" | "cvv" | "cvc" | "iban" | "code" | "card" | "routing") || w.chars().count() >= 24
        })
        || s.chars().filter(|c| c.is_numeric()).count() >= 4
}

impl Account {
    pub(super) fn pause(&mut self, paused: bool) {
        self.paused = paused;
        if paused {
            self.dismiss();
            self.notes.waiting = None;
            self.notes.recall = None;
        }
    }

    pub(super) fn learning(&self) -> bool {
        !self.paused && self.session.is_some() && !self.retry
    }
    pub(super) fn dismiss(&mut self) {
        self.notes.turn = None;
        self.notes.approval = None;
    }

    pub(super) fn propose(&mut self, p: MemoryProposed) -> bool {
        let Some((request, rows)) = self.notes.turn.take() else {
            return false;
        };
        if !self.learning()
            || self.notes.pending.is_some()
            || p.task_id == 0
            || p.proposal_id.len() != 32
            || !p.proposal_id.bytes().all(|b| b.is_ascii_hexdigit())
            || !matches!(p.kind.as_str(), "fact" | "preference" | "workflow" | "project_summary")
            || !p.topic_key.starts_with(|c: char| c.is_ascii_lowercase())
            || p.topic_key.len() > 64
            || !p
                .topic_key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            || !valid_body(&p.body, false)
            || p.body.chars().any(char::is_control)
            || !request.contains(&p.body)
            || secret(&p.body)
            || secret(&p.topic_key)
        {
            return false;
        }
        let normalized = |s: &str| s.trim().trim_end_matches('.').to_lowercase();
        let body = normalized(&p.body);
        if p.kind == "project_summary"
            && (p.addition
                || p.previous.is_some()
                || rows.iter().any(|r| normalized(r["body"].as_str().unwrap()) == body))
        {
            return false;
        }
        let review = p.sensitive
            || format!("{} {}", p.topic_key, request)
                .to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| {
                    matches!(
                        word,
                        "health"
                            | "medical"
                            | "asthma"
                            | "diagnosis"
                            | "medication"
                            | "allergies"
                            | "salary"
                            | "income"
                            | "bank"
                            | "passport"
                            | "address"
                            | "ssn"
                    )
                });
        let project = rows.iter().find(|r| r["kind"] == "project_summary");
        if p.kind == "project_summary" {
            let Some(name) = p.project_name else { return false };
            if p.topic_key != "summary"
                || name.trim() != name
                || name.is_empty()
                || name.chars().count() > 120
                || name.chars().any(char::is_control)
                || secret(&name)
                || !request.contains(&name)
            {
                return false;
            }
            let (id, name, mut lines, filter) = if let Some(row) = project {
                let current = row["project_name"].as_str().unwrap();
                if name.to_lowercase() != current.to_lowercase() {
                    return false;
                }
                let old = row["body"].as_str().unwrap();
                if old.lines().any(|line| normalized(line) == body) {
                    return false;
                }
                (
                    row["project_id"].clone(),
                    current.to_owned(),
                    old.lines().collect::<Vec<_>>(),
                    format!("?id=eq.{}&revision=eq.{}", row["id"].as_str().unwrap(), row["revision"]),
                )
            } else {
                let Ok(id) = windows::core::GUID::new() else {
                    return false;
                };
                (json!(format!("{id:?}").to_lowercase()), name, vec![], String::new())
            };
            lines.push(&p.body);
            while lines.join("\n").chars().count() > 900 {
                lines.remove(0);
            }
            let note = json!({"kind":"project_summary","topic_key":"summary","project_id":id,"project_name":name,"body":lines.join("\n")});
            return self.learn_note(p.proposal_id, note, filter, review);
        }
        if p.project_name.is_some() || project.is_some() {
            return false;
        }
        let lower = request.to_lowercase();
        if lower.contains(['?', '"', '\u{201c}', '\u{201d}'])
            || lower.split_whitespace().any(|w| {
                matches!(
                    w,
                    "if" | "might" | "would" | "could" | "hypothetically" | "imagine" | "said"
                )
            })
        {
            return false;
        }
        let old = p.previous.as_deref();
        if let Some((past, current)) = lower.split_once(" now ")
            && (past.contains("i had ") || past.contains("i used to "))
            && !current.contains(body.strip_prefix("now ").unwrap_or(&body))
        {
            return false;
        }
        if let Some(old) = old
            && (p.addition
                || !valid_body(old, false)
                || secret(old)
                || old.chars().any(char::is_control)
                || !request.contains(old)
                || old.contains(&p.body)
                || p.body.contains(old))
        {
            return false;
        }
        let current_key = fact_key(&p.body);
        let same = rows
            .iter()
            .find(|r| fact_key(r["body"].as_str().unwrap()) == current_key);
        let adding = lower
            .split_whitespace()
            .any(|w| matches!(w, "also" | "additionally" | "another" | "too" | "both"));
        let previous = old.map(fact_key);
        let group = subject(&p.body);
        let mut candidates = vec![];
        let mut exact = false;
        for row in &rows {
            let text = row["body"].as_str().unwrap();
            let key = fact_key(text);
            if key == current_key {
                continue;
            }
            let matched = previous.as_ref() == Some(&key);
            let related = previous.as_ref().is_some_and(|k| {
                k.split_whitespace()
                    .skip(1)
                    .any(|w| w.len() > 2 && key.split_whitespace().any(|v| v == w))
            });
            if matched
                || related
                || (row["kind"] == p.kind && row["topic_key"] == p.topic_key)
                || (!group.is_empty() && subject(text) == group)
            {
                candidates.push(row);
                exact |= matched;
            }
        }
        if same.is_some() && (adding || candidates.is_empty()) {
            return false;
        }
        let mut note = json!({"kind":p.kind,"topic_key":p.topic_key,"body":p.body});
        if rows
            .iter()
            .any(|r| r["kind"] == p.kind && r["topic_key"] == p.topic_key)
        {
            note["topic_key"] = json!(format!(
                "{}_{}",
                &p.topic_key[..p.topic_key.len().min(30)],
                p.proposal_id
            ));
        }
        if !adding && !candidates.is_empty() {
            let text = candidates[0]["body"].as_str().unwrap().to_lowercase();
            let clear = old.is_some_and(|before| {
                let before = before.to_lowercase();
                let before = before
                    .strip_prefix("earlier ")
                    .or_else(|| before.strip_prefix("previously "))
                    .unwrap_or(&before);
                let after = body.strip_prefix("now ").unwrap_or(&body);
                let expected = format!("{before} now {after}");
                let statement = normalized(&request);
                let statement = statement
                    .strip_prefix("earlier ")
                    .or_else(|| statement.strip_prefix("previously "))
                    .unwrap_or(&statement);
                statement.replace(", now ", " now ") == expected
                    && before.starts_with("i ")
                    && after.starts_with("i ")
                    && !after
                        .split_whitespace()
                        .any(|w| matches!(w, "and" | "but" | "or" | "not" | "never" | "no" | "might" | "maybe"))
                    && text.starts_with("i ")
                    && !text.contains([',', ';', '\n'])
                    && !text
                        .split_whitespace()
                        .any(|w| matches!(w, "and" | "or" | "but" | "not" | "no" | "never"))
                    && previous.as_ref().and_then(|s| s.split_whitespace().next())
                        == current_key.split_whitespace().next()
                    && ((!group.is_empty() && subject(&text) == group)
                        || (p.topic_key == candidates[0]["topic_key"] && group.is_empty() && subject(&text).is_empty()))
            });
            if !review && exact && clear && candidates.len() == 1 && same.is_none() && !secret(&text) {
                self.save_note(note, revision_filter(candidates[0]));
                return false;
            }
            review_rows(&mut note, &candidates, same);
            return self.learn_note(p.proposal_id, note, String::new(), true);
        }
        self.learn_note(
            p.proposal_id,
            note,
            String::new(),
            review || old.is_some() || (p.addition && !adding),
        )
    }

    pub(super) fn check_conflicts(&mut self) -> bool {
        let Some((request, rows)) = self.notes.turn.take() else {
            return false;
        };
        if !self.learning() || self.notes.approval.is_some() || self.notes.pending.is_some() {
            return false;
        }
        let request = request.to_lowercase();
        for (i, row) in rows.iter().enumerate() {
            let body = row["body"].as_str().unwrap();
            if row["kind"] == "project_summary" || body.to_lowercase().contains(" also ") {
                continue;
            }
            let group = subject(body);
            let topic = row["topic_key"].as_str().unwrap_or_default();
            let shared_topic = !topic.is_empty() && !topic.starts_with("manual_");
            if group.is_empty() && !shared_topic {
                continue;
            }
            let key = fact_key(body);
            let term = key.split_whitespace().last().unwrap_or_default();
            if !request.split(|c: char| !c.is_alphanumeric()).any(|w| {
                !w.is_empty()
                    && (w == group
                        || w == term
                        || (shared_topic && topic.split('_').any(|part| part.len() > 2 && w == part)))
            }) {
                continue;
            }
            if let Some(other) = rows.iter().enumerate().find_map(|(j, r)| {
                let text = r["body"].as_str()?;
                let same_topic = shared_topic && r["topic_key"] == topic;
                (i != j
                    && r["kind"] != "project_summary"
                    && !text.to_lowercase().contains(" also ")
                    && (same_topic || (!group.is_empty() && group == subject(text)))
                    && fact_key(text) != key)
                    .then_some(r)
            }) {
                let Ok(id) = windows::core::GUID::new() else {
                    return false;
                };
                let mut note = json!({"body":body});
                review_rows(&mut note, &[other], Some(row));
                return self.learn_note(format!("{id:?}"), note, String::new(), true);
            }
        }
        false
    }

    fn learn_note(&mut self, id: String, note: Value, filter: String, review: bool) -> bool {
        if review {
            self.notes.approval = Some((id, note, filter, Instant::now()));
        } else {
            self.save_note(note, filter);
        }
        review
    }

    fn save_note(&mut self, note: Value, filter: String) {
        if filter.is_empty() {
            self.sync("POST", filter, note)
        } else {
            self.sync("PATCH", filter, json!({"body":note["body"]}))
        }
    }
}
