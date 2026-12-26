//! Steer's intent layer: one finished utterance plus the current task list in,
//! typed list changes out.
//!
//! Jev (TypeSafe's System One model) makes the judgments: what kind of change
//! the speech asks for, which task it points at, and where a moved task goes.
//! Jev only chooses among options, so it cannot write the words of a new task.
//! Those come from Haiku, which is asked at the same moment as Jev, on a Claude
//! process started ahead of time; its answer is used only when Jev says "add".
//!
//! A change is one of the [`Change`] variants. Speech that is not a command
//! ("talk") gives no change.
//!
//! An add must reach the list within two seconds. When Haiku has not answered
//! by [`TITLE_DEADLINE`], the add goes out at once as a draft, its titles cut
//! from the speech by code, and Haiku's titles follow as a retitle change
//! through the decision's [`Late`] handle.

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use crate::haiku::Haiku;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const JEV_URL: &str = "https://api.typesafe.ai/v1/systemone";
const JEV_MODEL: &str = "jev-latest";

/// Below this probability for its kind, an utterance counts as talk, so an
/// unsure reading never changes the list.
pub const MIN_CONFIDENCE: f64 = 0.5;
pub const TITLE_DEADLINE: Duration = Duration::from_millis(1500);

/// One typed change to the task list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Change {
    /// New tasks; `id` names this add so a later retitle can find its tasks.
    Add {
        id: String,
        titles: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        draft: bool,
    },
    /// Better titles for a draft add.
    Retitle { add: String, titles: Vec<String> },
    /// Start everything there is to do under a topic of the trace, by its
    /// number there. `title` is the request, and `instead` the add an earlier
    /// reading of the same words made for it.
    Start {
        topic: u32,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instead: Option<String>,
    },
    Skip { task: String },
    GoTo { task: String },
    Move { task: String, to: Place },
    /// `text` is the speech itself.
    Instruct { task: String, text: String },
    /// A new title for one task already on the list.
    Rename { task: String, title: String },
    /// The whole request of a task already on the list, in any state, as it
    /// now stands: its rest, a correction or a missing detail was said.
    Amend { task: String, title: String },
    /// Steer asks the person one short question, because the words name a
    /// thing ("it", "that") that the memory cannot settle.
    Ask { text: String },
    /// Something to keep for later sessions: a teaching, or a correction of
    /// how a task was done or which thing was meant. `about` names the thing
    /// it concerns, as the person would say it; `task` is the task it
    /// corrected, when there is one.
    Remember {
        about: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<String>,
    },
    /// Drop a remembered piece, by its number as the reading was shown it.
    Forget { record: String },
    /// Say aloud what Steer remembers, about one thing or about everything.
    Recall { about: String },
    /// Say aloud how a task stands, and what it found.
    Tell { task: String },
    /// Change an item of the trace, by its number there, with all below it.
    Item { item: u32, act: crate::trace::Act },
    /// Steer does something itself.
    Tool { tool: Tool },
}

/// What Steer does itself, beside its list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    StopListening,
    ShowTrace,
    HideTrace,
    Tidy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Next,
    First,
    Last,
}

impl Place {
    pub fn as_str(self) -> &'static str {
        match self {
            Place::Next => "next",
            Place::First => "first",
            Place::Last => "last",
        }
    }
}

/// A task as the intent layer reads it, in screen order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub title: String,
    #[serde(default = "waiting")]
    pub state: String,
    /// The add that made this task, kept by [`apply`] for a later retitle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instructions: Vec<String>,
    /// What the task waits for, or why it stopped.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

fn waiting() -> String {
    "waiting".into()
}

/// Jev's answer to one question.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Answer {
    #[serde(default)]
    pub choice: Option<String>,
    #[serde(default)]
    pub confidence: f64,
}

/// Jev's answers, by question.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Answers {
    #[serde(default)]
    pub kind: Option<Answer>,
    #[serde(default)]
    pub target: Option<Answer>,
    #[serde(default)]
    pub place: Option<Answer>,
}

fn new_add_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    format!("{:06x}", h.finish() & 0xff_ffff)
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("a valid pattern"))
}

/// Titles cut from the speech itself, used only for a draft add.
pub fn rough_titles(utterance: &str) -> Vec<String> {
    static FILLER: OnceLock<Regex> = OnceLock::new();
    static JOIN: OnceLock<Regex> = OnceLock::new();
    static ASK: OnceLock<Regex> = OnceLock::new();
    let trimmed = utterance.trim();
    let body = re(&FILLER, r"(?i)^((oh|ok(ay)?|and|also|so|um+|uh+)[,\s]+)+").replace(trimmed, "");
    let parts: Vec<String> = re(&JOIN, r"(?i),?\s+(?:and then|and also|then|and)\s+")
        .split(&body)
        .map(|p| re(&ASK, r"(?i)^(can you|could you|please|also|i need you to|add a task to)\s+").replace(p, "").trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let parts = if parts.is_empty() { vec![trimmed.to_string()] } else { parts };
    parts.into_iter().map(|p| capitalize(&p)).collect()
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

const KINDS: [(&str, &str); 6] = [
    ("add", "The speaker asks for new work to be done that is not already a task on the list, for example \"also check my calendar\" or \"I need you to book a table and then email the menu\"."),
    ("skip", "The speaker wants a task dropped or not done, for example \"skip that\", \"forget the second one\", \"never mind the dentist\"."),
    ("go_to", "The speaker wants the worker to stop the current task right now and switch to a different task already on the list, for example \"go to the third one\", \"switch to the invoice\", \"work on the invoice instead\". Not when they say \"next\", \"first\" or \"last\"."),
    ("move", "The speaker wants the order of the list changed while the current task carries on: a task already on the list is to be done next, first or last, for example \"do the second one next\", \"the invoice after this\", \"leave the backup for last\", \"put the invoice first\"."),
    ("instruct", "The speaker gives guidance, a correction or a detail about how to do a task already on the list, for example \"use the blue template\", \"make it shorter\", \"only look at this week\"."),
    ("talk", "The speaker is not asking for any change: thinking aloud, chatting, reacting, answering someone else in the room, or asking a question about how things are going."),
];

const PLACES: [(&str, &str); 3] = [
    ("next", "Right after the task being worked on now."),
    ("first", "At the very top of the list, before everything else."),
    ("last", "At the bottom of the list, after everything else."),
];

const TITLE_PROMPT: &str = "You turn one spoken request into short imperative task titles for a computer-use agent. \
Write one title for each separate piece of work the speaker asks for, in the order spoken. \
Keep the speaker's own words and details; drop filler. Each title is at most ten words. \
Reply with only a JSON array of strings.";

fn criteria(pairs: &[(&str, &str)]) -> Value {
    Value::Object(pairs.iter().map(|(k, v)| (k.to_string(), Value::from(*v))).collect())
}

/// The state Jev reads: the speech and the list, tasks numbered from 1 as
/// they appear on screen.
pub fn jev_state(utterance: &str, tasks: &[Task], current: Option<&str>) -> Value {
    let cur = tasks.iter().position(|t| Some(t.id.as_str()) == current);
    json!({
        "spoken": utterance,
        "tasks": tasks.iter().enumerate().map(|(i, t)| json!({ "number": i + 1, "title": t.title, "state": t.state })).collect::<Vec<_>>(),
        "task_being_worked_on_now": cur.map(|i| json!({ "number": i + 1, "title": tasks[i].title })),
    })
}

pub fn jev_questions(tasks: &[Task]) -> Value {
    let mut target = Map::new();
    target.insert("current".into(), "The task being worked on now, when the speech says \"this\", \"that\", \"it\" or names no task but means the current one.".into());
    for (i, t) in tasks.iter().enumerate() {
        target.insert(format!("t{}", i + 1), format!("Task number {}: {}", i + 1, t.title).into());
    }
    target.insert("none".into(), "No task on the list.".into());
    json!({
        "kind": { "type": "choice", "instructions": "What does the speaker want done to the task list?", "criteria": criteria(&KINDS) },
        "target": {
            "type": "choice",
            "instructions": "If the speaker is skipping, switching to, moving, or giving guidance about a task already on the list, which task do they mean? Positions such as \"the second one\" count tasks from the top as numbered.",
            "criteria": Value::Object(target),
        },
        "place": { "type": "choice", "instructions": "If the speaker wants a task moved in the order, where should it go?", "criteria": criteria(&PLACES) },
    })
}

fn ask_jev(http: &ureq::Agent, utterance: &str, tasks: &[Task], current: Option<&str>, key: &str) -> Result<Answers, String> {
    let body = json!({ "model": JEV_MODEL, "state": jev_state(utterance, tasks, current), "questions": jev_questions(tasks) });
    let res = http
        .post(JEV_URL)
        .set("content-type", "application/json")
        .set("authorization", &format!("Bearer {key}"))
        .send_json(body);
    match res {
        Ok(r) => {
            let v: Value = r.into_json().map_err(|e| format!("Jev's answer could not be read: {e}"))?;
            serde_json::from_value(v.get("answers").cloned().unwrap_or(Value::Null)).map_err(|e| format!("Jev's answers could not be read: {e}"))
        }
        Err(ureq::Error::Status(code, r)) => {
            let text: String = r.into_string().unwrap_or_default().chars().take(200).collect();
            Err(format!("Jev answered {code}: {text}"))
        }
        Err(e) => Err(format!("Jev could not be reached: {e}")),
    }
}

/// Pulls the titles out of Haiku's reply: the first JSON array in it.
pub fn parse_titles(text: &str) -> Option<Vec<String>> {
    let json = match (text.find('['), text.rfind(']')) {
        (Some(a), Some(b)) if b > a => &text[a..=b],
        _ => text,
    };
    let titles: Vec<Value> = serde_json::from_str(json).ok()?;
    let titles: Vec<String> = titles
        .into_iter()
        .map(|t| match t {
            Value::String(s) => s.trim().to_string(),
            other => other.to_string().trim().to_string(),
        })
        .filter(|t| !t.is_empty())
        .collect();
    (!titles.is_empty()).then_some(titles)
}

fn target_id(answer: Option<&Answer>, tasks: &[Task], current: Option<&str>) -> Option<String> {
    let c = answer?.choice.as_deref()?;
    if c == "current" {
        return current.map(str::to_string);
    }
    let n: usize = c.strip_prefix('t')?.parse().ok()?;
    tasks.get(n.checked_sub(1)?).map(|t| t.id.clone())
}

/// Turns Jev's answers (and Haiku's titles) into changes. Kept apart from the
/// network so its rules can be read and tested on their own.
pub fn to_changes(utterance: &str, tasks: &[Task], current: Option<&str>, answers: &Answers, titles: Option<Vec<String>>) -> Vec<Change> {
    let Some(kind) = answers.kind.as_ref() else { return vec![] };
    let choice = kind.choice.as_deref().unwrap_or("");
    if choice.is_empty() || choice == "talk" || kind.confidence < MIN_CONFIDENCE {
        return vec![];
    }
    if choice == "add" {
        return vec![match titles.filter(|t| !t.is_empty()) {
            Some(titles) => Change::Add { id: new_add_id(), titles, draft: false },
            None => Change::Add { id: new_add_id(), titles: rough_titles(utterance), draft: true },
        }];
    }
    let pointed = target_id(answers.target.as_ref(), tasks, current);
    let task = pointed.or_else(|| if choice == "instruct" || choice == "skip" { current.map(str::to_string) } else { None });
    let Some(task) = task else { return vec![] };
    match choice {
        "skip" => vec![Change::Skip { task }],
        "go_to" if Some(task.as_str()) == current => vec![],
        "go_to" => vec![Change::GoTo { task }],
        "move" => {
            let to = match answers.place.as_ref().and_then(|p| p.choice.as_deref()) {
                Some("first") => Place::First,
                Some("last") => Place::Last,
                _ => Place::Next,
            };
            vec![Change::Move { task, to }]
        }
        "instruct" => vec![Change::Instruct { task, text: utterance.trim().to_string() }],
        _ => vec![],
    }
}

/// Haiku's titles for a draft add, still on their way.
pub struct Late {
    add: String,
    rx: Receiver<Option<String>>,
}

impl Late {
    /// Waits for Haiku and returns the retitle change, or `None` when it failed.
    pub fn wait(self) -> Option<Change> {
        let titles = parse_titles(&self.rx.recv().ok().flatten()?)?;
        Some(Change::Retitle { add: self.add, titles })
    }
}

/// What one utterance decided.
pub struct Decision {
    pub changes: Vec<Change>,
    /// Present only for a draft add whose titles were late.
    pub later: Option<Late>,
    pub kind: Option<String>,
    pub confidence: Option<f64>,
    pub ms: u128,
}

pub struct Intent {
    key: String,
    /// Keeps the connection to Jev open between utterances.
    http: ureq::Agent,
    deadline: Duration,
    writer: Option<Haiku>,
}

impl Intent {
    /// `titles` false leaves out Haiku, so every add is a draft.
    pub fn new(key: String, titles: bool, deadline: Duration) -> Result<Self, String> {
        if key.is_empty() {
            return Err("No Jev key. Add one in Steer's settings.".into());
        }
        Ok(Intent { key, http: ureq::Agent::new(), deadline, writer: titles.then(|| Haiku::new(TITLE_PROMPT)) })
    }

    /// The intent layer with the saved key, Haiku's titles and the usual deadline.
    pub fn from_settings() -> Result<Self, String> {
        Self::new(crate::keys::jev_key(), true, TITLE_DEADLINE)
    }

    /// `tasks` in screen order; `current` the id being worked on.
    pub fn decide(&mut self, utterance: &str, tasks: &[Task], current: Option<&str>) -> Result<Decision, String> {
        let t0 = Instant::now();
        let job = self.writer.as_mut().map(|w| w.ask(&format!("Spoken: {}", Value::from(utterance))));
        let answers = match ask_jev(&self.http, utterance, tasks, current, &self.key) {
            Ok(a) => a,
            Err(e) => {
                if let Some(j) = &job {
                    j.cancel();
                }
                return Err(e);
            }
        };
        let is_add = answers.kind.as_ref().is_some_and(|k| k.choice.as_deref() == Some("add") && k.confidence >= MIN_CONFIDENCE);
        let mut titles = None;
        let mut late = None;
        match job {
            Some(job) if is_add => {
                let left = self.deadline.saturating_sub(t0.elapsed());
                match job.rx.recv_timeout(left) {
                    Ok(t) => titles = t.as_deref().and_then(parse_titles),
                    Err(RecvTimeoutError::Timeout) => late = Some(job.rx),
                    Err(RecvTimeoutError::Disconnected) => {}
                }
            }
            Some(job) => job.cancel(),
            None => {}
        }
        let changes = to_changes(utterance, tasks, current, &answers, titles);
        let later = match (changes.iter().find(|c| matches!(c, Change::Add { draft: true, .. })), late) {
            (Some(Change::Add { id, .. }), Some(rx)) => Some(Late { add: id.clone(), rx }),
            _ => None,
        };
        Ok(Decision {
            changes,
            later,
            kind: answers.kind.as_ref().and_then(|k| k.choice.clone()),
            confidence: answers.kind.as_ref().map(|k| k.confidence),
            ms: t0.elapsed().as_millis(),
        })
    }
}

/// A list, the ids being worked on and the current one (the most recently
/// started of them), for a caller that keeps its own copy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct List {
    pub tasks: Vec<Task>,
    pub current: Option<String>,
    /// Every working task, oldest start first.
    #[serde(default)]
    pub working: Vec<String>,
}

/// Applies changes to a list and returns the new list; the input is not changed.
pub fn apply(list: &List, changes: &[Change], new_id: &mut dyn FnMut() -> String) -> List {
    let mut tasks = list.tasks.clone();
    let mut cur = list.current.clone();
    fn first_waiting(tasks: &[Task]) -> Option<String> {
        tasks.iter().find(|t| t.state == "waiting").map(|t| t.id.clone())
    }
    fn set_state(tasks: &mut [Task], id: &str, state: &str) {
        if let Some(t) = tasks.iter_mut().find(|t| t.id == id) {
            t.state = state.into();
        }
    }
    for c in changes {
        let at = |tasks: &[Task], id: &str| tasks.iter().position(|t| t.id == id);
        match c {
            Change::Add { id, titles, .. } => {
                for title in titles {
                    tasks.push(Task { id: new_id(), title: title.clone(), state: waiting(), add: Some(id.clone()), instructions: vec![], note: String::new() });
                }
            }
            Change::Retitle { add, titles } => {
                let mine: Vec<Task> = tasks.iter().filter(|t| t.add.as_ref() == Some(add)).cloned().collect();
                if !mine.is_empty() && mine.iter().all(|t| t.state == "waiting") {
                    let at0 = tasks.iter().position(|t| t.add.as_ref() == Some(add)).unwrap_or(0);
                    tasks.retain(|t| t.add.as_ref() != Some(add));
                    let fresh: Vec<Task> = titles
                        .iter()
                        .enumerate()
                        .map(|(i, title)| {
                            let mut t = mine.get(i).cloned().unwrap_or_else(|| Task { id: new_id(), title: String::new(), state: waiting(), add: Some(add.clone()), instructions: vec![], note: String::new() });
                            t.title = title.clone();
                            t
                        })
                        .collect();
                    tasks.splice(at0..at0, fresh);
                }
            }
            Change::Skip { task } => {
                if let Some(i) = at(&tasks, task) {
                    tasks[i].state = "skipped".into();
                    if cur.as_deref() == Some(task.as_str()) {
                        cur = first_waiting(&tasks);
                        if let Some(c) = &cur {
                            set_state(&mut tasks, c, "working");
                        }
                    }
                }
            }
            Change::GoTo { task } => {
                if let Some(i) = at(&tasks, task) {
                    if let Some(was) = cur.as_deref().and_then(|c| tasks.iter_mut().find(|t| t.id == c)) {
                        if was.state == "working" {
                            was.state = "waiting".into();
                        }
                    }
                    tasks[i].state = "working".into();
                    cur = Some(task.clone());
                }
            }
            Change::Move { task, to } => {
                if let Some(i) = at(&tasks, task) {
                    let t = tasks.remove(i);
                    let ci = cur.as_deref().and_then(|c| at(&tasks, c));
                    let to = match to {
                        Place::First => 0,
                        Place::Last => tasks.len(),
                        Place::Next => ci.map_or(0, |ci| ci + 1),
                    };
                    tasks.insert(to, t);
                }
            }
            Change::Instruct { task, text } => {
                if let Some(i) = at(&tasks, task) {
                    tasks[i].instructions.push(text.clone());
                }
            }
            Change::Rename { task, title } => {
                if let Some(i) = at(&tasks, task) {
                    tasks[i].title = title.clone();
                }
            }
            Change::Amend { task, title } => {
                if let Some(i) = at(&tasks, task) {
                    tasks[i].title = title.clone();
                    if !matches!(tasks[i].state.as_str(), "waiting" | "working") {
                        tasks[i].state = waiting();
                        tasks[i].note.clear();
                    }
                }
            }
            // The memory's changes leave the list as it is.
            Change::Start { .. } | Change::Ask { .. } | Change::Remember { .. } | Change::Forget { .. } | Change::Recall { .. } | Change::Tell { .. } | Change::Item { .. } | Change::Tool { .. } => {}
        }
    }
    if cur.is_none() {
        cur = first_waiting(&tasks);
        if let Some(c) = &cur {
            set_state(&mut tasks, c, "working");
        }
    }
    let working = tasks.iter().filter(|t| t.state == "working").map(|t| t.id.clone()).collect();
    List { tasks, current: cur, working }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> List {
        let t = |id: &str, state: &str| Task { id: id.into(), title: format!("task {id}"), state: state.into(), add: None, instructions: vec![], note: String::new() };
        List { tasks: vec![t("a1", "working"), t("b2", "waiting"), t("c3", "waiting")], current: Some("a1".into()), working: vec!["a1".into()] }
    }

    fn answers(kind: &str, target: &str, place: &str) -> Answers {
        let a = |c: &str| Some(Answer { choice: Some(c.into()), confidence: 0.9 });
        Answers { kind: a(kind), target: a(target), place: a(place) }
    }

    #[test]
    fn rough_titles_cut_filler_and_split_on_and() {
        assert_eq!(rough_titles("oh and also can you book a table and then email the menu"), vec!["Book a table", "Email the menu"]);
        assert_eq!(rough_titles("check my calendar"), vec!["Check my calendar"]);
    }

    #[test]
    fn answers_become_changes() {
        let l = list();
        let cur = l.current.as_deref();
        assert_eq!(to_changes("skip that", &l.tasks, cur, &answers("skip", "none", "next"), None), vec![Change::Skip { task: "a1".into() }]);
        assert_eq!(to_changes("do the third next", &l.tasks, cur, &answers("move", "t3", "next"), None), vec![Change::Move { task: "c3".into(), to: Place::Next }]);
        assert_eq!(to_changes("go to this", &l.tasks, cur, &answers("go_to", "current", "next"), None), vec![]);
        assert_eq!(to_changes("hm", &l.tasks, cur, &answers("talk", "none", "next"), None), vec![]);
        let unsure = Answers { kind: Some(Answer { choice: Some("skip".into()), confidence: 0.4 }), ..Default::default() };
        assert_eq!(to_changes("skip that", &l.tasks, cur, &unsure, None), vec![]);
        match &to_changes("book a table", &l.tasks, cur, &answers("add", "none", "next"), None)[0] {
            Change::Add { titles, draft, .. } => assert!(*draft && titles == &vec!["Book a table".to_string()]),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn apply_moves_skips_and_retitles() {
        let mut n = 0;
        let mut id = || {
            n += 1;
            format!("n{n}")
        };
        let l = list();
        let moved = apply(&l, &[Change::Move { task: "c3".into(), to: Place::Next }], &mut id);
        assert_eq!(moved.tasks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["a1", "c3", "b2"]);
        let skipped = apply(&l, &[Change::Skip { task: "a1".into() }], &mut id);
        assert_eq!(skipped.current.as_deref(), Some("b2"));
        assert_eq!(skipped.tasks[1].state, "working");
        let added = apply(&l, &[Change::Add { id: "x".into(), titles: vec!["One".into()], draft: true }], &mut id);
        let retitled = apply(&added, &[Change::Retitle { add: "x".into(), titles: vec!["First".into(), "Second".into()] }], &mut id);
        assert_eq!(retitled.tasks.iter().skip(3).map(|t| t.title.as_str()).collect::<Vec<_>>(), ["First", "Second"]);
        assert_eq!(retitled.tasks[3].id, added.tasks[3].id, "a retitle keeps the draft's task");
    }

    #[test]
    fn titles_come_from_the_first_array() {
        assert_eq!(parse_titles("Here: [\"Book a table\", \" Email it \"]"), Some(vec!["Book a table".into(), "Email it".into()]));
        assert_eq!(parse_titles("no array"), None);
    }
}
