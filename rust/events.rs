//! Steer's session events and the state the panel draws from them.
//!
//! The events are the JSON objects the session emits (see `session.rs`), one
//! per line with `--headless`:
//!
//! ```text
//! { "type": "list", "tasks": [{ "id", "text", "status", "instructions" }], "working", "current" }
//! { "type": "step", "id", "command" }        the task's agent started a command
//! { "type": "doing", "id", "text" }          what it is doing now, in plain words
//! { "type": "message", "kind", "id", "text" } the worker's message; a held one may be a question
//! { "type": "heard", "id", "text", "final", "quiet_ms" } the listener heard the user
//! { "type": "flag", "id" }                 a stretch of it is read as a possible request
//! { "type": "talk", "id", "unfinished" }   a reading that changed nothing
//! { "type": "ready", "tasks" }             tasks that may start now
//! { "type": "command", "id", "label" }       an utterance became a list change
//! { "type": "voice", "state", "text", "reason" }
//! { "type": "listener", "state" }            connecting, open, reconnecting, closed
//! { "type": "error", "where", "message" }
//! { "type": "ask", "text" }                 Steer's own question, drawn until the user answers
//! { "type": "paused", "paused" }            Steer stopped or went back to acting on speech
//! { "type": "call", "on" }                 a call began, and Steer is quiet until it is over
//! { "type": "trace", "open", "now", "items": [{ "id", "under", "label", "text", "task", "done" }] }
//!                                           the whole tree beside the circle, after each change
//! ```
//!
//! The list is replaced whole by each `list` event; the panel keeps no list of
//! its own. Steps and relayed messages are kept per task id, last one wins.

use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The task id a question of Steer's own is drawn under.
pub const ASK_ID: &str = "steer";

/// How many transcript lines the panel keeps.
pub const MAX_LINES: usize = 10;

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Task {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    pub text: String,
    pub status: String,
    #[serde(default)]
    pub instructions: Vec<String>,
}

/// One line of the trace, in the order it is drawn among its siblings.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct TraceItem {
    pub id: u32,
    /// The item it is drawn below; none for a topic.
    #[serde(default)]
    pub under: Option<u32>,
    #[serde(default)]
    pub label: String,
    pub text: String,
    /// Something being done, marked with a ring; an idea or a detail is not.
    #[serde(default)]
    pub task: bool,
    /// The number of that task on the list.
    #[serde(default)]
    pub of: Option<u32>,
    /// Being worked on now; a task that is not, and not done, is waiting.
    #[serde(default)]
    pub working: bool,
    #[serde(default)]
    pub done: bool,
    /// A request that is done and waits to be acknowledged.
    #[serde(default)]
    pub review: bool,
    /// Set aside until it is resumed.
    #[serde(default)]
    pub frozen: bool,
    /// Its work stopped as Steer closed, and waits to be resumed.
    #[serde(default)]
    pub paused: bool,
    /// Only talked about, with no work to it: kept, and not drawn.
    #[serde(default)]
    pub aside: bool,
    /// Where on a call it was said, which a click opens.
    #[serde(default)]
    pub said: Option<Said>,
}

/// A line of a call's transcript.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Said {
    pub call: std::path::PathBuf,
    pub line: u32,
    /// When it was said, to be shown.
    pub clock: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    List {
        tasks: Vec<Task>,
        #[serde(default, deserialize_with = "opt_id_string")]
        current: Option<String>,
    },
    Doing {
        #[serde(deserialize_with = "id_string")]
        id: String,
        text: String,
    },
    Step {
        #[serde(deserialize_with = "id_string")]
        id: String,
        command: String,
    },
    Message {
        #[serde(deserialize_with = "id_string")]
        id: String,
        text: String,
        #[serde(default)]
        kind: String,
    },
    Heard {
        #[serde(deserialize_with = "id_string")]
        id: String,
        text: String,
        #[serde(default)]
        r#final: bool,
        /// How long the user must be quiet before a request starts.
        #[serde(default)]
        quiet_ms: Option<u64>,
    },
    /// A stretch that may be a request is being read.
    Flag {
        id: Value,
    },
    /// A reading changed nothing.
    Talk {
        #[serde(default)]
        id: Value,
        #[serde(default)]
        unfinished: bool,
    },
    /// Tasks that may start now.
    Ready {
        tasks: Vec<Value>,
    },
    Command {
        #[serde(deserialize_with = "id_string")]
        id: String,
        label: String,
    },
    Voice {
        state: String,
        #[serde(default)]
        text: String,
        #[serde(default)]
        reason: String,
    },
    Listener {
        state: String,
    },
    /// Steer was told to pause, or to come back.
    Paused {
        paused: bool,
    },
    /// The user is on a call, or no longer.
    Call {
        on: bool,
    },
    /// Steer asks the user one short question of its own.
    Ask {
        text: String,
    },
    /// The trace: whether it shows, its whole tree and the topic talked about.
    Trace {
        open: bool,
        #[serde(default)]
        now: Option<u32>,
        items: Vec<TraceItem>,
    },
    Error {
        #[serde(default, rename = "where")]
        place: String,
        message: String,
    },
    /// Any other event type is read and ignored.
    #[serde(other)]
    Other,
}

/// Ids arrive as numbers from the worker and as strings from the listener;
/// the panel compares them as text.
fn id_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s,
        other => other.to_string(),
    })
}

fn opt_id_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Null => None,
        Value::String(s) => Some(s),
        other => Some(other.to_string()),
    })
}

impl Event {
    pub fn parse(line: &str) -> Result<Event, serde_json::Error> {
        serde_json::from_str(line)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Who {
    You,
    Steer,
}

#[derive(Debug, Clone)]
pub struct Line {
    pub utterance: Option<String>,
    pub who: Who,
    pub text: String,
    pub interim: bool,
    /// The list change this utterance became, if any.
    pub command: Option<String>,
    /// Steer stopped speaking because the user started talking.
    pub cut: bool,
    pub born: Instant,
}

/// How long the pill says that a request is done.
pub const FINISHED_FOR: Duration = Duration::from_secs(5);

/// Everything the panel draws, built only from events.
#[derive(Debug)]
pub struct Model {
    pub tasks: Vec<Task>,
    /// The requests that were done just now, and when.
    pub finished: Vec<(String, Instant)>,
    pub current: Option<String>,
    pub steps: HashMap<String, String>,
    /// The same in plain words, only while the task is worked on.
    pub doing: HashMap<String, String>,
    pub relays: HashMap<String, String>,
    /// When each task's relayed message last changed, so a new one can fade in.
    pub relay_at: HashMap<String, Instant>,
    /// When each task first appeared, so it can slide in.
    pub task_at: HashMap<String, Instant>,
    pub lines: Vec<Line>,
    /// Index in `lines` of what Steer is saying now.
    speaking_line: Option<usize>,
    pub speaking: bool,
    pub listener: String,
    pub heard_at: Option<Instant>,
    pub problem: Option<String>,
    /// When the problem was reported, so it is shown for a while.
    pub problem_at: Option<Instant>,
    /// The question on the screen: its task, its words and when it came.
    pub question: Option<(String, String, Instant)>,
    /// Steer acts on no speech but the words that resume it.
    pub paused: bool,
    /// Since when the user is on a call, during which Steer is quiet.
    pub call: Option<Instant>,
    pub trace_open: bool,
    pub trace_now: Option<u32>,
    pub trace: Vec<TraceItem>,
}

impl Default for Model {
    fn default() -> Self {
        Model {
            tasks: Vec::new(),
            finished: Vec::new(),
            current: None,
            steps: HashMap::new(),
            doing: HashMap::new(),
            relays: HashMap::new(),
            relay_at: HashMap::new(),
            task_at: HashMap::new(),
            lines: Vec::new(),
            speaking_line: None,
            speaking: false,
            listener: "connecting".into(),
            heard_at: None,
            problem: None,
            problem_at: None,
            question: None,
            paused: false,
            call: None,
            trace_open: false,
            trace_now: None,
            trace: Vec::new(),
        }
    }
}

impl Model {
    pub fn apply(&mut self, event: Event) {
        let now = Instant::now();
        match event {
            Event::List { tasks, current } => {
                for t in &tasks {
                    self.task_at.entry(t.id.clone()).or_insert(now);
                }
                // One that was done before Steer started is no news.
                let ended = tasks.iter().filter(|t| t.status == "done" && self.tasks.iter().any(|o| o.id == t.id && o.status != "done"));
                self.finished.retain(|f| now.duration_since(f.1) < FINISHED_FOR);
                self.finished.extend(ended.map(|t| (t.text.clone(), now)));
                self.doing.retain(|id, _| tasks.iter().any(|t| &t.id == id && t.status == "working"));
                self.tasks = tasks;
                self.current = current;
                if let Some((id, ..)) = &self.question {
                    if id != ASK_ID && !self.tasks.iter().any(|t| &t.id == id && t.status == "held") {
                        self.question = None;
                    }
                }
            }
            Event::Doing { id, text } => {
                self.doing.insert(id, text);
            }
            Event::Step { id, command } => {
                self.steps.insert(id, command);
            }
            Event::Message { id, text, kind } => {
                // A held task's question is drawn on the screen until the task moves on.
                if kind == "held" && text.trim_end().ends_with('?') {
                    self.question = Some((id.clone(), text.trim().to_string(), now));
                } else if self.question.as_ref().is_some_and(|q| q.0 == id) {
                    self.question = None;
                }
                if self.relays.get(&id) != Some(&text) {
                    self.relay_at.insert(id.clone(), now);
                }
                self.relays.insert(id, text);
            }
            Event::Paused { paused } => {
                self.paused = paused;
            }
            Event::Call { on } => {
                self.call = on.then_some(now);
            }
            Event::Trace { open, now, items } => {
                self.trace_open = open;
                self.trace_now = now;
                self.trace = items.into_iter().filter(|i| !i.aside).collect();
            }
            Event::Ask { text } => {
                self.question = Some((ASK_ID.to_string(), text.trim().to_string(), now));
            }
            Event::Heard { id, text, r#final, .. } => {
                // The user's answer takes Steer's own question off the screen.
                if r#final && !text.trim().is_empty() && self.question.as_ref().is_some_and(|q| q.0 == ASK_ID) {
                    self.question = None;
                }
                self.heard_at = Some(now);
                if let Some(line) = self.lines.iter_mut().find(|l| l.utterance.as_deref() == Some(&id)) {
                    line.text = text;
                    line.interim = !r#final;
                } else {
                    self.push_line(Line {
                        utterance: Some(id),
                        who: Who::You,
                        text,
                        interim: !r#final,
                        command: None,
                        cut: false,
                        born: now,
                    });
                }
            }
            Event::Command { id, label } => {
                if let Some(line) = self.lines.iter_mut().find(|l| l.utterance.as_deref() == Some(&id)) {
                    line.command = Some(label);
                }
            }
            Event::Voice { state, text, reason } => match state.as_str() {
                "speaking" => {
                    self.speaking = true;
                    self.push_line(Line {
                        utterance: None,
                        who: Who::Steer,
                        text,
                        interim: false,
                        command: None,
                        cut: false,
                        born: now,
                    });
                    self.speaking_line = Some(self.lines.len() - 1);
                }
                "spoken" => {
                    self.speaking = false;
                    self.speaking_line = None;
                }
                "quiet" => {
                    self.speaking = false;
                    if reason == "you spoke" {
                        if let Some(line) = self.speaking_line.and_then(|i| self.lines.get_mut(i)) {
                            line.cut = true;
                        }
                    }
                    self.speaking_line = None;
                }
                _ => {}
            },
            Event::Listener { state } => {
                if state == "open" {
                    self.problem = None;
                    self.problem_at = None;
                }
                self.listener = state;
            }
            Event::Error { place, message } => {
                self.problem = Some(if place.is_empty() { message } else { format!("{place}: {message}") });
                self.problem_at = Some(now);
            }
            // Only the words under the pill are drawn from these (see `words.rs`).
            Event::Flag { .. } | Event::Talk { .. } | Event::Ready { .. } | Event::Other => {}
        }
    }

    fn push_line(&mut self, line: Line) {
        self.lines.push(line);
        while self.lines.len() > MAX_LINES {
            self.lines.remove(0);
            self.speaking_line = self.speaking_line.and_then(|i| i.checked_sub(1));
        }
    }

    pub fn count(&self, status: &str) -> usize {
        self.tasks.iter().filter(|t| t.status == status).count()
    }

    /// "2 done · 3 waiting", with skipped added when any are.
    pub fn counts(&self) -> String {
        if self.tasks.is_empty() {
            return String::new();
        }
        let mut parts = vec![format!("{} done", self.count("done")), format!("{} waiting", self.count("waiting"))];
        let skipped = self.count("skipped");
        if skipped > 0 {
            parts.push(format!("{skipped} skipped"));
        }
        parts.join(" · ")
    }

    /// The header's working note, from the posted list: "· working on 2"
    /// while one task works, "· 2 working" while several do.
    pub fn working_on(&self) -> String {
        let working: Vec<usize> = self.tasks.iter().enumerate().filter(|(_, t)| t.status == "working").map(|(i, _)| i + 1).collect();
        match working.as_slice() {
            [] => String::new(),
            [one] => format!("· working on {one}"),
            several => format!("· {} working", several.len()),
        }
    }

    /// The step line shown under a task: only while it is being worked.
    pub fn step_for(&self, task: &Task) -> Option<&str> {
        if task.status == "working" {
            self.steps.get(&task.id).map(String::as_str)
        } else {
            None
        }
    }

    pub fn relay_for(&self, task: &Task) -> Option<&str> {
        self.relays.get(&task.id).map(String::as_str).filter(|s| !s.is_empty())
    }
}

/// The chip's label for a task's state.
pub fn label(status: &str) -> &str {
    match status {
        "waiting" => "Waiting",
        "working" => "Working",
        "done" => "Done",
        "skipped" => "Skipped",
        "stopped" => "Stopped",
        "held" => "Needs you",
        "stuck" => "Stuck",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(model: &mut Model, lines: &[&str]) {
        for l in lines {
            model.apply(Event::parse(l).unwrap());
        }
    }

    #[test]
    fn list_replaces_and_relays_stick_to_their_task() {
        let mut m = Model::default();
        feed(
            &mut m,
            &[
                r#"{"type":"list","tasks":[{"id":1,"text":"Open the budget","status":"working","instructions":[]},{"id":2,"text":"Email Sam","status":"waiting"}],"current":1}"#,
                r#"{"type":"step","id":1,"command":"xdotool search Budget"}"#,
                r#"{"type":"message","kind":"working","id":1,"text":"Found the budget sheet."}"#,
                r#"{"type":"message","kind":"working","id":1,"text":"Opening it now."}"#,
                r#"{"type":"list","tasks":[{"id":1,"text":"Open the budget","status":"done"},{"id":2,"text":"Email Sam","status":"working"}],"current":2}"#,
            ],
        );
        assert_eq!(m.tasks.len(), 2);
        assert_eq!(m.relay_for(&m.tasks[0]), Some("Opening it now."));
        assert_eq!(m.relay_for(&m.tasks[1]), None);
        assert_eq!(m.step_for(&m.tasks[0]), None, "a done task shows no step");
        assert_eq!(m.counts(), "1 done · 0 waiting");
        assert_eq!(m.working_on(), "· working on 2");
        feed(
            &mut m,
            &[r#"{"type":"list","tasks":[{"id":1,"text":"Open the budget","status":"working"},{"id":2,"text":"Email Sam","status":"working"}],"working":[1,2],"current":2}"#],
        );
        assert_eq!(m.working_on(), "· 2 working");
        assert!(m.tasks.iter().all(|t| m.step_for(t).is_some() || t.id == "2"), "each working task keeps its own step line");
    }

    #[test]
    fn heard_lines_update_in_place_and_take_command_tags() {
        let mut m = Model::default();
        feed(
            &mut m,
            &[
                r#"{"type":"heard","id":"u1","text":"add a","final":false}"#,
                r#"{"type":"heard","id":"u1","text":"add a task to email Sam","final":true}"#,
                r#"{"type":"command","id":"u1","label":"add task 2"}"#,
                r#"{"type":"voice","state":"speaking","text":"Added."}"#,
                r#"{"type":"voice","state":"quiet","reason":"you spoke"}"#,
            ],
        );
        assert_eq!(m.lines.len(), 2);
        assert_eq!(m.lines[0].text, "add a task to email Sam");
        assert!(!m.lines[0].interim);
        assert_eq!(m.lines[0].command.as_deref(), Some("add task 2"));
        assert!(m.lines[1].cut);
        assert!(!m.speaking);
    }

    #[test]
    fn unknown_events_and_errors() {
        let mut m = Model::default();
        feed(&mut m, &[r#"{"type":"something-new","x":1}"#, r#"{"type":"error","where":"listener","message":"socket closed"}"#]);
        assert_eq!(m.problem.as_deref(), Some("listener: socket closed"));
        feed(&mut m, &[r#"{"type":"listener","state":"open"}"#]);
        assert_eq!(m.problem, None);
    }

    #[test]
    fn a_call_begins_and_is_over() {
        let mut m = Model::default();
        feed(&mut m, &[r#"{"type":"call","on":true}"#]);
        assert!(m.call.is_some());
        feed(&mut m, &[r#"{"type":"call","on":false}"#]);
        assert!(m.call.is_none());
    }

    #[test]
    fn paused_and_back() {
        let mut m = Model::default();
        feed(&mut m, &[r#"{"type":"paused","paused":true,"text":"Pause."}"#]);
        assert!(m.paused);
        feed(&mut m, &[r#"{"type":"paused","paused":false,"text":"Come back."}"#]);
        assert!(!m.paused);
    }

    #[test]
    fn transcript_keeps_the_last_ten_lines() {
        let mut m = Model::default();
        for i in 0..14 {
            m.apply(Event::parse(&format!(r#"{{"type":"heard","id":"u{i}","text":"line {i}","final":true}}"#)).unwrap());
        }
        assert_eq!(m.lines.len(), MAX_LINES);
        assert_eq!(m.lines[0].text, "line 4");
    }

    #[test]
    fn a_held_question_shows_until_its_task_moves_on() {
        let mut m = Model::default();
        let list = |status: &str| serde_json::from_value(serde_json::json!({"type":"list","tasks":[{"id":1,"text":"play it","status":status}]})).unwrap();
        m.apply(list("held"));
        m.apply(serde_json::from_value(serde_json::json!({"type":"message","kind":"held","id":1,"text":"Which version should I play?"})).unwrap());
        assert_eq!(m.question.as_ref().map(|q| q.1.as_str()), Some("Which version should I play?"));
        m.apply(list("held"));
        assert!(m.question.is_some());
        m.apply(list("working"));
        assert!(m.question.is_none());
        m.apply(serde_json::from_value(serde_json::json!({"type":"message","kind":"held","id":1,"text":"a step waits for you."})).unwrap());
        assert!(m.question.is_none(), "only a question is drawn");
    }

    #[test]
    fn steers_own_question_shows_until_the_user_answers() {
        let mut m = Model::default();
        let ev = |v: serde_json::Value| serde_json::from_value::<Event>(v).unwrap();
        m.apply(ev(serde_json::json!({"type":"ask","text":"Which window should I close?"})));
        assert_eq!(m.question.as_ref().map(|q| q.1.as_str()), Some("Which window should I close?"));
        m.apply(ev(serde_json::json!({"type":"list","tasks":[]})));
        assert!(m.question.is_some(), "a list change leaves it");
        m.apply(ev(serde_json::json!({"type":"heard","id":"u1","text":"the cal","final":false})));
        assert!(m.question.is_some());
        m.apply(ev(serde_json::json!({"type":"heard","id":"u1","text":"the calculator","final":true})));
        assert!(m.question.is_none(), "the answer takes it away");
    }
}
