//! Cleaning up after a task: what it opened only for its work is closed again.
//!
//! The gate writes down what each of an agent's commands opened, by comparing
//! the desktop before and after it (gate/use_linux/tidy.py). That decides what
//! may be closed at all: nothing the user opened or has used is ever offered.
//! When the task has ended, Haiku reads what is left beside what was asked, and
//! says which of it the user wanted to see and which only served the work. With
//! no answer, everything stays.

use crate::haiku::{first, Haiku};
use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(10);

const PROMPT: &str = r#"An agent worked on a person's computer for one request, and that work has ended. You get the request, how it ended, the agent's last words, and what the agent opened that is still open: windows, browser tabs and background programs. The person does not want it left lying around, but does want what they asked for. Decide what to close.

Close what only served the work: a page read to find something out, a terminal used to run a command, a file opened to look something up or to check the result, a settings window that was changed and is done with, a program started to test something.

Leave open:
- What the request asks to open, show, play, start, run or keep, and the thing that is its result, such as the document they asked for, the page they asked to see, or the server they asked to start.
- What the last words point the person to, or what waits for them.
- What a program needs that stays open, and a helper that other programs share, such as `ssh-agent`, `gpg-agent`, a keyring or a container service, whatever started it.
- Anything you are not sure about.

When the request was dropped, the person no longer wants it: close what it opened, unless it holds something they may want.

"in_front" says that another window is in front than the one the person was using. "back" is true when theirs should come back to the front, because the agent only passed through the other one to do the work: to send a message, fill something in, change or look up something there. It is false when the request is to open, show or switch to something, or when the person has to go on in the window that is in front.

Answer with one JSON object and nothing else: {"close": ["<id>", ...], "back": true or false}"#;

/// A task that has ended, and what it leaves on the desktop.
pub struct Ended {
    pub request: String,
    pub added: Vec<String>,
    /// "done", "failed" or "dropped".
    pub how: &'static str,
    pub words: String,
    pub opened: Value,
    /// The user's own window, when another is in front now.
    pub front: Value,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Choice {
    pub close: Vec<String>,
    pub back: bool,
}

/// Says what to close, or `None` to leave everything.
pub type Tidy = Arc<dyn Fn(&Ended) -> Option<Choice> + Send + Sync>;

pub fn tidy() -> Tidy {
    let haiku = Mutex::new(Haiku::new(PROMPT));
    Arc::new(move |e| {
        let asked = haiku.lock().unwrap().ask(&question(e));
        choice(&first(&[asked], LIMIT).ok().flatten()?)
    })
}

fn question(e: &Ended) -> String {
    json!({ "request": e.request, "added_later": e.added, "ended": e.how, "last_words": e.words, "opened": e.opened, "in_front": e.front }).to_string()
}

fn choice(answer: &str) -> Option<Choice> {
    let v: Value = serde_json::from_str(answer.get(answer.find('{')?..=answer.rfind('}')?)?).ok()?;
    let close = v["close"].as_array()?.iter().filter_map(|i| i.as_str().map(str::to_string)).collect();
    Some(Choice { close, back: v["back"] == true })
}

/// Runs the gate's `tidy` command for the task whose folder is `own`.
fn gate(folder: &Path, env: &[(String, String)], gate: &Path, own: &Path, args: &[&str]) -> Option<Value> {
    let out = Command::new("python3")
        .args(["-m", "use_linux", "tidy"])
        .args(args)
        .current_dir(folder)
        .envs(env.iter().cloned())
        .env("STEER_GATE_DIR", gate)
        .env("STEER_OWN", own)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    serde_json::from_slice(&out.stdout).ok()
}

/// Cleans up after a task, and gives what had to stay open. `gate` is a gate
/// folder of its own: a `closed` file in it ends this, as it ends an agent.
pub fn clean(folder: &Path, env: &[(String, String)], gate_dir: &Path, own: &Path, choose: Option<&Tidy>, mut ended: Ended) -> Vec<String> {
    let stopped = || gate_dir.join("closed").exists();
    let mut left = vec![];
    if let (Some(choose), false) = (choose, stopped()) {
        let now = gate(folder, env, gate_dir, own, &["list"]).unwrap_or_default();
        (ended.opened, ended.front) = (now["opened"].clone(), now["front"].clone());
        if ended.opened.as_array().is_some_and(|o| !o.is_empty()) || ended.front.is_object() {
            if let Some(c) = choose(&ended).filter(|c| (c.back || !c.close.is_empty()) && !stopped()) {
                let mut args = vec!["close", if c.back { "back" } else { "stay" }];
                args.extend(c.close.iter().map(String::as_str));
                let done = gate(folder, env, gate_dir, own, &args).unwrap_or_default();
                let titles = done["left"].as_array().into_iter().flatten().filter_map(|w| w["title"].as_str());
                left = titles.map(|t| t.trim_start_matches(['*', '•', '●', ' ']).to_string()).collect();
            }
        }
    }
    if !stopped() {
        // Its own files go too, but not from under a program that has them, or
        // when its last words send the user there.
        let tmp = own.join("tmp");
        let shown = ended.words.contains(&*tmp.to_string_lossy());
        if !shown && !gate(folder, env, gate_dir, own, &["files"]).is_some_and(|v| v["in_use"] == true) {
            let _ = std::fs::remove_dir_all(own);
        } else {
            let _ = std::fs::remove_file(own.join("opened.json"));
        }
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_names_what_to_close_and_no_answer_closes_nothing() {
        assert_eq!(choice(r#"Sure: {"close": ["w12", "t0"], "back": true}"#), Some(Choice { close: vec!["w12".into(), "t0".into()], back: true }));
        assert_eq!(choice(r#"{"close": []}"#), Some(Choice::default()));
        assert_eq!(choice("I would close the terminal"), None);
    }
}
