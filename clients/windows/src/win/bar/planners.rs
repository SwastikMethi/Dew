use super::super::memory::{VAULT_CHANGED, VAULT_VERIFY};
use serde_json::{Value, json};
use std::os::windows::process::CommandExt;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
};

#[derive(Default)]
pub(super) struct Planners {
    connections: BTreeMap<String, Value>,
    verified: BTreeMap<String, Vec<String>>,
    active: Option<(String, String)>,
    pending: Option<Receiver<(Value, Value)>>,
    child: Option<std::process::Child>,
    inventory: Value,
    speech: Value,
    pub(super) speech_changed: bool,
    pub(super) speech_choice: Option<(String,Value)>,
    speech_pending: bool,
    pub(super) libra_pending: bool,
    saved: Vec<Value>,
    pub(super) vault_error: String,
    vault_code: String,
    vault_restore: bool,
    checking: bool,
    pub(super) in_bar: bool,
    resume: bool,
    progress: Value,
    event: Value,
    pub(super) revision: u64,
    pub(super) required: bool,
    pub(super) default: Option<(String, String)>,
}

impl Drop for Planners {
    fn drop(&mut self) {
        self.cancel()
    }
}

impl Planners {
    pub(super) fn selection(&self) -> Option<Value> {
        let (vendor, model) = self.active.as_ref()?;
        let mut request = self.connections.get(vendor)?.clone();
        request["model"] = json!(model);
        request["models"] = Value::Null;
        Some(request)
    }
    pub(super) fn reset(&mut self) {
        let required = self.required;
        *self = Self::default();
        self.required = required;
    }
    pub(super) fn bar_state(&self) -> Value {
        json!({"active":self.active,"verified":self.verified,"revision":self.revision,
            "pending":self.busy(),"testing":self.in_bar && self.busy(),
            "error":if self.in_bar || self.resume { &self.event["error"] } else { &Value::Null },
            "connections":self.connections.iter().map(|(k,v)|(k,&v["models"])).collect::<BTreeMap<_,_>>(),
            "destinations":self.connections.iter().map(|(k,v)|(k,&v["url"])).collect::<BTreeMap<_,_>>()})
    }
    pub(super) fn resume_chatgpt(&mut self, preferred: &Value) {
        if preferred[0] == "chatgpt" && preferred[1].is_string() && !self.busy() {
            self.resume = true;
            self.revision += 1;
            self.event = Value::Null;
            if self.start(json!({"vendor":"chatgpt","resume":preferred[1],"url":"","key":""})).is_none() {
                self.event = json!({"error":"The bundled model service is unavailable."});
            }
        }
    }
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn state(&self) -> Value {
        json!({"saved":self.saved,"vaultError":self.vault_error,"vaultCode":self.vault_code,"vaultRestore":self.vault_restore,"checking":self.checking && !self.in_bar,"inBar":self.in_bar,"resume":self.resume,"inventory":self.inventory,"speech":self.speech,"speechPending":self.speech_pending,"progress":self.progress,"active":self.active,"verified":self.verified,"pending":self.pending.is_some(),"event":self.event,"revision":self.revision,
            "destinations":self.connections.iter().map(|(k,v)|(k,&v["url"])).collect::<BTreeMap<_,_>>(),
            "connections":self.connections.iter().map(|(k,v)|(k,&v["models"])).collect::<BTreeMap<_,_>>()})
    }
    pub(super) fn choose(&mut self, v: &Value) {
        let (Some(vendor), Some(model)) = (v[1].as_str(), v[2].as_str()) else {
            return;
        };
        if self
            .verified
            .get(vendor)
            .is_some_and(|models| models.iter().any(|m| m == model))
        {
            self.active = Some((vendor.to_owned(), model.to_owned()));
            self.event = Value::Null;
            self.revision += 1;
        }
    }
    pub(super) fn action(&mut self, m: &Value, busy: bool) {
        let Some(vendor) = m[1].as_str() else { return };
        if m[0] == "cancel" {
            let cleanup = self.speech_pending;
            self.cancel();
            self.event = Value::Null;
            self.revision += 1;
            if cleanup {
                self.start(json!({"vendor":"speech","action":"list"}));
            }
            return;
        }
        if self.pending.is_some() {
            return;
        }
        if m[0] == "test-model" && m[4] != self.revision { return; }
        self.in_bar = m[0] == "test-model";
        self.resume = false;
        self.event = Value::Null;
        self.revision += 1;
        if busy {
            self.event = json!({"error":"Finish the current task or model setup first."});
            return;
        }
        let request = match m[0].as_str() {
            Some("local") if vendor == "speech" => {
                let mut request = json!({"vendor":vendor,"action":m[2],"model":m[3]});
                if m[2] != "list" && (!matches!(m[2].as_str(),Some("pull"|"repair"|"delete"))
                    || !matches!(m[3].as_str(),Some("turbo"|"shunya"|"libra"|"turbo-cuda"|"shunya-cuda"|"libra-cuda"))) {
                    return;
                }
                if m[2] == "pull" {
                    if !matches!(m[3].as_str(),Some("turbo"|"shunya"|"libra")) ||
                        !matches!(m[4].as_u64(),Some(0..=2)) || m[5].as_u64().is_none() { return; }
                    request["device"] = m[4].clone();
                }
                request
            }
            Some("local") if vendor == "ollama" => {
                if m[2] == "delete"
                    && self
                        .active
                        .as_ref()
                        .is_some_and(|(v, model)| v == vendor && m[3] == *model)
                {
                    self.active = None;
                }
                json!({"vendor":vendor,"action":m[2],"model":m[3]})
            }
            Some("connect") if !matches!(vendor, "ollama" | "speech") => {
                self.required = true;
                json!({"vendor":vendor,"key":m[2].as_str().unwrap_or_default(),"url":m[3].as_str().unwrap_or_default()})
            }
            Some("disconnect") => {
                if self.default.as_ref().is_some_and(|(v,_)| v==vendor) { self.default = None; }
                self.connections.remove(vendor);
                self.verified.remove(vendor);
                if self.active.as_ref().is_some_and(|(v, _)| v == vendor) {
                    self.active = None
                }
                self.event = Value::Null;
                return;
            }
            Some("planner" | "test-model") => {
                let Some(mut request) = self.connections.get(vendor).cloned() else {
                    return;
                };
                let Some(index) = m[2].as_u64() else { return };
                let model = request["models"][index as usize].clone();
                if !model.is_string() || (self.in_bar && model != m[3]) {
                    return;
                }
                request["model"] = model;
                request["models"] = Value::Null;
                request
            }
            _ => return,
        };
        if self.start(request).is_none() {
            self.event = json!({"error":"The bundled model service is unavailable."});
        }
    }

    fn cancel(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.checking = false;
        self.speech_pending = false;
        self.libra_pending = false;
        self.pending = None;
        self.progress = Value::Null;
    }

    fn start(&mut self, request: Value) -> Option<()> {
        let python = crate::brain::bundled_python(&std::env::current_exe().ok()?)?;
        let speech = request["vendor"] == "speech";
        let module = if speech { "freefall.windows_speech" } else { "freefall.windows_models" };
        let mut child = Command::new(python)
            .args(["-I", "-B", "-m", module])
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        child.stdin.take()?.write_all(request.to_string().as_bytes()).ok()?;
        let stdout = child.stdout.take()?;
        self.speech_pending = speech;
        self.libra_pending = speech
            && matches!(request["model"].as_str(), Some("libra" | "libra-cuda"))
            && matches!(request["action"].as_str(), Some("pull" | "delete" | "repair"));
        self.checking = !speech && !request["action"].is_string();
        if self.checking {
            let message = if request["model"].is_string() { "Testing screen support" }
                else if request["vendor"] == "chatgpt" { "Checking ChatGPT sign-in" } else { "Loading models" };
            self.progress = json!({"progress":message});
        }
        self.child = Some(child);
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(reply) = serde_json::from_str::<Value>(&line) {
                    if reply["progress"].is_string() {
                        if tx.send((Value::Null, reply)).is_err() {
                            return;
                        }
                    } else {
                        let _ = tx.send((request, reply));
                        return;
                    }
                }
            }
            let _ = tx.send((request, json!({"error":"Model service stopped. Retry the operation."})));
        });
        Some(())
    }

    pub(super) fn vault(&mut self, m: &Value, call: impl FnOnce(Value) -> Result<Value, u32> + Send + 'static) {
        if self.pending.is_some() {
            return;
        }
        self.vault_error.clear();
        self.vault_code.clear();
        self.vault_restore = false;
        self.revision += 1;
        self.in_bar = false;
        self.resume = false;
        let op = m[1].as_str().unwrap_or_default();
        let vendor = m[2].as_str().unwrap_or_default();
        let row = self
            .saved
            .iter()
            .find(|r| r["provider"] == vendor)
            .cloned()
            .unwrap_or(Value::Null);
        let body = match op {
            "list" => Value::Null,
            "save" => {
                let Some(active) = self.selection() else { return };
                if active["vendor"] != vendor || active["key"].as_str().is_none_or(str::is_empty) {
                    return;
                }
                json!({"op":"save","vendor":vendor,"endpoint":active["url"],"chosen_model":active["model"],"api_key":active["key"],"expected":row["revision"]})
            }
            "restore" | "remove" if row.is_object() && row["revision"] == m[3] => {
                json!({"op":op,"vendor":vendor,"endpoint":row["destination"],"expected":row["revision"]})
            }
            _ => return,
        };
        let request = json!({"vendor":vendor,"op":op,"url":body["endpoint"],"model":body["chosen_model"]});
        self.event = Value::Null;
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let reply = match call(body) {
                Ok(data) => json!({"vault":data}),
                Err(status) => json!({"vaultCode":match status {
                    VAULT_VERIFY => "verification-expired",
                    VAULT_CHANGED => "key-changed",
                    0 => "network",
                    404 | 403 | 429 => "unavailable",
                    _ => "unknown",
                },"vaultError":match status {
                    VAULT_VERIFY if request["op"] == "restore" => "Verify your email again, then restore your key within 5 minutes.",
                    VAULT_VERIFY => "Verify your email again, then change your saved key within 5 minutes.",
                    VAULT_CHANGED => "This saved key changed. Refresh saved keys and try again.",
                    404 => "Saved keys are unavailable on this server. Check the provider connections migration.",
                    401 => "Your Dew session expired. Sign in again under Providers.",
                    403 => "This Dew account cannot access saved keys.",
                    400 => "The saved key request could not be completed. Refresh saved keys and try again.",
                    0 => "Could not reach saved keys. Check your connection and retry.",
                    429 => "Too many requests. Retry saved keys later.",
                    _ => "Saved keys are temporarily unavailable. Try again later.",
                }}),
            };
            let _ = tx.send((request, reply));
        });
    }

    pub(super) fn poll(&mut self) {
        let Some(rx) = &self.pending else { return };
        let (mut request, mut reply) = loop {
            let Ok((request, reply)) = rx.try_recv() else { return };
            if reply["progress"].is_string() {
                self.progress = reply;
                continue;
            }
            break (request, reply);
        };
        self.cancel();
        self.revision += 1;
        let vendor = request["vendor"].as_str().unwrap().to_owned();
        if reply["error"].is_string() {
            reply["operation"] = json!(match vendor.as_str() {
                "speech" => "speech",
                "ollama" => "local-model",
                _ => "provider",
            });
        }
        if vendor == "speech" {
            if reply["speech"].is_object() {
                self.speech = reply["speech"].clone();
                self.speech_changed = true;
                if request["action"] == "pull" {
                    self.speech_choice = Some((request["model"].as_str().unwrap().into(),request["device"].clone()));
                }
                self.event = json!({"operation":"speech","speech":request["model"],"action":request["action"],"error":reply["error"]});
            } else {
                self.event = reply;
            }
        } else if let Some(error) = reply["vaultError"].as_str() {
            self.vault_error = error.to_string();
            self.vault_restore = request["op"] == "restore";
            self.vault_code = reply["vaultCode"].as_str().unwrap_or_default().to_owned();
        } else if let Some(data) = reply.get("vault") {
            self.event = Value::Null;
            match request["op"].as_str() {
                Some("list") => self.saved = data.as_array().cloned().unwrap_or_default(),
                Some("restore") => {
                    if data["key"].is_string() {
                        let request =
                            json!({"vendor":vendor,"url":request["url"],"key":data["key"],"revision":data["revision"]});
                        if self.start(request).is_none() {
                            self.event = json!({"error":"Cannot verify the restored connection."})
                        }
                    }
                }
                Some("save" | "remove") => {
                    self.saved.retain(|r| r["provider"] != vendor);
                    if request["op"] == "save" {
                        self.saved.push(json!({"provider":vendor,"destination":request["url"],"model":request["model"],"revision":data["revision"]}));
                        if let Some(c) = self.connections.get_mut(&vendor) {
                            c["revision"] = data["revision"].clone()
                        }
                    } else {
                        self.connections.remove(&vendor);
                        self.verified.remove(&vendor);
                        if self.active.as_ref().is_some_and(|(v, _)| *v == vendor) {
                            self.active = None
                        }
                    }
                }
                _ => (),
            }
        } else if reply["inventory"].is_object() {
            self.inventory = reply["inventory"].clone();
            let models = self.inventory["installed"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            if let Some(verified) = self.verified.get_mut("ollama") {
                verified.retain(|m| models.contains(m));
                if verified.is_empty() {
                    self.verified.remove("ollama");
                }
            }
            self.connections
                .insert(vendor, json!({"vendor":"ollama","models":models,"url":"","key":""}));
            self.event = Value::Null;
        } else if let Some(model) = reply["verified"].as_str() {
            let models = self.verified.entry(vendor.clone()).or_default();
            if !models.iter().any(|m| m == model) {
                models.push(model.to_string())
            }
            self.active = Some((vendor.clone(), model.to_string()));
            if !self.in_bar { self.default = self.active.clone(); }
            self.required = true;
            self.event = if self.in_bar { Value::Null } else { json!({"selected":vendor}) };
        } else if reply["models"].is_array() {
            request["models"] = reply["models"].clone();
            request["url"] = reply["url"].clone();
            let resume = request.as_object_mut().unwrap().remove("resume");
            self.connections.insert(vendor.clone(), request);
            self.verified.remove(&vendor);
            if self.active.as_ref().is_some_and(|(v, _)| *v == vendor) {
                self.active = None
            }
            if let Some(Value::String(model)) = resume {
                if reply["models"].as_array().is_some_and(|rows| rows.iter().any(|m| m == &model)) {
                    self.verified.insert(vendor.clone(), vec![model.clone()]);
                    self.active = Some((vendor, model));
                    self.event = Value::Null;
                } else {
                    self.event = json!({"error":"Your saved ChatGPT model is unavailable. Choose another model."});
                }
            } else {
                self.event = json!({"connected":vendor});
            }
        } else {
            self.event = reply
        }
    }
}

#[test]
fn keys_never_reach_the_page_or_survive_account_changes() {
    let mut p = Planners::default();
    p.connections
        .insert("openai".into(), json!({"key":"secret-test","models":["one"]}));
    assert_eq!(p.bar_state()["connections"]["openai"][0], "one");
    assert!(!p.bar_state().to_string().contains("secret-test"));
    p.verified.insert("openai".into(), vec!["one".into()]);
    p.choose(&json!(["use", "openai", "other"]));
    assert!(p.selection().is_none());
    p.choose(&json!(["use", "openai", "one"]));
    assert!(!p.state().to_string().contains("secret-test"));
    assert_eq!(p.selection().unwrap()["key"], "secret-test");
    p.reset();
    assert!(p.selection().is_none());
    assert!(p.connections.is_empty());
}

#[test]
fn resume_only_available_model_and_keep_it_on_sync_failure() {
    let mut p = Planners::default();
    for name in ["missing", "one"] {
        let (tx,rx) = mpsc::channel();
        p.pending = Some(rx);
        tx.send((json!({"vendor":"chatgpt","resume":name}), json!({"models":["one","two"],"url":""}))).unwrap();
        p.poll();
        assert_eq!(p.selection().is_some(), name=="one");
    }
    assert_eq!(p.bar_state()["connections"]["chatgpt"], json!(["one","two"]));
    assert_eq!(p.bar_state()["verified"]["chatgpt"], json!(["one"]));
    p.vault(&json!(["vault","list",""]), |_| Err(404));
    for _ in 0..100 {
        p.poll();
        if !p.busy() { break; }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(p.vault_error.contains("migration"));
    assert_eq!(p.selection().unwrap()["model"], "one");
    assert!(p.bar_state()["error"].is_null());
    p.action(&json!(["test-model","chatgpt",1,"two",0]), false);
    assert!(!p.busy());
}
