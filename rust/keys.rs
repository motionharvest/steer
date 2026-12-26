//! The services Steer uses, and the key or plan each one is used with.
//!
//! A key saved in Steer's settings is kept in the desktop's keyring. Modulate's
//! and Jev's keys come from the environment when set there, then from Steer's
//! own, then from the ones saved in Screen Prompt 3's settings. Claude and
//! OpenAI are used through the plan the `claude` and `codex` commands are signed
//! in to, or with a key of Steer's own when the settings say so.
//! A key is never printed, and never written to a file.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Service {
    Modulate,
    Jev,
    Claude,
    OpenAi,
}

impl Service {
    /// In the order what is said passes through them.
    pub const ALL: [Service; 4] = [Service::Modulate, Service::Jev, Service::Claude, Service::OpenAi];

    pub fn name(self) -> &'static str {
        match self {
            Service::Modulate => "Modulate",
            Service::Jev => "Jev",
            Service::Claude => "Claude",
            Service::OpenAi => "OpenAI",
        }
    }

    /// Its name in the keyring and in the settings file.
    fn id(self) -> &'static str {
        match self {
            Service::Modulate => "modulate",
            Service::Jev => "jev",
            Service::Claude => "claude",
            Service::OpenAi => "openai",
        }
    }

    /// Whether it can be used through a plan instead of a key.
    pub fn has_plan(self) -> bool {
        matches!(self, Service::Claude | Service::OpenAi)
    }

    /// The environment variables a key is taken from.
    fn variables(self) -> &'static [&'static str] {
        match self {
            Service::Modulate => &["MODULATE_API_KEY"],
            Service::Jev => &["JEV_API_KEY", "TYPESAFE_API_KEY"],
            _ => &[],
        }
    }

    /// Where Screen Prompt 3's settings hold its key.
    fn shared_fields(self) -> &'static [&'static str] {
        match self {
            Service::Modulate => &["modulateApiKey"],
            Service::Jev => &["jevApiKey", "typesafeApiKey"],
            _ => &[],
        }
    }
}

/// Where a key was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    Environment,
    Steer,
    ScreenPrompt3,
}

/// Which of several places holding a key it is taken from: the first with one.
fn first_of(environment: Option<String>, own: impl FnOnce() -> Option<String>, shared: impl FnOnce() -> Option<String>) -> Option<(String, From)> {
    let full = |k: Option<String>| k.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
    full(environment)
        .map(|k| (k, From::Environment))
        .or_else(|| full(own()).map(|k| (k, From::Steer)))
        .or_else(|| full(shared()).map(|k| (k, From::ScreenPrompt3)))
}

/// The key a service is used with, and where it was found.
pub fn key(service: Service) -> Option<(String, From)> {
    let environment = service.variables().iter().filter_map(|v| std::env::var(v).ok()).find(|k| !k.trim().is_empty());
    first_of(environment, || own(service), || shared(service))
}

/// The Jev (TypeSafe) key, or an empty string when none is set.
pub fn jev_key() -> String {
    key(Service::Jev).map(|k| k.0).unwrap_or_default()
}

fn shared(service: Service) -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let text = std::fs::read_to_string(home.join(".config").join("Screen Prompt 3").join("settings.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    service.shared_fields().iter().filter_map(|f| v[*f].as_str()).find(|k| !k.trim().is_empty()).map(str::to_string)
}

/// Steer's own keys as last read, so the keyring is asked once for each.
static OWN: Mutex<Option<HashMap<Service, Option<String>>>> = Mutex::new(None);

/// The keyring's entry. `STEER_KEYRING` names another set of keys, for trying
/// the settings out beside the real ones.
fn entry(service: Service) -> Result<keyring::Entry, keyring::Error> {
    entry_of(service.id())
}

fn entry_of(id: &str) -> Result<keyring::Entry, keyring::Error> {
    let set = std::env::var("STEER_KEYRING").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "steer".into());
    keyring::Entry::new(&set, id)
}

fn own(service: Service) -> Option<String> {
    if cfg!(test) {
        return None;
    }
    if let Some(k) = OWN.lock().unwrap().get_or_insert_default().get(&service) {
        return k.clone();
    }
    let read = entry(service).and_then(|e| e.get_password());
    let found = match read {
        Ok(k) => Some(k),
        Err(keyring::Error::NoEntry) => None,
        // The keyring may only be locked for now: asked again the next time.
        Err(_) => return None,
    };
    OWN.lock().unwrap().get_or_insert_default().insert(service, found.clone());
    found
}

/// Keeps a key in the keyring.
pub fn save(service: Service, key: &str) -> Result<(), String> {
    entry(service).and_then(|e| e.set_password(key)).map_err(|_| "This computer's keyring did not take the key.".to_string())?;
    OWN.lock().unwrap().get_or_insert_default().insert(service, Some(key.to_string()));
    Ok(())
}

/// Takes Steer's own key out of the keyring.
pub fn remove(service: Service) -> Result<(), String> {
    match entry(service).and_then(|e| e.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => {
            OWN.lock().unwrap().get_or_insert_default().insert(service, None);
            Ok(())
        }
        Err(_) => Err("This computer's keyring did not remove the key.".into()),
    }
}

/// The key of one of the user's tool servers (see `tools.rs`).
pub fn tool(id: &str) -> Option<String> {
    entry_of(&format!("tool-{id}")).and_then(|e| e.get_password()).ok()
}

pub fn save_tool(id: &str, key: &str) -> Result<(), String> {
    entry_of(&format!("tool-{id}")).and_then(|e| e.set_password(key)).map_err(|_| "This computer's keyring did not take the key.".into())
}

pub fn remove_tool(id: &str) -> Result<(), String> {
    match entry_of(&format!("tool-{id}")).and_then(|e| e.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err("This computer's keyring did not remove the key.".into()),
    }
}

const FILE: &str = "settings.json";

pub(crate) fn settings() -> Value {
    std::fs::read_to_string(crate::memory::state_dir().join(FILE)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| json!({}))
}

/// Whether Claude or OpenAI is used with a key instead of a plan.
pub fn uses_key(service: Service) -> bool {
    !service.has_plan() || settings()[service.id()] == "key"
}

pub fn use_key(service: Service, on: bool) -> Result<(), String> {
    set(service.id(), json!(if on { "key" } else { "plan" }))
}

pub(crate) fn set(name: &str, to: Value) -> Result<(), String> {
    let mut s = settings();
    s[name] = to;
    let dir = crate::memory::state_dir();
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join(FILE), s.to_string()).map_err(|e| format!("The setting could not be saved: {e}"))
}

/// The variable each command takes a key from. With one set, neither uses its plan.
const CLAUDE_VARIABLE: &str = "ANTHROPIC_API_KEY";
pub const CODEX_VARIABLE: &str = "CODEX_API_KEY";

/// Has a `claude` or `codex` command use the plan or the key the settings say.
pub fn sign(cmd: &mut Command, service: Service) {
    let variable = if service == Service::Claude { CLAUDE_VARIABLE } else { CODEX_VARIABLE };
    let own = if uses_key(service) { own(service) } else { None };
    match own {
        Some(k) => cmd.env(variable, k),
        None => cmd.env_remove(variable),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_comes_from_the_environment_then_steer_then_screen_prompt_3() {
        let k = |s: &str| Some(s.to_string());
        assert_eq!(first_of(k(" a "), || k("b"), || k("c")), Some(("a".into(), From::Environment)));
        assert_eq!(first_of(k(" "), || k("b"), || k("c")), Some(("b".into(), From::Steer)));
        assert_eq!(first_of(None, || None, || k("c")), Some(("c".into(), From::ScreenPrompt3)));
        assert_eq!(first_of(None, || None, || k("")), None);
    }
}
