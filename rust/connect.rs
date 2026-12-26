//! Whether each service Steer uses can be used: the check of a key as it is
//! saved, and the sign-in to a plan through the `claude` and `codex` commands.
//! Everything here waits for an answer, so none of it is for the window's thread.

use crate::keys::Service;
use serde_json::{json, Value};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tungstenite::Message;

const WAIT: Duration = Duration::from_secs(10);

/// The command a plan is signed in to, clear of any key in the environment.
fn command(service: Service, args: &[&str]) -> Command {
    let mut c = match service {
        Service::Claude => Command::new("claude"),
        _ => Command::new("codex"),
    };
    c.args(args).env_remove("ANTHROPIC_API_KEY").env_remove(crate::keys::CODEX_VARIABLE).current_dir("/tmp");
    c
}

/// The plan a service's command is signed in to, by its name, such as "Max plan".
pub fn plan(service: Service) -> Option<String> {
    let args: &[&str] = if service == Service::Claude { &["auth", "status"] } else { &["login", "status"] };
    let out = command(service, args).stdin(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = [out.stdout, out.stderr].concat();
    Some(plan_name(service, &String::from_utf8_lossy(&text)))
}

fn plan_name(service: Service, said: &str) -> String {
    if service != Service::Claude {
        return if said.contains("ChatGPT") { "ChatGPT plan" } else { "Signed in" }.into();
    }
    let v: Value = serde_json::from_str(said).unwrap_or_default();
    match v["subscriptionType"].as_str().map(|s| (s.chars().next(), s)) {
        Some((Some(first), s)) => format!("{}{} plan", first.to_uppercase(), &s[first.len_utf8()..]),
        _ => "Signed in".into(),
    }
}

/// Starts the sign-in, which opens the browser and ends by itself once it is done there.
pub fn sign_in(service: Service) -> Result<Child, String> {
    let args: &[&str] = if service == Service::Claude { &["auth", "login", "--claudeai"] } else { &["login"] };
    // Its input stays open: `claude` also waits there, for a code typed by hand.
    let started = command(service, args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    started.map_err(|_| format!("The {} command is not installed on this computer.", if service == Service::Claude { "claude" } else { "codex" }))
}

/// Asks a service whether it takes this key, with the smallest request it has.
pub fn check(service: Service, key: &str) -> Result<(), String> {
    let http = ureq::AgentBuilder::new().timeout(WAIT).build();
    let bearer = format!("Bearer {key}");
    let answer = match service {
        Service::Modulate => return check_modulate(crate::listener::STREAM_URL, key),
        Service::Jev => http.post(crate::link::JEV_URL).set("authorization", &bearer).send_json(json!({
            "model": crate::link::JEV_MODEL,
            "state": { "said": "hello" },
            "questions": { "greeting": { "type": "noul", "instructions": "Is this a greeting?" } },
        })),
        Service::Claude => http.get("https://api.anthropic.com/v1/models").set("x-api-key", key).set("anthropic-version", "2023-06-01").call(),
        Service::OpenAi => http.get("https://api.openai.com/v1/models").set("authorization", &bearer).call(),
    };
    match answer {
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(401 | 403, _)) => Err(refused(service)),
        Err(ureq::Error::Status(code, _)) => Err(format!("{} answered with error {code}. Try again in a moment.", service.name())),
        Err(_) => Err(unreachable(service)),
    }
}

fn refused(service: Service) -> String {
    format!("{} did not accept that key. Copy it again and paste the whole key.", service.name())
}

fn unreachable(service: Service) -> String {
    format!("{} could not be reached. Check the connection and try again.", service.name())
}

/// Modulate only says whether it takes a key by closing the stream or keeping
/// it open, so a moment of silence is streamed to it and then ended.
fn check_modulate(base: &str, key: &str) -> Result<(), String> {
    let service = Service::Modulate;
    let mut ws = match tungstenite::connect(crate::listener::stream_url(base, key, "en")) {
        Ok((ws, _)) => ws,
        Err(tungstenite::Error::Http(r)) if matches!(r.status().as_u16(), 401 | 403) => return Err(refused(service)),
        Err(_) => return Err(unreachable(service)),
    };
    let tcp = match ws.get_ref() {
        tungstenite::stream::MaybeTlsStream::Plain(s) => Some(s),
        tungstenite::stream::MaybeTlsStream::NativeTls(s) => Some(s.get_ref()),
        _ => None,
    };
    if let Some(s) = tcp {
        let _ = s.set_read_timeout(Some(WAIT));
    }
    // A quarter of a second of silence, then the empty text that ends a stream.
    let _ = ws.send(Message::Binary(vec![0u8; 8000].into()));
    let _ = ws.send(Message::Text("".into()));
    let began = Instant::now();
    while began.elapsed() < WAIT {
        match ws.read() {
            Ok(Message::Close(frame)) => {
                return match frame.map(|f| u16::from(f.code)) {
                    None | Some(1000 | 1005) => Ok(()),
                    Some(4001) => Err(refused(service)),
                    code => Err(format!("Modulate said: {}", crate::listener::close_reason(code).0)),
                };
            }
            Ok(Message::Text(t)) if t.contains("\"done\"") => return Ok(()),
            Ok(_) => {}
            Err(tungstenite::Error::ConnectionClosed) => return Ok(()),
            Err(_) => return Err(unreachable(service)),
        }
    }
    Err(unreachable(service))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_is_named_from_what_its_command_says() {
        assert_eq!(plan_name(Service::Claude, r#"{"loggedIn":true,"subscriptionType":"max"}"#), "Max plan");
        assert_eq!(plan_name(Service::Claude, r#"{"loggedIn":true,"subscriptionType":null}"#), "Signed in");
        assert_eq!(plan_name(Service::OpenAi, "Logged in using ChatGPT\n"), "ChatGPT plan");
        assert_eq!(plan_name(Service::OpenAi, "Logged in using an API key"), "Signed in");
    }
}
