//! Whether a task whose agent says it is finished really is.
//!
//! An agent can look something over, say what it would do next and end as if
//! the work were done. So before a task is crossed out, Haiku reads what was
//! asked beside what the agent ran, what that answered, and what it said. An
//! agent also passes over a check that failed, when it knows what should have
//! come out. When the work itself is not there,
//! it says what is left, and the worker sends the agent back to do it.

use crate::haiku::{first, Haiku};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(8);
/// The newest commands are shown, each cut to what tells what it did.
const COMMANDS: usize = 40;
const COMMAND_CHARS: usize = 400;
/// What a command answered is kept for this many of its characters.
const CAME_CHARS: usize = 400;
/// Stands between a command and what it answered.
pub const CAME: &str = "\n=> ";

const PROMPT: &str = r#"An agent works on a person's computer. It was given a request and says it is finished. You get the request, the commands it ran, oldest first, each with what it answered after "=>" when that is known, and its last words. Decide whether the work the person asked for is really done.

Not finished:
- It only looked: it read files, opened a page, a folder or a project, checked how things are, and changed nothing, though the request is to make, fix, change, write, build or set up something.
- Its last words say what it, or somebody, would do next, or that nothing was changed yet, or that something is ready to be started.
- It did only a part, and its own words show that the rest is open.
- It made a plan, a list or notes about the work in place of the work.
- It claims a change, and none of its commands changed anything.
- The last look at the result says that it is not there, such as a check that does not hold or a step that failed, and nothing after it put that right. That the agent knows what should have come out is not enough: what the person has in front of them must be right too.
- They want to know what a message, page or file says, and are told only that it is there, who it is from or its title.

Finished:
- The request is to find out, look up, check, read or tell something, and its last words give the answer, also when the answer is that there is none.
- The request is to open, show, play, close, move or send something, and a command did that. Opening is the whole work when opening is what was asked.
- The thing was already as the person wants it, and its words say so.
- Commands wrote or changed files for what was asked, and its words say the result is there.
- The work was done and its words add an offer or a remark.
- The request is to plan, draft, review or list something, and it did.

You do not judge how good the work is, whether the code is right or whether the way it was done would work. Commands and answers are cut, so never send it back for what seems missing in the code or text it wrote. A step that failed early on and was then done another way is nothing to send it back for, and neither is a check that could not tell. You only tell work that was done from work that was put off.

Commands are often `python3 -m use_linux do ...`, which clicks and types on the desktop in one go; long ones are cut. When the commands and words fit the request and nothing speaks against it, it is finished.

Answer with one JSON object and nothing else: {"finished": true} or {"finished": false, "seen": "<the words, copied from what you were given, that show it is not finished>", "left": "<the work still to be done, in one short sentence that starts with a verb>"}"#;

/// What a judgment is made from.
pub struct Ended<'a> {
    pub request: &'a str,
    pub instructions: &'a [String],
    pub commands: &'a [String],
    pub words: &'a str,
}

/// Says what is left of a request, or `None` when it is finished.
pub type Judge = Arc<dyn Fn(&Ended) -> Option<String> + Send + Sync>;

/// The judge that asks Haiku. One that cannot answer lets the agent's word stand.
pub fn judge() -> Judge {
    let haiku = Mutex::new(Haiku::new(PROMPT));
    Arc::new(move |e| {
        let job = haiku.lock().unwrap().ask(&asked(e).to_string());
        left(&first(&[job], LIMIT).ok().flatten()?)
    })
}

/// What a judgment is made from, as Haiku gets it.
pub(crate) fn asked(e: &Ended) -> Value {
    let cut = |c: &String| c.chars().take(COMMAND_CHARS).collect::<String>();
    let newest = &e.commands[e.commands.len().saturating_sub(COMMANDS)..];
    let cut = |c: &String| match c.split_once(CAME) {
        Some((command, came)) => format!("{}{CAME}{came}", cut(&command.to_string())),
        None => cut(c),
    };
    json!({ "request": e.request, "added_later": e.instructions, "commands": newest.iter().map(cut).collect::<Vec<_>>(), "last_words": e.words })
}

/// What a command answered, in short: of use-linux's long answers which step
/// failed and why, which checks held, and the window in front; of any other the
/// end, where a program says how it went.
pub fn came(output: &str, code: Option<i64>) -> String {
    let output = output.trim();
    let answer = output.find('{').and_then(|at| serde_json::Deserializer::from_str(&output[at..]).into_iter::<Value>().next()?.ok()).filter(|v| v["ok"].is_boolean());
    let Some(v) = answer else {
        let end = output.chars().count().saturating_sub(CAME_CHARS);
        let said: String = output.chars().skip(end).collect();
        return match code {
            Some(c) if c != 0 => format!("failed with status {c}: {said}"),
            _ => said,
        };
    };
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    // A single command answers as a step of `do` does within its `result`.
    let single = [json!({ "command": "it", "ok": v["ok"], "error": v["error"], "result": v })];
    let mut parts = vec![];
    for s in v["steps"].as_array().map_or(&single[..], |s| s) {
        let (command, r) = (text(&s["command"]), &s["result"]);
        if s["ok"] == false {
            let why = [&s["error"], &r["error"], &r["reason"]].into_iter().find(|w| w.is_string()).map(text).unwrap_or_default();
            let tell = r["attempts"].as_array().into_iter().flatten().filter_map(|a| a["choice"].as_str()).last().unwrap_or_default();
            parts.push(format!("FAILED {command} {why} {tell}").trim().to_string());
        } else if r["expected"].is_string() {
            parts.push(format!("holds: {}", text(&r["expected"])));
        }
    }
    if let Some(title) = v["screen"]["active_window"]["title"].as_str() {
        parts.push(format!("in front: {title}"));
    }
    if parts.is_empty() {
        parts.push("ok".into());
    }
    parts.join("; ").chars().take(CAME_CHARS).collect()
}

fn left(answer: &str) -> Option<String> {
    let v: Value = serde_json::from_str(answer.get(answer.find('{')?..=answer.rfind('}')?)?).ok()?;
    (v["finished"] == false).then(|| v["left"].as_str().map(str::trim).filter(|l| !l.is_empty()).unwrap_or("Do the work that was asked for").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_answer_is_told_by_what_failed_and_what_held() {
        let step = |command: &str, ok: bool, result: Value| json!({ "command": command, "ok": ok, "result": result });
        let failed = json!({ "ok": false, "failed_step": 2, "steps": [
            step("key 1", true, json!({ "ok": true, "pointer": { "x": 800 } })),
            step("expect 'the display shows 391'", false, json!({ "ok": false, "expected": "the display shows 391", "attempts": [{ "choice": "does_not_hold" }], "reason": "The outcome does not hold" })),
        ], "screen": { "active_window": { "title": "Calculator" } } });
        assert_eq!(came(&failed.to_string(), Some(1)), "FAILED expect 'the display shows 391' The outcome does not hold does_not_hold; in front: Calculator");
        let held = json!({ "ok": true, "steps": [step("expect 'a'", true, json!({ "ok": true, "expected": "a" }))] });
        assert_eq!(came(&format!("{held}\nSteer: while you worked"), Some(0)), "holds: a");
        assert_eq!(came(r#"{"ok": false, "error": "No window"}"#, Some(1)), "FAILED it No window");
        assert_eq!(came("no such file\n", Some(2)), "failed with status 2: no such file");
        assert_eq!(came(&"x".repeat(5000), Some(0)).len(), CAME_CHARS);
    }

    #[test]
    fn a_long_command_is_cut_and_its_answer_kept() {
        let commands = [format!("{}{CAME}holds: a", "x".repeat(5000))];
        let v = asked(&Ended { request: "", instructions: &[], commands: &commands, words: "" });
        assert_eq!(v["commands"][0].as_str().unwrap(), format!("{}{CAME}holds: a", "x".repeat(COMMAND_CHARS)));
    }
}
