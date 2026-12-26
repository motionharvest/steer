//! A whole Steer session from its real parts: the listener, the voice, the
//! intent layer and the worker.
//!
//! What happens, in order:
//!   1. The listener streams the audio to Modulate and sends what it hears.
//!      Each partial and utterance goes first to the voice, which stops
//!      speaking when the person talks and drops Steer's own voice heard back
//!      through the microphone (echo).
//!   2. A finished utterance that is the person's goes to the intent layer, one
//!      at a time, read against the worker's own list as it stands then.
//!   3. Each list change the intent layer returns becomes a worker control:
//!      add, skip, go, move, instruct, retitle.
//!   4. The worker posts its list after every change, each command its agent
//!      starts, and short messages. The voice says aloud what a task found out,
//!      asks or is stuck on; a task that is simply done says nothing.
//!   5. The trace (see `trace.rs`) hears the same words and watches the same
//!      list, and keeps the tree drawn beside the circle.
//!
//! The worker's list is the only list. The intent layer reads it and never
//! keeps its own, and the panel draws the worker's `list` events as they are.
//!
//! Events, each a JSON object with `type` and `at` (milliseconds since the
//! epoch), go to the session's sink:
//!
//! ```text
//! { "type": "heard", "id", "text", "final", "quiet_ms" }  the person's words, and
//!                                              the quiet time now; a partial
//!                                              (final false) is replaced by the
//!                                              next one with the same id
//! { "type": "command", "id", "label", "change", "ms" }
//!                                              an utterance changed the list
//! { "type": "talk", "id", "unfinished" }       a reading that changed nothing;
//!                                              unfinished when it is read again
//! { "type": "list", "tasks", "working", "current" }
//!                                              the worker's list, as it posts it
//! { "type": "step", "id", "command" }          the worker's agent ran a command
//! { "type": "message", "kind", "id", "text" }  the worker's message, said aloud
//! { "type": "voice", "state", "text"?, "cut"? } speaking, spoken or quiet
//! { "type": "listener", "state" }              connecting, open, reconnecting, closed
//! { "type": "error", "where", "message" }
//! { "type": "ask", "text" }                    Steer's own question, when the
//!                                              words name a thing it cannot settle
//! { "type": "learned", "id", "about", "text" } an agent's own lesson
//! { "type": "account", "id", "called", "account" } which mailbox a name or a
//!                                              time of day means
//! { "type": "paused", "paused", "text" }       Steer was told to pause, or to
//!                                              come back (see [`crate::pause`])
//! { "type": "call", "on", "kept"? }            a call began or is over; kept is
//!                                              false when the user said it was
//!                                              none, so nothing of it stays (see
//!                                              [`crate::call`]); no words of it
//!                                              are in any event
//! { "type": "whole", "tasks": [{ "task", "title", "joined" }], "ms" }  the new
//!                                              requests read as a whole (see [`crate::whole`])
//! { "type": "ready", "tasks", "why", "quiet_ms" }  tasks that may start now, since
//!                                              "topic", "quiet" or "go ahead"
//!                                              (see [`crate::ready`])
//! ```
//!
//! Every session also keeps a running memory behind the scenes (see
//! [`crate::memory`]): its journal takes these events and the window watch's
//! changes, its graph of things in play is shown to readings that say "it"
//! or "that" and to every agent, and what the user teaches reaches later
//! agents whose request is about the same thing.

use crate::accounts::{Accounts, Moment};
use crate::agreed;
use crate::call;
use crate::duck::Duck;
use crate::echo::Echo;
use crate::flag::{Flag, Flagger, Out};
use crate::intent::{self, Change, Tool};
use crate::keep::{Keeper, Kept};
use crate::link::{self, Linker};
use crate::scope::Switch;
use crate::{keys, read};
use crate::listener::{self, Listener};
use crate::memory::Memory;
use crate::pause::{self, Control, Part, Paused};
use crate::ready::{self, Floor};
use crate::scribe::{Calls, Desktop};
use crate::size::{self, Asked, Sizes};
use crate::trace::{Act, Trace, Work};
use crate::transcript;
use crate::voice::Voice;
use crate::wants::{self, Next, Wants};
use crate::whole::{self, Said};
use crate::worker::{self, Options, Worker};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// Where the session's events go.
pub type Sink = Arc<dyn Fn(Value) + Send + Sync>;

/// How to start a session.
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// Swap the worker's agent for the rehearsal stand-in.
    pub rehearse: bool,
    /// A PulseAudio/PipeWire source to listen to instead of the default microphone.
    pub source: Option<String>,
    /// A command whose stdout is raw s16le 16 kHz mono audio, instead of a microphone.
    pub audio_cmd: Option<String>,
    /// The same, for the sound of the others on a call, instead of the desktop's.
    pub desktop_cmd: Option<String>,
}

/// The rehearsal stand-in spends about 25 seconds on a task: `STEPS` commands,
/// each holding the screen lock for `BUSY_MS` as a click or typed line does,
/// with `STEP_MS` between them. Tasks working at once take turns on the lock.
pub const REHEARSAL_STEPS: u32 = 10;
pub const REHEARSAL_STEP_MS: u32 = 1500;
pub const REHEARSAL_BUSY_MS: u32 = 1000;

/// The worker's options for a rehearsal: its agent is the tests' stand-in
/// (test/fixtures/fake_agent.py), which runs a few pretend commands per task
/// through the real gate into a fake use-linux, and never touches the desktop.
pub fn rehearsal_options() -> Options {
    let test = Path::new(env!("CARGO_MANIFEST_DIR")).join("test");
    let dir = std::env::temp_dir().join(format!("steer-rehearsal-{}-{}", std::process::id(), listener::now_ms()));
    let _ = std::fs::create_dir_all(&dir);
    let agent = test.join("fixtures").join("fake_agent.py").display().to_string();
    Options {
        tool_dir: test.join("fake-tool"),
        agent_command: Box::new(move |thread, _| {
            let mut cmd = vec!["python3".to_string(), agent.clone()];
            cmd.extend(thread.map(str::to_string));
            cmd
        }),
        env: vec![
            ("FAKE_TOOL_LOG".into(), dir.join("tool.jsonl").display().to_string()),
            ("FAKE_AGENT_LOG".into(), dir.join("agent.jsonl").display().to_string()),
            ("FAKE_STEPS".into(), REHEARSAL_STEPS.to_string()),
            ("STEP_MS".into(), REHEARSAL_STEP_MS.to_string()),
            ("FAKE_STEP_BUSY_MS".into(), REHEARSAL_BUSY_MS.to_string()),
            ("FAKE_ENDING".into(), "RESULT: done".into()),
            // A request to find a campsite finds one, so an answer can be rehearsed too.
            ("FAKE_ENDING_IF".into(), "Request: Find a campsite|RESULT: answer: Pine Loop, 32 dollars a night.".into()),
        ],
        pointer: false,
        ..Options::default()
    }
}

/// A short tag for the transcript, naming tasks by their place on screen.
pub fn label(change: &Change, tasks: &[intent::Task]) -> String {
    let n = |id: &str| tasks.iter().position(|t| t.id == id).map_or(0, |i| i + 1);
    match change {
        Change::Add { titles, .. } if titles.len() == 1 => "add a task".into(),
        Change::Add { titles, .. } => format!("add {} tasks", titles.len()),
        Change::Retitle { .. } => "retitle".into(),
        Change::Start { .. } => "start a topic".into(),
        Change::Skip { task } => format!("skip task {}", n(task)),
        Change::GoTo { task } => format!("go to task {}", n(task)),
        Change::Move { task, to } => format!("task {} {}", n(task), to.as_str()),
        Change::Instruct { task, .. } => format!("instruction for task {}", n(task)),
        Change::Rename { task, .. } => format!("rename task {}", n(task)),
        Change::Amend { task, .. } => format!("more for task {}", n(task)),
        Change::Ask { .. } => "ask".into(),
        Change::Remember { .. } => "remember".into(),
        Change::Forget { .. } => "forget".into(),
        Change::Recall { .. } => "recall".into(),
        Change::Tell { task } => format!("tell of task {}", n(task)),
        Change::Item { act, .. } => format!("{act:?} an item").to_lowercase(),
        Change::Tool { tool } => format!("{tool:?}"),
    }
}

/// The worker's list as the intent layer reads it.
pub fn intent_view(tasks: &[worker::Task]) -> Vec<intent::Task> {
    tasks
        .iter()
        .map(|t| intent::Task {
            id: t.id.to_string(),
            title: t.text.clone(),
            state: serde_json::to_value(t.status).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default(),
            add: None,
            instructions: t.instructions.clone(),
            note: t.detail.clone(),
        })
        .collect()
}

/// The voice's own events as session events; echo stays inside the voice.
fn voice_event(e: Value) -> Option<Value> {
    let at = e["at"].clone();
    let mut out = match e["type"].as_str().unwrap_or("") {
        "speaking" => json!({ "type": "voice", "state": "speaking", "text": e["text"], "latency_ms": e["latency_ms"] }),
        "spoken" => json!({ "type": "voice", "state": "spoken" }),
        "quiet" => json!({ "type": "voice", "state": "quiet", "reason": e["reason"], "cut": e["cut"] }),
        "error" => json!({ "type": "error", "where": "voice", "message": e["message"] }),
        _ => return None,
    };
    out["at"] = at;
    Some(out)
}

/// The understanding side: each flagged stretch, read against the worker's
/// list as it stands then, and its changes made on the worker.
struct Understanding {
    worker: Arc<Worker>,
    /// An add's id from the reader, and the worker ids it made.
    adds: HashMap<String, Vec<u32>>,
    emit: Sink,
    remembering: Option<Remembering>,
    /// The tree whose topics can be started by name.
    trace: Option<Arc<Trace>>,
    /// Told what each reading made of the words, so no want is found in them.
    wants: Arc<Wants>,
    /// The task last made or added to, which words that name nothing go on about.
    latest: link::Latest,
    /// Has Steer stop listening.
    pause: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// How a task stands, in a sentence to be said.
fn standing(t: &worker::Task) -> String {
    let (title, detail) = (t.text.trim_end_matches('.'), t.detail.trim());
    let more = if detail.is_empty() { String::new() } else { format!(" {detail}") };
    match t.status {
        worker::Status::Done => format!("{title}: done.{more}"),
        worker::Status::Working => format!("{title}: I'm working on it."),
        worker::Status::Waiting => format!("{title}: it's waiting its turn."),
        worker::Status::Held => format!("{title}: it needs you.{more}"),
        worker::Status::Stuck => format!("{title}: it's stuck.{more}"),
        worker::Status::Skipped => format!("{title}: it was skipped."),
        worker::Status::Frozen => format!("{title}: it's set aside."),
    }
}

/// What the understanding needs for the memory's own changes.
struct Remembering {
    memory: Arc<Memory>,
    /// Says a line aloud.
    say: Arc<dyn Fn(&str) + Send + Sync>,
    /// The flagger, told what Steer asked, so the answer is heard as one.
    asks: Arc<OnceLock<Flagger>>,
}

fn task_id(id: &str) -> Option<u32> {
    id.parse().ok()
}

impl Understanding {
    /// The worker's list as the reader reads it.
    /// Gives each task the id of the change that added it, so that a reading
    /// can tell the tasks its own words made from the others.
    fn named(&self, mut tasks: Vec<intent::Task>) -> Vec<intent::Task> {
        for t in &mut tasks {
            t.add = self.adds.iter().find(|(_, ids)| ids.iter().any(|i| i.to_string() == t.id)).map(|(add, _)| add.clone());
        }
        tasks
    }

    fn list(&self) -> intent::List {
        let working: Vec<String> = self.worker.working().iter().map(u32::to_string).collect();
        intent::List { tasks: self.named(intent_view(&self.worker.tasks())), current: working.last().cloned(), working }
    }

    /// Follows the flagger's stretches until `rx` closes. Jev links each
    /// stretch first (see [`crate::link`]), and Haiku then reads it.
    fn serve(self, rx: Receiver<read::Event>, flagger: Flagger, follow: read::Follow) {
        let (w, n, g) = (flagger.clone(), flagger.clone(), flagger.clone());
        self.follow(rx, follow, &|a, b| w.words(a, b), &|| n.len(), &|| g.going());
    }

    /// Readings run side by side and come back in spoken order; each change
    /// goes to the worker without waiting on it, and the worker makes them in
    /// the order they were sent.
    fn follow(mut self, rx: Receiver<read::Event>, mut follow: read::Follow, words: &dyn Fn(usize, usize) -> String, len: &dyn Fn() -> usize, going: &dyn Fn() -> Option<usize>) {
        let me = std::cell::RefCell::new(&mut self);
        read::run(rx, &mut follow, words, len, going, &|| me.borrow().list(), &mut |ev, r| me.borrow_mut().heard(ev, r));
    }

    fn heard(&mut self, ev: &read::Event, r: Result<read::Reading, String>) {
        let id = match ev {
            read::Event::Flag(f) => json!(f.id),
            read::Event::Heard(_) => Value::Null,
        };
        if r.as_ref().is_ok_and(|r| !r.changes.is_empty()) {
            self.wants.handled(match ev {
                read::Event::Flag(f) => Some((f.start, f.end + 1)),
                read::Event::Heard(_) => None,
            });
        }
        if let read::Event::Flag(f) = ev {
            self.wants.read(f.id);
        }
        match r {
            Err(e) => (self.emit)(json!({ "type": "error", "where": "intent", "message": e })),
            // A stretch found unfinished is shown too, so no reading goes
            // unseen; it is read again as more words come.
            Ok(r) if r.changes.is_empty() => (self.emit)(json!({ "type": "talk", "id": id, "ms": r.ms, "reply": r.reply, "unfinished": r.unfinished })),
            Ok(r) => {
                let tasks = intent_view(&self.worker.tasks());
                let by = if r.linked.is_some() { "jev" } else { "haiku" };
                for change in &r.changes {
                    (self.emit)(json!({ "type": "command", "id": id, "label": label(change, &tasks), "change": change, "ms": r.ms, "by": by }));
                    self.act(change);
                }
                // A teaching on its own starts no task; Steer only says it keeps it.
                if r.changes.iter().all(|c| matches!(c, Change::Remember { task: None, .. })) {
                    if let Some(m) = &self.remembering {
                        (m.say)("I'll remember that.");
                    }
                }
            }
        }
    }

    /// One change as a worker control. It is sent, not waited on: the worker
    /// takes controls in the order sent, and an add's task ids are known at once.
    fn act(&mut self, change: &Change) {
        let w = &self.worker;
        let latest = |id: Option<u32>| {
            if id.is_some() {
                *self.latest.lock().unwrap() = id;
            }
        };
        match change {
            Change::Add { id, titles, .. } => {
                let (made, _) = w.add_with_ids(titles.clone());
                latest(made.last().copied());
                self.adds.insert(id.clone(), made);
            }
            Change::Retitle { add, titles } => {
                let ids = self.adds.get(add).cloned().unwrap_or_default();
                for (i, title) in titles.iter().enumerate() {
                    match ids.get(i) {
                        // More words of the same request reach its agent too.
                        Some(&id) => drop(w.amend(id, title.clone())),
                        // A further step of the same request waits for the step before it.
                        None => {
                            let last = self.adds.get(add).and_then(|ids| ids.last().copied());
                            let (made, _) = w.add_after([title.clone()], last);
                            self.adds.entry(add.clone()).or_default().extend(made);
                        }
                    }
                }
            }
            Change::Start { topic, title, instead } => {
                for id in instead.iter().filter_map(|a| self.adds.get(a)).flatten() {
                    drop(w.skip(Some(*id)));
                }
                // A topic no longer there leaves the request as a task of its own.
                if !self.trace.as_ref().is_some_and(|t| t.start(*topic, title)) && !title.is_empty() {
                    drop(w.add([title.clone()]));
                }
            }
            Change::Skip { task } => drop(w.skip(task_id(task))),
            Change::GoTo { task } => {
                if let Some(id) = task_id(task) {
                    if let Some(t) = &self.trace {
                        t.wake(id);
                    }
                    drop(w.go(id));
                }
            }
            Change::Move { task, to } => {
                if let Some(id) = task_id(task) {
                    drop(w.move_to(id, *to));
                }
            }
            Change::Instruct { task, text } => {
                latest(task_id(task));
                drop(w.instruct(text.clone(), task_id(task)))
            }
            Change::Rename { task, title } => {
                if let Some(id) = task_id(task) {
                    drop(w.retitle(id, title.clone()));
                }
            }
            Change::Amend { task, title } => {
                if let Some(id) = task_id(task) {
                    latest(Some(id));
                    drop(w.amend(id, title.clone()));
                }
            }
            Change::Ask { text } => {
                (self.emit)(json!({ "type": "ask", "text": text }));
                if let Some(m) = &self.remembering {
                    m.memory.asked(text);
                    (m.say)(text);
                    if let Some(f) = m.asks.get() {
                        f.asked(Some(text));
                    }
                }
            }
            Change::Remember { about, text, task } => {
                if let Some(m) = &self.remembering {
                    let task = task.as_deref().and_then(task_id);
                    let request = task.and_then(|t| w.tasks().into_iter().find(|x| x.id == t)).map(|x| x.text);
                    m.memory.remember(about, text, task.zip(request.as_deref()));
                }
            }
            Change::Forget { record } => {
                if let Some(m) = &self.remembering {
                    let gone = record.trim().parse().ok().and_then(|id| m.memory.forget(id));
                    (m.say)(if gone.is_some() { "Forgotten." } else { "I don't have that one." });
                }
            }
            Change::Recall { about } => {
                if let Some(m) = &self.remembering {
                    (m.say)(&m.memory.recall(about));
                }
            }
            Change::Tell { task } => {
                let t = task_id(task).and_then(|id| w.tasks().into_iter().find(|t| t.id == id));
                if let (Some(m), Some(t)) = (&self.remembering, t) {
                    (m.say)(&standing(&t));
                }
            }
            Change::Item { item, act } => {
                if let Some(t) = &self.trace {
                    t.act(*item, *act);
                }
            }
            Change::Tool { tool } => match (tool, &self.trace) {
                (Tool::StopListening, _) => {
                    if let Some(pause) = &self.pause {
                        pause();
                    }
                }
                (Tool::Tidy, Some(t)) => t.tidy(),
                (Tool::ShowTrace | Tool::HideTrace, Some(t)) => t.open(*tool == Tool::ShowTrace),
                (_, None) => {}
            },
        }
    }
}

/// A listener event: status and errors
/// are passed on; speech goes through the voice's echo guard, and a finished
/// utterance that is the person's goes to the intent layer.
fn hear(e: Value, emit: &Sink, voice: &Voice, worker: &Arc<Worker>, flagger: &Option<Flagger>, reads: &Reads, memory: &Memory, trace: &Arc<Trace>, paused: &Paused, floor: &Floor, call: &OnCall) {
    match e["type"].as_str().unwrap_or("") {
        "status" => emit(json!({ "type": "listener", "state": e["state"], "at": e["at"] })),
        "error" => emit(json!({ "type": "error", "where": "listener", "message": e["message"], "at": e["at"] })),
        "partial" | "utterance" => {
            let id = e["id"].clone();
            let Some(passed) = voice.hear(e) else { return };   // Steer's own voice, heard back
            // While he talks, paused or not, no agent acts on the screen.
            worker.said(floor.quiet(), floor.wait());
            let fin = passed["type"] == "utterance";
            let text = passed["text"].as_str().unwrap_or("").trim().to_string();
            let heard = || emit(json!({ "type": "heard", "id": passed["id"], "text": passed["text"], "final": fin, "quiet_ms": floor.wait().as_millis() as u64, "at": passed["at"] }));
            // Pausing and coming back are heard by their words alone, before
            // the flagger or any reading, and are never a request.
            // What was said before "stop listening" in one utterance is still his.
            // An utterance is its parts in the order said: each is done by
            // Steer itself or goes to the reading.
            let parts = if fin { pause::parts(&text) } else { Vec::new() };
            let control = parts.iter().find_map(|p| match p {
                Part::Control(c, _) => Some(*c),
                Part::Said(_) => None,
            });
            let before = match (control, parts.first()) {
                (None, _) => text.as_str(),
                (_, Some(Part::Said(s))) => *s,
                _ => "",
            };
            // Does the parts in order. Once Steer stops listening, the rest is not heard.
            let run = |parts: &[Part]| {
                for part in parts {
                    match *part {
                        Part::Said(s) => take(s, true, emit, voice, worker, flagger, reads, memory, trace, call),
                        Part::Control(Control::Pause, _) => {
                            call.pause(paused, true, &text);
                            return;
                        }
                        // "Come back" while listening already changes nothing.
                        Part::Control(Control::Resume, said) => {
                            // "Resume" has work paused by a restart go on.
                            if crate::voice::words(said).iter().any(|w| w == "resume") {
                                trace.resume_all();
                            }
                            if let Some(f) = flagger {
                                f.partial("");
                            }
                            worker.heard("", false);
                        }
                        // The trace's own words work on it, and start nothing.
                        Part::Control(c, _) => {
                            match c {
                                Control::Tidy => trace.tidy(),
                                _ => trace.open(c == Control::ShowTrace),
                            }
                            trace.heard("", true);
                            if let Some(f) = flagger {
                                f.partial("");
                            }
                            worker.heard("", false);
                        }
                    }
                }
            };
            // While paused, "come back" may end a longer utterance too. What
            // was said before it is dropped: Steer was not listening.
            let back = if fin && paused.get() { pause::resumes(&text).map(|b| text[b.len()..].trim()) } else { None };
            let control = if back.is_some() { Some(Control::Resume) } else { control };
            // The transcript has all that is heard of a call.
            if (control.is_none() || !before.is_empty()) && !paused.get() {
                call.write(&passed);
            }
            if call.takes(&id) {
                // Said as the call began, before the microphone was off for it:
                // the words are the call's and go no further than its transcript. Pausing and coming back still work, without a
                // word said aloud or kept.
                if let Some(c @ (Control::Pause | Control::Resume)) = control {
                    call.pause(paused, c == Control::Pause, "");
                }
                return;
            }
            if paused.get() {
                // Paused: only the words that resume Steer are shown or acted on.
                paused.miss(&id);
                // What brings it back, and what was said after that, which is
                // done in its order. What came before is dropped.
                let resume = parts.iter().position(|p| matches!(p, Part::Control(Control::Resume, _)));
                let (shown, why, then) = if let Some(rest) = pause::wakes(&text).filter(|_| fin && back.is_none()) {
                    (rest, "Hey Steer", pause::parts(rest))
                } else if let Some(i) = resume {
                    let Part::Control(_, said) = parts[i] else { return };
                    let from = said.as_ptr() as usize - text.as_ptr() as usize;
                    (&text[from..], back.unwrap_or(said), parts[i + 1..].to_vec())
                } else if let Some(back) = back {
                    (back, back, Vec::new())
                } else {
                    return;
                };
                emit(json!({ "type": "heard", "id": passed["id"], "text": shown, "final": true, "quiet_ms": floor.wait().as_millis() as u64, "at": passed["at"] }));
                call.pause(paused, false, why);
                run(&then);
                return;
            }
            if paused.missed(&id) {
                // Begun while paused, and resumed from the menu before its end.
                if control == Some(Control::Pause) {
                    call.pause(paused, true, "");
                }
                return;
            }
            heard();
            floor.heard(&passed);
            // On a call it would be the others who are turned down.
            if !call.get() {
                call.duck.down(floor.wait());
            }
            // "Go ahead" ends his turn: work on the screen goes on at once.
            if fin && floor.over() == Some("go ahead") {
                worker.go_ahead();
                call.duck.up();
                // Said alone, it has work paused by a restart go on, unless a
                // request made just before is what it is about.
                if ready::only_go_ahead(before) {
                    let (w, before) = (Arc::downgrade(worker), worker.newest());
                    trace.go_ahead(move || w.upgrade().is_none_or(|w| !w.unready().is_empty() || w.newest() != before));
                }
            }
            if control.is_some() {
                run(&parts);
                return;
            }
            take(&text, fin, emit, voice, worker, flagger, reads, memory, trace, call);
        }
        _ => {}
    }
}

/// Words said to Steer, finished or still being spoken, go to the trace, the
/// agents at work and the flagger.
fn take(text: &str, fin: bool, emit: &Sink, voice: &Voice, worker: &Arc<Worker>, flagger: &Option<Flagger>, reads: &Reads, memory: &Memory, trace: &Arc<Trace>, call: &OnCall) {
    // "Voice 2 is Martina" names a voice of the last call.
    if let Some((voice_no, name)) = transcript::naming(text).filter(|_| fin) {
        if let Some(known) = call.name(voice_no, &name) {
            voice.say(&if known { format!("Voice {voice_no} is {name} now.") } else { format!("There was no voice {voice_no} on the last call.") });
            return;
        }
    }
    // Words that may yet be "pause" or name a voice wait for their utterance.
    if !fin && (pause::may_become(text) || transcript::may_name(text)) {
        return;
    }
    let text = if fin { text } else { pause::settled(text) };
    call.wants.stir();
    if !text.is_empty() || !fin {
        trace.heard(text, fin);
        worker.heard(text, fin);
    } else {
        // It came to nothing, and the trace waits for no more of it.
        trace.heard("", true);
    }
    let Some(f) = flagger else { return };
    if !fin {
        f.partial(text);
    } else if !text.is_empty() {
        f.utterance(text);
        // "Go ahead" alone has already started what was meant.
        if ready::only_go_ahead(text) {
            call.wants.clear();
        } else {
            call.wants.heard(f.len().saturating_sub(text.split_whitespace().count()), text);
        }
        call.said.heard(text);
        if let Some(tx) = reads.lock().unwrap().as_ref() {
            // The first utterance after Steer asked something is its
            // answer, however short, so it is read whole. A flag Jev
            // raises on the same words adds no second reading. "Go
            // ahead" alone is read whole too: what to start is in the
            // words before it, which may only have been an idea.
            if let Some(id) = memory.answer(ready::only_go_ahead(text)) {
                let len = f.len();
                let n = text.split_whitespace().count();
                let flag = Flag { id, start: len - n, end: len - 1, text: text.to_string(), grew: false, seen: len };
                emit(json!({ "type": "flag", "id": flag.id, "text": flag.text, "grew": false, "answer": true }));
                call.wants.flagged(flag.id);
                let _ = tx.send(read::Event::Flag(flag));
            }
            let _ = tx.send(read::Event::Heard(f.len()));
        }
    }
}

/// Whether the person is on a call, and what Steer does about it: it turns the
/// microphone off, and says nothing aloud while it is off for the call. What it
/// had to say is said after. The person can turn the microphone on again, and
/// Steer then hears and speaks as ever. Its work goes on throughout.
struct OnCall {
    on: AtomicBool,
    /// The microphone's switch, which a call turns off.
    mic: &'static Switch,
    /// Whether the voice is held for it.
    held: AtomicBool,
    /// The last utterance taken to be the call's.
    last: Mutex<Value>,
    voice: Voice,
    worker: Arc<Worker>,
    trace: Arc<Trace>,
    floor: Arc<Floor>,
    flagger: Option<Flagger>,
    emit: Sink,
    /// Writes each call's transcript.
    written: OnceLock<Arc<Calls>>,
    /// A call is begun or ended by one at a time.
    turns: Mutex<()>,
    /// What was said that may be something the person wants.
    wants: Arc<Wants>,
    /// What was said since the last requests started.
    said: Arc<Said>,
    /// Turns other programs' sound down while the person talks to Steer.
    duck: Arc<Duck>,
}

impl OnCall {
    fn get(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    /// Whether the microphone is off for a call.
    fn quiet(&self) -> bool {
        self.get() && self.mic.off()
    }

    /// Holds the voice while the microphone is off for a call, and lets it go
    /// once the call is over or the person has turned the microphone on.
    fn settle(&self) {
        let quiet = self.quiet();
        if self.held.swap(quiet, Ordering::SeqCst) != quiet {
            self.voice.hold(quiet);
        }
    }

    /// Whether the utterance `id` is the call's: written while the microphone
    /// is off for it, so said just before, or begun then and finished later.
    fn takes(&self, id: &Value) -> bool {
        let mut last = self.last.lock().unwrap();
        let its = self.quiet() || (!id.is_null() && *last == *id);
        if its {
            *last = id.clone();
        }
        its
    }

    /// Has Steer stop listening or listen again, told by voice, from the menu
    /// or with the microphone's button: the three are one thing. While it
    /// does not listen, the sound still goes to the listener, and the only
    /// words acted on are those that bring it back. `text` is what the person
    /// said for it. The pill alone shows it: Steer says nothing.
    fn pause(&self, paused: &Paused, on: bool, text: &str) {
        if !paused.set(on) {
            return;
        }
        self.trace.pause(on);
        (self.emit)(json!({ "type": "paused", "paused": on, "text": text }));
        if on {
            self.duck.up();
            self.floor.away();
            // Words still being spoken are held as a partial; they go.
            if let Some(f) = &self.flagger {
                f.partial("");
            }
            self.worker.heard("", false);
            self.trace.heard("", false);
            self.wants.clear();
            self.said.over();
        }
    }

    /// Ending a call takes the few seconds its last words need.
    fn set(&self, on: bool) {
        self.turn(on, true);
    }

    /// The person says the call under way is none: it ends as a call does, but
    /// nothing of it is kept.
    fn never_was(&self) {
        self.turn(false, false);
    }

    fn turn(&self, on: bool, kept: bool) {
        let _turn = self.turns.lock().unwrap();
        if self.on.swap(on, Ordering::SeqCst) == on {
            return;
        }
        self.mic.call(on);
        self.settle();
        if on {
            self.duck.up();
            // Words still being spoken are the call's, and go.
            self.floor.away();
            if let Some(f) = &self.flagger {
                f.partial("");
            }
            self.worker.heard("", false);
            self.trace.heard("", true);
            self.wants.clear();
            self.said.over();
        }
        let mut told = json!({ "type": "call", "on": on });
        if !kept {
            told["kept"] = json!(false);
        }
        (self.emit)(told);
        if let Some(w) = self.written.get() {
            if on {
                w.begin();
            } else if !kept {
                w.discard();
            } else if let Some(t) = w.end() {
                call_ended(t, self.trace.clone());
            }
        }
    }

    /// The call's program plays to the output with this monitor.
    fn plays(&self, monitor: &str) {
        if let Some(w) = self.written.get() {
            w.follow(monitor);
        }
    }

    /// Hands the microphone's words to the transcript, when they were said on a call.
    fn write(&self, passed: &Value) {
        if let Some(w) = self.written.get() {
            w.heard(passed);
        }
    }

    /// Names a voice of the last call. `None` when there never was one.
    fn name(&self, voice: u32, name: &str) -> Option<bool> {
        let calls = self.written.get()?;
        let known = calls.name(voice, name)?;
        if let Some(t) = calls.last().filter(|_| known) {
            self.trace.names(&t);
        }
        Some(known)
    }
}

/// A call is over and its transcript is whole: the trace gains a topic with
/// who agreed to do what, and nothing starts. A call without a word has none.
fn call_ended(transcript: Arc<transcript::Transcript>, trace: Arc<Trace>) {
    if transcript.lines().is_empty() {
        return;
    }
    thread::spawn(move || trace.call(&transcript, agreed::read(&transcript).as_ref()));
}

/// The tasks among those `waiting` that may start by themselves. One that
/// waited as a call `began` was asked for just before it was known, so it may
/// be the call's own words: it waits for "go ahead".
fn may_start(waiting: Vec<u32>, began: bool, asked: bool, stay: &mut HashSet<u32>) -> Vec<u32> {
    if began {
        stay.extend(&waiting);
    }
    stay.retain(|id| waiting.contains(id));
    waiting.into_iter().filter(|id| asked || !stay.contains(id)).collect()
}

/// How often a request that waits is looked at.
const LOOK: Duration = Duration::from_millis(100);

/// Lets each request start once it is ready: at once when the person has been
/// quiet or says "go ahead", and otherwise those of the topics they left.
fn start_ready(worker: std::sync::Weak<Worker>, trace: Arc<Trace>, floor: Arc<Floor>, call: Arc<OnceLock<std::sync::Weak<OnCall>>>, emit: Sink) {
    let (mut stay, mut was) = (HashSet::new(), false);
    while let Some(w) = worker.upgrade() {
        let on_call = call.get().and_then(|c| c.upgrade()).is_some_and(|c| {
            c.settle();
            c.get()
        });
        let began = on_call && !std::mem::replace(&mut was, on_call);
        let waiting = may_start(w.unready(), began, floor.over() == Some("go ahead"), &mut stay);
        if !waiting.is_empty() {
            let ahead = waiting.clone();
            let (tasks, why) = match floor.over() {
                Some("quiet") if !whole(&w, &call) && floor.still().is_some_and(|s| s < floor.wait() + whole::HOLD) => (vec![], "quiet"),
                Some(why) => (waiting, why),
                None => (trace.left(&waiting), "topic"),
            };
            if !tasks.is_empty() {
                emit(json!({ "type": "ready", "tasks": tasks, "why": why, "quiet_ms": floor.wait().as_millis() as u64 }));
                w.ready(tasks).wait();
            } else if floor.still().is_some_and(|s| s >= ready::PREPARE) && whole(&w, &call) {
                w.ahead(ahead).wait();
            }
        }
        drop(w);
        thread::sleep(LOOK);
    }
}

/// Whether the new requests were read as a whole.
fn whole(w: &Worker, call: &OnceLock<std::sync::Weak<OnCall>>) -> bool {
    call.get().and_then(|c| c.upgrade()).is_none_or(|c| c.said.right(&w.new_ones()))
}

/// Reads the new requests as a whole while the person is quiet (see [`crate::whole`]).
fn settle_whole(worker: std::sync::Weak<Worker>, floor: Arc<Floor>, call: std::sync::Weak<OnCall>, mut ask: whole::Ask, emit: Sink) {
    while let (Some(w), Some(c)) = (worker.upgrade(), call.upgrade()) {
        let quiet = floor.still().is_some_and(|s| s >= whole::ASK) && !c.quiet() && !c.wants.reading();
        let new = if quiet { w.new_ones() } else { vec![] };
        if quiet && new.is_empty() && floor.over().is_some() {
            c.said.over();
        }
        let others: Vec<String> = intent_view(&w.tasks()).into_iter().filter(|t| !new.iter().any(|n| n.0.to_string() == t.id)).map(|t| format!("{} ({})", t.title, t.state)).collect();
        if let Some((version, q)) = Some(&new).filter(|n| !n.is_empty()).and_then(|n| c.said.ask(n, &others)) {
            let began = Instant::now();
            let reply = ask(&q);
            let whole = reply.as_deref().and_then(|r| whole::parse(r, &new));
            // Words or a change since then make it worthless: it is asked again.
            if c.said.still(version) && w.new_ones() == new {
                match whole {
                    Some(all) => {
                        emit(json!({ "type": "whole", "tasks": all.iter().map(|t| json!({ "task": t.id, "title": t.title, "joined": t.joined })).collect::<Vec<_>>(), "ms": began.elapsed().as_millis() as u64 }));
                        w.settle(all).wait();
                    }
                    None => emit(json!({ "type": "error", "where": "whole", "message": "Haiku did not give the new requests as a whole.", "reply": reply })),
                }
                c.said.found(version, w.new_ones());
            }
        }
        drop((w, c));
        thread::sleep(LOOK);
    }
}

/// Makes a task of what the person said they want, once they have been quiet
/// for [`wants::WAIT`] (see [`crate::wants`]). It starts as any request does.
fn start_wants(worker: std::sync::Weak<Worker>, floor: Arc<Floor>, call: std::sync::Weak<OnCall>, mut ask: wants::Ask, mut talk: wants::Ask, emit: Sink) {
    // Questions about what to say back that Haiku has left unanswered in a row.
    let mut unanswered = 0;
    while let (Some(w), Some(c)) = (worker.upgrade(), call.upgrade()) {
        let next = if c.quiet() { Next::Nothing } else { floor.still().map_or(Next::Nothing, |quiet| c.wants.next(quiet)) };
        match next {
            Next::Nothing => {}
            Next::Ask { version, said, handled, before } => {
                let tasks: Vec<(String, String)> = intent_view(&w.tasks()).into_iter().map(|t| (t.title, t.state)).collect();
                let titles = wants::asked(&mut ask, &wants::question(&said, &handled, &before, &tasks));
                if titles.is_none() {
                    emit(json!({ "type": "error", "where": "wants", "message": "Haiku did not say whether something is wanted." }));
                }
                c.wants.answered(version, titles.unwrap_or_default());
                continue;
            }
            Next::Start(titles) => {
                emit(json!({ "type": "want", "titles": titles, "quiet_ms": wants::WAIT.as_millis() as u64 }));
                w.add_with_ids(titles).1.wait();
            }
            // Talking along: words only, which start nothing. Without an
            // answer from Haiku, Steer says nothing.
            Next::AskReply { version, said, handled, before } => {
                let tasks: Vec<(String, String)> = intent_view(&w.tasks()).into_iter().map(|t| (t.title, t.state)).collect();
                let reply = wants::replied(&mut talk, &wants::chat_question(&said, &handled, &before, &tasks, &c.trace.outline()));
                match reply {
                    // Every answer is kept, a silent one too, so it can be seen why Steer said nothing.
                    Some(reply) => {
                        unanswered = 0;
                        if reply.is_empty() {
                            emit(json!({ "type": "chat", "text": "", "to": said }));
                        }
                        c.wants.reply(version, reply);
                    }
                    // It is asked again, three times at most.
                    None => {
                        unanswered += 1;
                        emit(json!({ "type": "error", "where": "chat", "message": "Haiku did not say what to say back." }));
                        if unanswered >= 3 {
                            unanswered = 0;
                            c.wants.reply(version, String::new());
                        }
                    }
                }
                continue;
            }
            Next::Say(text) => {
                emit(json!({ "type": "chat", "text": text }));
                c.voice.say(&text);
            }
        }
        drop((w, c));
        thread::sleep(LOOK);
    }
}

/// What the microphone's sound passes on its way to the listener.
struct Near {
    voice: Voice,
    worker: std::sync::Weak<Worker>,
    call: std::sync::Weak<OnCall>,
    paused: Arc<Paused>,
    echo: Option<Arc<Echo>>,
}

/// Starts the audio and streams it to the listener as it comes, with what the
/// computer plays taken out, the others on a call included. When the audio ends, the listener finalises the last utterance and closes; the rest
/// of the session carries on.
fn feed(config: &Config, listener: Arc<Listener>, audio: &Arc<Mutex<Option<Child>>>, emit: &Sink, near: Near) {
    let mut child = match listener::audio_input(config.source.as_deref(), config.audio_cmd.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            emit(json!({ "type": "error", "where": "listener", "message": format!("could not start the audio input: {e}") }));
            listener.stop();
            return;
        }
    };
    let Some(mut out) = child.stdout.take() else { return };
    *audio.lock().unwrap() = Some(child);
    thread::spawn(move || {
        let mut buf = vec![0u8; 3200];
        let mut onset = crate::onset::Onset::default();
        // Steer's own voice, and its echo just after, is nobody's.
        let mut spoke: Option<Instant> = None;
        loop {
            match out.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let call = near.call.upgrade();
                    let on_call = call.as_ref().is_some_and(|c| c.get());
                    let cleaned = near.echo.as_ref().map(|e| e.clean(&buf[..n]));
                    let mut sound = cleaned.unwrap_or_else(|| buf[..n].to_vec());
                    // Muted, only silence goes on from here, to anywhere.
                    let muted = call.as_ref().is_none_or(|c| c.mic.off());
                    if muted {
                        sound.fill(0);
                    }
                    crate::scope::HEARD.push(&sound);
                    if near.voice.speaking() {
                        spoke = Some(Instant::now());
                    }
                    let heard = !muted && onset.feed(&sound);
                    if heard && spoke.is_none_or(|t| t.elapsed() > Duration::from_millis(600)) {
                        if let Some(w) = near.worker.upgrade() {
                            w.voice_heard();
                        }
                        // Only for a moment, unless words follow.
                        if let Some(c) = call.filter(|_| !on_call && !near.paused.get()) {
                            c.duck.down(crate::onset::HOLD);
                        }
                    }
                    listener.send(sound);
                }
            }
        }
        listener.stop();
    });
}

/// Where flagged stretches and finished utterances go to be read; emptied
/// when the session stops, which ends the reader.
type Reads = Arc<Mutex<Option<Sender<read::Event>>>>;

/// A running session. Dropping it does not stop it; call [`Session::stop`].
pub struct Session {
    listener: Option<Arc<Listener>>,
    audio: Arc<Mutex<Option<Child>>>,
    voice: Voice,
    worker: Arc<Worker>,
    reads: Reads,
    memory: Arc<Memory>,
    trace: Arc<Trace>,
    call: Arc<OnCall>,
    paused: Arc<Paused>,
    calls: call::Watch,
    echo: Option<Arc<Echo>>,
    /// Keeps the trace and its tasks on disk, and the thread that writes.
    keeper: (Arc<Keeper>, Mutex<Option<thread::JoinHandle<()>>>),
    stopped: AtomicBool,
}

impl Session {
    pub fn start(config: Config, sink: Sink) -> Session {
        // The running memory; a rehearsal keeps its own, apart from the real one.
        let dir = crate::memory::state_dir();
        let dir = if config.rehearse { dir.join("rehearsal") } else { dir };
        let memory = Memory::open(&dir);
        // The trace and its tasks as they were when Steer last closed.
        let kept_at = dir.join("trace.json");
        let mut kept = crate::keep::read(&kept_at);
        // Finished tasks with no place in the tree are over.
        kept.tasks.retain(|t| !matches!(t.status, worker::Status::Done | worker::Status::Skipped) || kept.trace.holds(t.id));
        let was_paused = kept.paused;
        let keeper = Keeper::new();
        let sizes: Arc<OnceLock<Sizes>> = Arc::default();
        let emit: Sink = {
            let (memory, keeper, sizes) = (memory.clone(), keeper.clone(), sizes.clone());
            Arc::new(move |mut e: Value| {
                if matches!(e["type"].as_str(), Some("trace" | "list" | "step" | "heard" | "message" | "paused")) {
                    keeper.changed();
                }
                if let (Some("trace" | "list"), Some(s)) = (e["type"].as_str(), sizes.get()) {
                    s.changed();
                }
                if e.get("at").is_none() {
                    e["at"] = json!(listener::now_ms());
                }
                memory.event(&e);
                sink(e)
            })
        };
        let skips: Arc<OnceLock<std::sync::Weak<Worker>>> = Arc::default();
        // The window watch: opens, closes, focus and titles, straight from
        // the window manager, so no agent has to report them.
        {
            let (memory, tells) = (memory.clone(), skips.clone());
            thread::spawn(move || {
                let weak = Arc::downgrade(&memory);
                drop(memory);
                let _ = crate::x11::watch_windows(|c| match weak.upgrade() {
                    Some(m) => {
                        m.window(&c);
                        // It may be what a task waits for the user to do.
                        if let crate::x11::WindowChange::Opened(w) | crate::x11::WindowChange::Retitled(w) = &c {
                            if let Some(worker) = tells.get().and_then(|w| w.upgrade()).filter(|_| !Memory::ours(w)) {
                                worker.saw(&w.title);
                            }
                        }
                        true
                    }
                    None => false,
                });
            });
        }

        // The tree beside the circle: it hears the person and watches the list.
        // It has the worker, made below, skip a task whose idea was dropped,
        // add the tasks of a topic that is started, and freeze and resume tasks.
        let trace = {
            let (skips, adds, turns, wholes, folds) = (skips.clone(), skips.clone(), skips.clone(), skips.clone(), skips.clone());
            Arc::new(Trace::new(
                emit.clone(),
                Work {
                    stop: Box::new(move |id| {
                        if let Some(w) = skips.get().and_then(|w| w.upgrade()) {
                            w.skip(Some(id));
                        }
                    }),
                    add: Box::new(move |titles| {
                        let Some(w) = adds.get().and_then(|w| w.upgrade()) else { return vec![] };
                        w.add_list(titles)
                    }),
                    freeze: Box::new(move |id, frozen| {
                        if let Some(w) = turns.get().and_then(|w| w.upgrade()) {
                            drop(if frozen { w.freeze(id) } else { w.thaw(id) });
                        }
                    }),
                    whole: Box::new(move |ids, size| {
                        if let Some(w) = wholes.get().and_then(|w| w.upgrade()) {
                            drop(w.whole(ids, size));
                        }
                    }),
                    fold: Box::new(move |later, first, request| {
                        if let Some(w) = folds.get().and_then(|w| w.upgrade()) {
                            drop(w.skip(Some(later)));
                            drop(w.amend(first, request));
                        }
                    }),
                },
            ))
        };
        trace.organize();

        let voice_emit = emit.clone();
        let voice = Voice::kokoro(Arc::new(move |e| {
            if let Some(e) = voice_event(e) {
                voice_emit(e)
            }
        }));

        // The worker, and its events: the list, steps and messages said aloud.
        let accounts = Arc::new(Accounts::new(&memory.dir.join("accounts.json")));
        let mut options = if config.rehearse { rehearsal_options() } else { Options::default() };
        if !config.rehearse {
            options.judge = Some(crate::judge::judge());
            options.review = Some(crate::handback::review());
            options.cleared = Some(crate::handback::cleared());
            options.tidy = Some(crate::tidy::tidy());
        }
        options.recall = Some({
            let (remembered, trace, accounts) = (recall(&memory), trace.clone(), accounts.clone());
            Arc::new(move |task, request: &str| crate::brief::Remembered {
                outline: trace.gathered(task),
                mailbox: accounts.for_request(task, request, Moment::now()),
                ..remembered(task, request)
            })
        });
        options.wait_for_ready = true;
        // The tree comes back first, so the tasks find their places in it.
        trace.restore(std::mem::take(&mut kept.trace), &kept.tasks);
        options.kept = kept.tasks;
        let (worker, worker_events) = Worker::new(options);
        let worker = Arc::new(worker);
        let _ = skips.set(Arc::downgrade(&worker));
        // How large each task is, found while it waits for its start.
        {
            let (w, told, trace) = (Arc::downgrade(&worker), Arc::downgrade(&worker), Arc::downgrade(&trace));
            let look = move || {
                let trace = trace.upgrade()?;
                Some(w.upgrade()?.to_size().into_iter().map(|(id, request, added)| {
                    let (topic, noted, related) = trace.beside(id);
                    (id, Asked { request, added, topic, noted, related })
                }).collect())
            };
            let _ = sizes.set(Sizes::new(size::haiku(), look, move |id, size| {
                if let Some(w) = told.upgrade() {
                    drop(w.size(id, size));
                }
            }));
        }
        // Told to stop listening before it closed, Steer does not listen now.
        let paused = Arc::new(Paused::default());
        paused.set(was_paused);
        let keeping = {
            let (trace, worker, paused) = (Arc::downgrade(&trace), Arc::downgrade(&worker), paused.clone());
            keeper.run(kept_at, move || Some(Kept { trace: trace.upgrade()?.keep(), tasks: worker.upgrade()?.keep(), paused: paused.get() }))
        };
        let keeper = (keeper, Mutex::new(Some(keeping)));
        let floor = Arc::new(Floor::new(Some(dir.join("quiet.json"))));
        if was_paused {
            floor.away();
            trace.pause(true);
            emit(json!({ "type": "paused", "paused": true, "text": "" }));
        }
        let on_call: Arc<OnceLock<std::sync::Weak<OnCall>>> = Arc::default();
        {
            let (worker, trace, floor, on_call, emit) = (Arc::downgrade(&worker), trace.clone(), floor.clone(), on_call.clone(), emit.clone());
            thread::spawn(move || start_ready(worker, trace, floor, on_call, emit));
        }
        // The flagger, once it has started: it is told what the agent asks.
        let asks: Arc<OnceLock<Flagger>> = Arc::default();
        {
            let asks = asks.clone();
            let emit = emit.clone();
            let voice = voice.clone();
            let trace = trace.clone();
            thread::spawn(move || {
                for e in worker_events {
                    match &e {
                        worker::Event::Error { message, at } => {
                            emit(json!({ "type": "error", "where": "worker", "message": message, "at": at }));
                            continue;
                        }
                        worker::Event::List { tasks, .. } => trace.list(tasks),
                        worker::Event::Account { id, called, account, .. } => {
                            accounts.learn(*id, called, account);
                        }
                        // Something it could not clean up is the user's to know.
                        worker::Event::Left { id, text, .. } => {
                            trace.found_too(*id, text);
                            voice.say(text);
                        }
                        worker::Event::Message { id, text, kind, answer, .. } => {
                            // A task that is simply done says nothing: the
                            // trace and the pill show it. What it found is said.
                            if *answer {
                                trace.found(*id, text);
                            }
                            if *answer || *kind != worker::Status::Done {
                                voice.say(text);
                            }
                            if let Some(f) = asks.get() {
                                f.asked((*kind != worker::Status::Done).then_some(text.as_str()));
                            }
                        }
                        _ => {}
                    }
                    if let Ok(v) = serde_json::to_value(&e) {
                        emit(v);
                    }
                }
            });
        }

        // The understanding: Jev flags stretches of the running transcript
        // that may be requests, and on its own thread each stretch is linked
        // by Jev and read by Haiku, one at a time, then made on the worker.
        let wants: Arc<Wants> = Arc::default();
        let (tx, rx) = channel();
        let reads: Reads = Arc::new(Mutex::new(Some(tx)));
        let flagger = {
            let (reads, emit, wants) = (reads.clone(), emit.clone(), wants.clone());
            Flagger::new(keys::jev_key(), move |o| match o {
                Out::Flag(f) => {
                    emit(json!({ "type": "flag", "id": f.id, "text": f.text, "grew": f.grew }));
                    wants.flagged(f.id);
                    if let Some(tx) = reads.lock().unwrap().as_ref() {
                        let _ = tx.send(read::Event::Flag(f));
                    }
                }
                Out::Error(e) => emit(json!({ "type": "error", "where": "flag", "message": e })),
                Out::Read { .. } => {}
            })
        };
        let reader = {
            let memory = memory.clone();
            let trace = trace.clone();
            read::Reader::new().remembering(Arc::new(move |s: &read::Stretch| {
                let mut extra = memory.reading_context(&format!("{} {}", s.flag.text, s.after)).unwrap_or_else(|| json!({}));
                let topics = trace.topics();
                if !topics.is_empty() {
                    extra["topics"] = topics.into();
                }
                Some(extra)
            }))
        };
        let latest = link::Latest::default();
        let follow = read::Follow::with_reader(Arc::new(reader));
        let follow = match Linker::from_settings() {
            Ok(l) => {
                let (trace, latest) = (trace.clone(), latest.clone());
                follow.with_linker(l.seeing(Arc::new(move || link::Scene { latest: latest.lock().unwrap().map(|id| id.to_string()), spots: trace.spots() })))
            }
            Err(problem) => {
                emit(json!({ "type": "error", "where": "link", "message": problem }));
                follow
            }
        };
        let flagger = match flagger {
            Ok(f) => {
                let say = {
                    let voice = voice.clone();
                    Arc::new(move |t: &str| voice.say(t)) as Arc<dyn Fn(&str) + Send + Sync>
                };
                let remembering = Remembering { memory: memory.clone(), say, asks: asks.clone() };
                let pause = {
                    let (on_call, paused) = (on_call.clone(), paused.clone());
                    Arc::new(move || {
                        if let Some(c) = on_call.get().and_then(std::sync::Weak::upgrade) {
                            c.pause(&paused, true, "");
                        }
                    })
                };
                let understanding = Understanding { worker: worker.clone(), adds: HashMap::new(), emit: emit.clone(), remembering: Some(remembering), trace: Some(trace.clone()), wants: wants.clone(), latest, pause: Some(pause) };
                let _ = asks.set(f.clone());
                let f2 = f.clone();
                thread::spawn(move || understanding.serve(rx, f2, follow));
                Some(f)
            }
            Err(problem) => {
                emit(json!({ "type": "error", "where": "intent", "message": problem }));
                None
            }
        };

        // What the computer plays is taken out of what the microphone hears. A
        // recording in its place has none of it, unless that is given too.
        let echo = (config.audio_cmd.is_none() || config.desktop_cmd.is_some()).then(|| {
            let emit = emit.clone();
            Arc::new(Echo::start(config.desktop_cmd.clone(), move |e| emit(json!({ "type": "error", "where": "echo", "message": e }))))
        });
        let duck = Arc::new(if config.audio_cmd.is_none() { Duck::new(dir.join("duck.json")) } else { Duck::default() });

        // Calls, found by which programs use the microphone and play sound.
        let call = Arc::new(OnCall {
            on: AtomicBool::new(false),
            mic: &crate::scope::MIC,
            held: AtomicBool::new(false),
            last: Mutex::default(),
            voice: voice.clone(),
            worker: worker.clone(),
            trace: trace.clone(),
            floor: floor.clone(),
            flagger: flagger.clone(),
            emit: emit.clone(),
            written: OnceLock::new(),
            turns: Mutex::default(),
            wants: wants.clone(),
            said: Arc::default(),
            duck: duck.clone(),
           
        });
        let _ = on_call.set(Arc::downgrade(&call));
        {
            let (worker, floor, call, emit) = (Arc::downgrade(&worker), floor.clone(), Arc::downgrade(&call), emit.clone());
            let (w, f, c, e) = (worker.clone(), floor.clone(), call.clone(), emit.clone());
            thread::spawn(move || settle_whole(w, f, c, whole::haiku(), e));
            thread::spawn(move || start_wants(worker, floor, call, wants::haiku(), wants::talker(), emit));
        }
        let calls = {
            let (call, echo) = (call.clone(), echo.clone());
            let calls = move |told| match told {
                call::Told::On(on) => call.set(on),
                call::Told::Plays(monitor) => call.plays(&monitor),
            };
            call::Watch::start(calls, move |monitor| {
                if let Some(e) = &echo {
                    e.follow(monitor);
                }
            })
        };

        // The listener: what it hears goes through the voice to the intent layer.
        let audio = Arc::new(Mutex::new(None));
        let near = Near { voice: voice.clone(), worker: Arc::downgrade(&worker), call: Arc::downgrade(&call), paused: paused.clone(), echo: echo.clone() };
        let key = listener::modulate_key().map(|k| k.0);
        // Calls with others are written down through Modulate in either case.
        if let Some(key) = &key {
            let emit = emit.clone();
            let desktop = Desktop { url: listener::speaker_url(&listener::stream_address(), key, "en"), cmd: config.desktop_cmd.clone() };
            let trouble = Arc::new(move |e| emit(json!({ "type": "error", "where": "call", "message": e })));
            let _ = call.written.set(Arc::new(Calls::new(transcript::folder(&memory.dir), desktop, paused.clone(), trouble)));
        }
        let listener = match key {
            None => {
                emit(json!({ "type": "error", "where": "listener", "message": "No Modulate key. Add one in Steer's settings." }));
                None
            }
            Some(key) => {
                let url = listener::stream_url(&listener::stream_address(), &key, "en");
                let (heard, voice, worker, reads, memory, trace) = (emit.clone(), voice.clone(), worker.clone(), reads.clone(), memory.clone(), trace.clone());
                let (call, paused) = (call.clone(), paused.clone());
                let l = Arc::new(Listener::spawn(url, move |ev| hear(ev.to_json(listener::now_ms()), &heard, &voice, &worker, &flagger, &reads, &memory, &trace, &paused, &floor, &call)));
                feed(&config, l.clone(), &audio, &emit, near);
                Some(l)
            }
        };
        Session { listener, audio, voice, worker, reads, memory, trace, call, paused, calls, echo, keeper, stopped: AtomicBool::new(false) }
    }

    /// Removes, stops or resumes an item of the trace, from its menu.
    pub fn trace_act(&self, item: u32, act: Act) {
        self.trace.act(item, act);
    }

    /// Shows or hides the trace, from the circle's menu.
    pub fn show_trace(&self, open: bool) {
        self.trace.open(open);
    }

    /// Pauses Steer or has it listen again, from the circle's menu, as saying
    /// "stop listening" or "come back" does.
    pub fn pause(&self, on: bool) {
        self.call.pause(&self.paused, on, "");
    }

    /// The microphone was turned on or off on the pill, which is pausing and
    /// coming back. On a call it also turns on the microphone that the call
    /// turned off.
    pub fn microphone(&self, on: bool) {
        if on {
            self.call.mic.turn(false);
        }
        self.call.pause(&self.paused, !on, "");
    }

    /// The speaker was turned on or off on the pill. Off, what is being said
    /// is cut and what waits to be said is dropped.
    pub fn speaker(&self, on: bool) {
        crate::scope::SPEAKER.turn(!on);
        if !on {
            self.voice.quiet("speaker off");
        }
    }

    /// Begins a call or ends it, as the watcher of calls does.
    pub fn call(&self, on: bool) {
        self.call.set(on);
    }

    /// The user says Steer is wrong to take them to be on a call. It is over at
    /// once, and what was heard during it stays out of the requests.
    pub fn not_a_call(&self) {
        self.calls.not_a_call();
        self.call.never_was();
    }

    /// Stops everything: the listener and its audio, the voice, the worker's
    /// agent and the intent layer's Claude process. Safe to call twice.
    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        self.calls.stop();
        self.call.duck.stop();
        if let Some(e) = &self.echo {
            e.stop();
        }
        // What waited for the end of the call is dropped, and not said now.
        self.voice.quiet("stopped");
        self.call(false);
        if let Some(l) = &self.listener {
            l.stop();
        }
        if let Some(mut child) = self.audio.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        // Kept as it stands, before the agents are ended.
        self.keeper.0.finish();
        if let Some(t) = self.keeper.1.lock().unwrap().take() {
            let _ = t.join();
        }
        self.trace.stop();
        self.voice.quiet("stopped");
        self.worker.stop().wait();
        // Closing the channel ends the reader once a reading under way is done.
        self.reads.lock().unwrap().take();
        self.memory.flush();
    }
}

/// What an agent is told from the memory when its task starts: the things in
/// play, and what the user taught about this request's thing.
pub fn recall(memory: &Arc<Memory>) -> worker::Recall {
    let memory = memory.clone();
    Arc::new(move |task, request| crate::brief::Remembered { things: memory.summary(), known: memory.for_request(task, request), ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read::{Ask, Event, Follow, Reading, Stretch};
    use std::time::Instant;

    /// Stands in for Haiku: each stretch asks for one task, named by its last
    /// word, and the weather stretch takes far longer to answer than the rest.
    #[derive(Default)]
    struct Slow {
        began: Mutex<Vec<(String, Instant)>>,
        answered: Mutex<Vec<(String, Instant)>>,
    }

    impl Ask for Slow {
        fn read(&self, s: &Stretch, list: &intent::List) -> Result<Reading, String> {
            let what = s.flag.text.split_whitespace().last().unwrap_or("").trim_end_matches('.').to_string();
            self.began.lock().unwrap().push((what.clone(), Instant::now()));
            thread::sleep(Duration::from_millis(if what == "weather" { 1500 } else { 100 }));
            self.answered.lock().unwrap().push((what.clone(), Instant::now()));
            let reply = json!({ "changes": [{ "do": "add", "titles": [format!("check the {what}")] }] }).to_string();
            let mut n = 0;
            let (changes, unfinished) = read::parse(&reply, list, &mut || {
                n += 1;
                format!("{what}{n}")
            })
            .unwrap();
            Ok(Reading { changes, unfinished, ms: 0, reply, linked: None })
        }
    }

    #[test]
    fn a_calls_words_go_nowhere_and_pause_and_come_back_still_work() {
        let dir = std::env::temp_dir().join(format!("steer-session-call-{}-{}", std::process::id(), listener::now_ms()));
        let memory = Memory::open(&dir);
        let events: Arc<Mutex<Vec<Value>>> = Arc::default();
        let emit: Sink = {
            let (events, memory) = (events.clone(), memory.clone());
            Arc::new(move |e| {
                memory.event(&e);
                events.lock().unwrap().push(e)
            })
        };
        let (worker, _events) = Worker::new(rehearsal_options());
        let worker = Arc::new(worker);
        let trace = Arc::new(Trace::new(Arc::new(|_| {}), Work { stop: Box::new(|_| {}), add: Box::new(|_| vec![]), freeze: Box::new(|_, _| {}), whole: Box::new(|_, _| {}), fold: Box::new(|_, _, _| {}) }));
        let spoken: Arc<Mutex<Vec<Value>>> = Arc::default();
        let voice = {
            let spoken = spoken.clone();
            Voice::new(Box::new(crate::voice::KokoroTts::default()), Box::new(|| Err("no sound in a test".into())), "af_heart", 1.0, Arc::new(move |e| spoken.lock().unwrap().push(e)))
        };
        let floor = Arc::new(Floor::new(None));
        let (paused, reads) = (Paused::default(), Reads::default());
        let call = OnCall { on: AtomicBool::new(false), mic: Box::leak(Box::new(Switch::new())), held: AtomicBool::new(false), last: Mutex::default(), voice: voice.clone(), worker: worker.clone(), trace: trace.clone(), floor: floor.clone(), flagger: None, emit: emit.clone(), written: OnceLock::new(), turns: Mutex::default(), wants: Arc::default(), said: Arc::default(), duck: Arc::default(), };
        let mut id = 0;
        let mut say = |text: &str| {
            id += 1;
            for kind in ["partial", "utterance"] {
                hear(json!({ "type": kind, "id": id, "text": text }), &emit, &voice, &worker, &None, &reads, &memory, &trace, &paused, &floor, &call);
            }
            std::mem::take(&mut *events.lock().unwrap())
        };
        assert_eq!(say("Book the ferry.").len(), 2, "heard before the call");

        call.set(true);
        call.set(true);
        let told = say("Please send the plumber the green invoice.");
        assert_eq!(told, [json!({ "type": "call", "on": true })], "the call is told of once, and none of its words");
        assert_eq!(say("Pause."), [json!({ "type": "paused", "paused": true, "text": "" })]);
        assert_eq!(say("Come back."), [json!({ "type": "paused", "paused": false, "text": "" })]);
        assert!(!voice.speaking());

        call.mic.turn(false);
        assert_eq!(say("Book the ferry.").len(), 2, "with the microphone on again it hears as ever");
        call.settle();
        assert!(!call.held.load(Ordering::SeqCst), "and may speak");
        call.mic.turn(true);
        call.set(false);
        assert!(!call.mic.off());
        assert_eq!(std::mem::take(&mut *events.lock().unwrap()), [json!({ "type": "call", "on": false })]);
        assert_eq!(say("Book the ferry.").len(), 2, "the words after the call");
        call.set(true);
        call.never_was();
        call.never_was();
        let told = std::mem::take(&mut *events.lock().unwrap());
        assert_eq!(told, [json!({ "type": "call", "on": true }), json!({ "type": "call", "on": false, "kept": false })], "a call that was none is marked");
        let told = say("Lunch was late today. Okay, stop listening.");
        assert_eq!(told.iter().map(|e| e["type"].as_str().unwrap()).collect::<Vec<_>>(), ["heard", "heard", "paused"], "stop listening at the end pauses");
        assert!(say("Book the ferry.").is_empty(), "nothing is heard while paused");
        call.pause(&paused, false, "");
        assert_eq!(say("Book the ferry.")[0], json!({ "type": "paused", "paused": false, "text": "" }), "resumed from the menu");
        call.pause(&paused, true, "");
        assert_eq!(say("Book the ferry."), [json!({ "type": "paused", "paused": true, "text": "" })], "paused from the menu, it hears nothing");
        assert_eq!(say("Come back.").iter().map(|e| e["type"].as_str().unwrap()).collect::<Vec<_>>(), ["heard", "paused"], "and comes back by voice");
        say("Stop listening.");
        assert!(say("When does the walrus come back?").is_empty(), "still paused");
        let told = say("The walrus naps. Hey Steer, book the ferry.");
        assert_eq!(told.iter().map(|e| (e["type"].as_str().unwrap(), e["text"].as_str().unwrap_or(""))).collect::<Vec<_>>()[..2], [("heard", "book the ferry."), ("paused", "Hey Steer")], "hey Steer wakes it with what follows");
        assert!(!paused.get());
        say("Stop listening.");
        let told = say("Come back online, book the ferry, and then stop listening again.");
        let pauses: Vec<bool> = told.iter().filter(|e| e["type"] == "paused").map(|e| e["paused"].as_bool().unwrap()).collect();
        assert_eq!(pauses, [false, true], "it comes back, takes the request, and stops listening again: {told:?}");
        assert_eq!(told[0]["text"], "Come back online, book the ferry, and then stop listening again.");
        assert!(paused.get());
        let told = say("The walrus sings at noon. Okay, come back.");
        assert_eq!(told.iter().map(|e| (e["type"].as_str().unwrap(), e["text"].as_str().unwrap())).collect::<Vec<_>>(), [("heard", "Okay, come back."), ("paused", "Okay, come back.")], "it comes back without what was said before");
        call.pause(&paused, true, "");
        hear(json!({ "type": "partial", "id": "half", "text": "The secret" }), &emit, &voice, &worker, &None, &reads, &memory, &trace, &paused, &floor, &call);
        call.pause(&paused, false, "");
        hear(json!({ "type": "utterance", "id": "half", "text": "The secret garden." }), &emit, &voice, &worker, &None, &reads, &memory, &trace, &paused, &floor, &call);
        assert!(std::mem::take(&mut *events.lock().unwrap()).iter().all(|e| e["type"] == "paused"), "what was begun while paused stays unheard");
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!voice.speaking() && spoken.lock().unwrap().is_empty(), "pausing and coming back are silent: {:?}", spoken.lock().unwrap());
        voice.say("Hello.");
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!spoken.lock().unwrap().is_empty(), "words said aloud would have shown here");
        assert!(worker.tasks().is_empty());
        memory.flush();
        let kept: String = std::fs::read_dir(dir.join("journal")).or_else(|_| std::fs::read_dir(&dir)).unwrap().flatten().filter_map(|f| std::fs::read_to_string(f.path()).ok()).collect();
        assert!(kept.contains("ferry") && !kept.contains("plumber") && !kept.contains("walrus"), "the journal holds none of the call or the pause: {kept}");
        worker.stop().wait();
    }

    #[test]
    fn what_was_asked_as_a_call_began_waits_for_go_ahead() {
        let mut stay = HashSet::new();
        assert_eq!(may_start(vec![1], false, false, &mut stay), [1]);
        assert!(may_start(vec![1, 2], true, false, &mut stay).is_empty(), "asked for as it began");
        assert_eq!(may_start(vec![1, 2, 3], false, false, &mut stay), [3], "a request made on the call starts by itself");
        assert_eq!(may_start(vec![1, 2], false, true, &mut stay), [1, 2]);
        assert!(may_start(vec![], false, false, &mut stay).is_empty());
        assert!(stay.is_empty());
    }

    fn at(words: &[&str], phrase: &str) -> (usize, usize) {
        let p: Vec<&str> = phrase.split(' ').collect();
        let start = words.windows(p.len()).position(|w| w == p.as_slice()).unwrap();
        (start, start + p.len() - 1)
    }

    #[test]
    fn readings_run_side_by_side_and_reach_the_worker_in_spoken_order() {
        let said = "add the weather so anyway lunch was fine today and then add the plumber that is all for now";
        let words: Vec<&str> = said.split(' ').collect();
        let (w0, w1) = at(&words, "add the weather");
        let (p0, p1) = at(&words, "add the plumber");
        let flag = |id, start, end| Flag { id, start, end, text: words[start..=end].join(" "), grew: false, seen: end + 1 };
        let slow = Arc::new(Slow::default());
        let (worker, _events) = Worker::new(rehearsal_options());
        let worker = Arc::new(worker);
        let commands: Arc<Mutex<Vec<Value>>> = Arc::default();
        let seen = commands.clone();
        let emit: Sink = Arc::new(move |v: Value| {
            if v["type"] == "command" {
                seen.lock().unwrap().push(v["change"].clone());
            }
        });
        let understanding = Understanding { worker: worker.clone(), adds: HashMap::new(), emit, remembering: None, trace: None, wants: Arc::default(), latest: Arc::default(), pause: None };
        let (tx, rx) = channel();
        // Both requests are spoken and their utterances end before either is answered.
        for ev in [Event::Flag(flag(1, w0, w1)), Event::Heard(w1 + 2), Event::Flag(flag(2, p0, p1)), Event::Heard(p1 + 2)] {
            tx.send(ev).unwrap();
        }
        drop(tx);
        let t0 = Instant::now();
        let all = words.join(" ");
        let text = |a: usize, b: usize| all.split(' ').skip(a).take(b.saturating_sub(a)).collect::<Vec<_>>().join(" ");
        understanding.follow(rx, Follow::with_reader(slow.clone()), &text, &|| words.len(), &|| None);
        let took = t0.elapsed();

        let began = slow.began.lock().unwrap().clone();
        let answered = slow.answered.lock().unwrap().clone();
        let when = |list: &[(String, Instant)], what: &str| list.iter().find(|(w, _)| w == what).unwrap().1;
        assert!(when(&answered, "plumber") < when(&answered, "weather"), "Haiku answers out of order");
        assert!(when(&began, "plumber") < when(&answered, "weather"), "the second reading began while the first was still out");
        assert!(took < Duration::from_millis(1500 + 100 + 500), "both readings took {took:?}, as if one waited on the other");

        let titles: Vec<String> = commands.lock().unwrap().iter().map(|c| c["titles"][0].as_str().unwrap().to_string()).collect();
        assert_eq!(titles, ["check the weather", "check the plumber"], "changes go out in spoken order");
        let end = Instant::now() + Duration::from_secs(5);
        while worker.tasks().len() < 2 && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        let on_list: Vec<String> = worker.tasks().iter().map(|t| t.text.clone()).collect();
        assert_eq!(on_list, ["check the weather", "check the plumber"], "the worker made them in spoken order");
        worker.stop().wait();
    }

    /// Steer with stand-ins for the listener's words, Jev, Haiku and the agents,
    /// wired as `Session::start` wires them.
    #[test]
    fn stop_listening_stops_only_the_listening() {
        let dir = std::env::temp_dir().join(format!("steer-session-pause-{}-{}", std::process::id(), listener::now_ms()));
        let memory = Memory::open(&dir);
        let events: Arc<Mutex<Vec<Value>>> = Arc::default();
        let emit: Sink = {
            let events = events.clone();
            Arc::new(move |e| events.lock().unwrap().push(e))
        };
        let mut options = Options { wait_for_ready: true, ..rehearsal_options() };
        for (name, short) in [("FAKE_STEPS", "3"), ("STEP_MS", "100"), ("FAKE_STEP_BUSY_MS", "100")] {
            options.env.iter_mut().find(|(k, _)| k == name).unwrap().1 = short.into();
        }
        let log = options.env.iter().find(|(k, _)| k == "FAKE_AGENT_LOG").unwrap().1.clone();
        let (worker, told) = Worker::new(options);
        let worker = Arc::new(worker);
        // The trace's reading takes a moment, so it is still out at the pause.
        let read: Arc<Mutex<Vec<String>>> = Arc::default();
        let trace = {
            let read = read.clone();
            let work = Work { stop: Box::new(|_| {}), add: Box::new(|_| vec![]), freeze: Box::new(|_, _| {}), whole: Box::new(|_, _| {}), fold: Box::new(|_, _, _| {}) };
            Arc::new(Trace::reading_with(
                Arc::new(|_| {}),
                work,
                Box::new(move |_| {
                    let read = read.clone();
                    Box::new(move |q| {
                        read.lock().unwrap().push(q.to_string());
                        Some(r#"{"ops":[]}"#.into())
                    })
                }),
            ))
        };
        {
            let trace = trace.clone();
            thread::spawn(move || {
                for e in told {
                    if let worker::Event::List { tasks, .. } = &e {
                        trace.list(tasks);
                    }
                }
            });
        }
        // Jev answers 300 ms after it is asked, once Steer is paused: a request
        // runs from the first "add" not flagged yet to the last word.
        let (tx, rx) = channel();
        let reads: Reads = Arc::new(Mutex::new(Some(tx)));
        let flagger = {
            let reads = reads.clone();
            Flagger::reading_with(
                |r| {
                    thread::sleep(Duration::from_millis(300));
                    let Some(at) = (0..r.words.len()).find(|i| !r.flagged[*i] && r.words[*i].eq_ignore_ascii_case("add")) else { return Ok(Default::default()) };
                    let word = |i: usize| Some((format!("w{}", r.first + i), 0.95));
                    Ok(crate::flag::Answers { request: 0.95, start: word(at), end: word(r.words.len() - 1), continues: None })
                },
                move |o| {
                    if let (Out::Flag(f), Some(tx)) = (o, reads.lock().unwrap().as_ref()) {
                        let _ = tx.send(Event::Flag(f));
                    }
                },
            )
        };
        let haiku = Arc::new(Slow::default());
        {
            let (f, follow) = (flagger.clone(), Follow::with_reader(haiku.clone()));
            let understanding = Understanding { worker: worker.clone(), adds: HashMap::new(), emit: emit.clone(), remembering: None, trace: Some(trace.clone()), wants: Arc::default(), latest: Arc::default(), pause: None };
            thread::spawn(move || understanding.serve(rx, f, follow));
        }
        let voice = Voice::new(Box::new(crate::voice::KokoroTts::default()), Box::new(|| Err("no sound in a test".into())), "af_heart", 1.0, Arc::new(|_| {}));
        let floor = Arc::new(Floor::new(None));
        let paused = Paused::default();
        let call = OnCall { on: AtomicBool::new(false), mic: Box::leak(Box::new(Switch::new())), held: AtomicBool::new(false), last: Mutex::default(), voice: voice.clone(), worker: worker.clone(), trace: trace.clone(), floor: floor.clone(), flagger: Some(flagger.clone()), emit: emit.clone(), written: OnceLock::new(), turns: Mutex::default(), wants: Arc::default(), said: Arc::default(), duck: Arc::default(), };
        {
            let (worker, trace, floor, emit) = (Arc::downgrade(&worker), trace.clone(), floor.clone(), emit.clone());
            thread::spawn(move || start_ready(worker, trace, floor, Arc::default(), emit));
        }
        let hearing = Some(flagger.clone());
        let hear = |kind: &str, id: u32, text: &str| hear(json!({ "type": kind, "id": id, "text": text }), &emit, &voice, &worker, &hearing, &reads, &memory, &trace, &paused, &floor, &call);
        let status = |task: &str| worker.tasks().iter().find(|t| t.text == task).map(|t| t.status);
        let until = |what: &str, is: &dyn Fn() -> bool| {
            let t0 = Instant::now();
            while !is() {
                assert!(t0.elapsed() < Duration::from_secs(30), "{what}: {:?}", worker.tasks().iter().map(|t| (t.text.clone(), t.status)).collect::<Vec<_>>());
                thread::sleep(Duration::from_millis(10));
            }
        };

        // One task works and one waits when the user speaks.
        let (ids, added) = worker.add_with_ids(["Water the plants"]);
        added.wait();
        worker.ready(ids).wait();
        until("the first task works", &|| status("Water the plants") == Some(worker::Status::Working));
        for (kind, text) in [
            ("partial", "Add the plumber."),
            ("partial", "Add the plumber. Okay, stop"),
            ("partial", "Add the plumber. Okay, stop listening"),
        ] {
            hear(kind, 1, text);
        }
        worker.add_with_ids(["Sweep the porch"]).1.wait();
        hear("utterance", 1, "Add the plumber. Okay, stop listening.");
        assert!(paused.get());
        assert!(status("check the plumber.").is_none() && status("check the plumber").is_none(), "Steer is paused before the request is understood");
        assert_ne!(status("Water the plants"), Some(worker::Status::Done), "and before the first task ends");
        assert_eq!(status("Sweep the porch"), Some(worker::Status::Waiting));
        // Said while Steer is paused, a request is none.
        hear("partial", 2, "Add the weather.");
        hear("utterance", 2, "Add the weather.");

        until("every task ends while Steer is paused", &|| worker.tasks().len() == 3 && worker.tasks().iter().all(|t| t.status == worker::Status::Done));
        until("the trace has read the request and its task", &|| {
            let read = read.lock().unwrap().join("\n");
            read.contains("Add the plumber.") && read.contains("check the plumber")
        });
        assert!(paused.get(), "Steer is still paused");
        let mut titles: Vec<String> = worker.tasks().iter().map(|t| t.text.clone()).collect();
        titles.sort();
        assert_eq!(titles, ["Sweep the porch", "Water the plants", "check the plumber"]);
        assert_eq!(flagger.words(0, flagger.len()), "Add the plumber.", "all that Jev and Haiku have of it");
        let briefs = std::fs::read_to_string(log).unwrap();
        let events = json!(*events.lock().unwrap()).to_string();
        for (to, text) in [("the agents", briefs), ("the trace", read.lock().unwrap().join("\n")), ("the flags", json!(flagger.flags().iter().map(|f| f.text.clone()).collect::<Vec<_>>()).to_string())] {
            assert!(!text.to_lowercase().contains("listening"), "{to} are told of it: {text}");
        }
        assert!(!events.contains("weather"), "{events}");
        reads.lock().unwrap().take();
        worker.stop().wait();
    }

    /// Says each line that many seconds after the one before, with Jev finding
    /// a request in every one and its reading calling it talk unless it asks
    /// to add something, as on 2026-12-23. Gives each task with the seconds
    /// from the last line to its start.
    fn starts(script: &[(u64, &str)]) -> Vec<(String, f32)> {
        struct Plain;
        impl Ask for Plain {
            fn read(&self, s: &Stretch, list: &intent::List) -> Result<Reading, String> {
                let reply = if s.flag.text.starts_with("Add") { r#"{"changes":[{"do":"add","titles":["Add the plumber"]}]}"# } else { r#"{"changes":[]}"# };
                let (changes, unfinished) = read::parse(reply, list, &mut || "a1".into()).unwrap();
                Ok(Reading { changes, unfinished, ms: 0, reply: reply.into(), linked: None })
            }
        }
        static RUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("steer-session-want-{}-{}", std::process::id(), RUN.fetch_add(1, Ordering::SeqCst)));
        let memory = Memory::open(&dir);
        let emit: Sink = Arc::new(|_| {});
        let (worker, told) = Worker::new(Options { wait_for_ready: true, ..rehearsal_options() });
        let worker = Arc::new(worker);
        thread::spawn(move || told.into_iter().for_each(drop));
        let trace = Arc::new(Trace::new(Arc::new(|_| {}), Work { stop: Box::new(|_| {}), add: Box::new(|_| vec![]), freeze: Box::new(|_, _| {}), whole: Box::new(|_, _| {}), fold: Box::new(|_, _, _| {}) }));
        let wants: Arc<Wants> = Arc::default();
        let (tx, rx) = channel();
        let reads: super::Reads = Arc::new(Mutex::new(Some(tx)));
        let flagger = {
            let (reads, wants) = (reads.clone(), wants.clone());
            Flagger::reading_with(
                |r| {
                    let Some(at) = (0..r.words.len()).find(|i| !r.flagged[*i]) else { return Ok(Default::default()) };
                    let word = |i: usize| Some((format!("w{}", r.first + i), 0.95));
                    Ok(crate::flag::Answers { request: 0.95, start: word(at), end: word(r.words.len() - 1), continues: None })
                },
                move |o| {
                    if let (Out::Flag(f), Some(tx)) = (o, reads.lock().unwrap().as_ref()) {
                        wants.flagged(f.id);
                        let _ = tx.send(Event::Flag(f));
                    }
                },
            )
        };
        {
            let (f, follow) = (flagger.clone(), Follow::with_reader(Arc::new(Plain)));
            let understanding = Understanding { worker: worker.clone(), adds: HashMap::new(), emit: emit.clone(), remembering: None, trace: None, wants: wants.clone(), latest: Arc::default(), pause: None };
            thread::spawn(move || understanding.serve(rx, f, follow));
        }
        let voice = Voice::new(Box::new(crate::voice::KokoroTts::default()), Box::new(|| Err("no sound in a test".into())), "af_heart", 1.0, Arc::new(|_| {}));
        let (floor, paused) = (Arc::new(Floor::new(None)), Paused::default());
        let call = Arc::new(OnCall { on: AtomicBool::new(false), mic: Box::leak(Box::new(Switch::new())), held: AtomicBool::new(false), last: Mutex::default(), voice: voice.clone(), worker: worker.clone(), trace: trace.clone(), floor: floor.clone(), flagger: Some(flagger.clone()), emit: emit.clone(), written: OnceLock::new(), turns: Mutex::default(), wants, said: Arc::default(), duck: Arc::default(), });
        {
            let (w, t, f, e) = (Arc::downgrade(&worker), trace.clone(), floor.clone(), emit.clone());
            thread::spawn(move || start_ready(w, t, f, Arc::default(), e));
            // Haiku's own answers to these words are in `test/wants`.
            let ask: wants::Ask = Box::new(|q| Some(if q.contains("I need a game") { r#"{"wants":["Open a game to play, such as checkers or Minesweeper"]}"# } else { r#"{"wants":[]}"# }.into()));
            let (w, f, c, e) = (Arc::downgrade(&worker), floor.clone(), Arc::downgrade(&call), emit.clone());
            let talk: wants::Ask = Box::new(|_| Some(r#"{"reply":""}"#.into()));
            thread::spawn(move || start_wants(w, f, c, ask, talk, e));
        }
        let hearing = Some(flagger);
        for (i, (after, text)) in script.iter().enumerate() {
            thread::sleep(Duration::from_secs(*after));
            match *text {
                "(a call)" => call.set(true),
                text => {
                    for kind in ["partial", "utterance"] {
                        hear(json!({ "type": kind, "id": i, "text": text }), &emit, &voice, &worker, &hearing, &reads, &memory, &trace, &paused, &floor, &call);
                    }
                }
            }
        }
        let (last, mut started) = (Instant::now(), vec![]);
        while last.elapsed() < Duration::from_secs(13) {
            for t in worker.tasks() {
                if t.status != worker::Status::Waiting && !started.iter().any(|(text, _)| *text == t.text) {
                    started.push((t.text.clone(), last.elapsed().as_secs_f32()));
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        reads.lock().unwrap().take();
        worker.stop().wait();
        started
    }

    #[test]
    fn what_the_person_wants_starts_after_ten_quiet_seconds() {
        const GAME: &str = "I need a game to play. Do we have like checkers or minesweeper?";
        const OPEN: &str = "Open a game to play, such as checkers or Minesweeper";
        // Side by side, as each waits in real time.
        let runs = |scripts: Vec<Vec<(u64, &'static str)>>| -> Vec<Vec<(String, f32)>> {
            let all: Vec<_> = scripts.into_iter().map(|s| thread::spawn(move || starts(&s))).collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        };
        let got = runs(vec![
            vec![(0, GAME)],
            vec![(0, GAME), (7, "It is a nice day.")],
            vec![(0, "Add the plumber.")],
            vec![(0, GAME), (3, "Never mind.")],
            vec![(0, "Maybe we should go camping some day.")],
            vec![(0, GAME), (3, "(a call)")],
            vec![(0, GAME), (3, "Okay, stop listening.")],
        ]);
        for (i, from) in [(0, "the last word"), (1, "the words that began the wait again")] {
            assert_eq!(got[i].len(), 1, "{:?}", got[i]);
            assert_eq!(got[i][0].0, OPEN);
            assert!((9.9..11.5).contains(&got[i][0].1), "ten seconds from {from}: {:?}", got[i]);
        }
        assert_eq!(got[2].len(), 1, "{:?}", got[2]);
        assert!((1.9..3.0).contains(&got[2][0].1), "a clear request keeps its own quiet time: {:?}", got[2]);
        for (i, why) in [(3, "never mind"), (4, "thinking aloud"), (5, "a call"), (6, "stop listening")] {
            assert!(got[i].is_empty(), "{why} starts nothing: {:?}", got[i]);
        }
    }

    #[test]
    fn a_teaching_is_kept_without_a_task_and_a_correction_redirects_its_task_too() {
        let dir = std::env::temp_dir().join(format!("steer-session-memory-{}-{}", std::process::id(), listener::now_ms()));
        let memory = Memory::open(&dir);
        let said: Arc<Mutex<Vec<String>>> = Arc::default();
        let events: Arc<Mutex<Vec<Value>>> = Arc::default();
        let (worker, _events) = Worker::new(rehearsal_options());
        let worker = Arc::new(worker);
        let emit: Sink = {
            let events = events.clone();
            Arc::new(move |v| events.lock().unwrap().push(v))
        };
        let say = {
            let said = said.clone();
            Arc::new(move |t: &str| said.lock().unwrap().push(t.to_string())) as Arc<dyn Fn(&str) + Send + Sync>
        };
        let mut u = Understanding { worker: worker.clone(), adds: HashMap::new(), emit, remembering: Some(Remembering { memory: memory.clone(), say, asks: Arc::default() }), trace: None, wants: Arc::default(), latest: Arc::default(), pause: None };
        let flag = read::Event::Flag(Flag { id: 1, start: 0, end: 1, text: "x".into(), grew: false, seen: 2 });
        let reading = |changes: Vec<Change>| Ok(Reading { changes, unfinished: false, ms: 0, reply: String::new(), linked: None });

        // A teaching alone: kept, said back, and no task.
        u.heard(&flag, reading(vec![Change::Remember { about: "calculator".into(), text: "Open the calculator in advanced mode.".into(), task: None }]));
        assert!(worker.tasks().is_empty(), "a teaching starts no task");
        assert_eq!(said.lock().unwrap().last().map(String::as_str), Some("I'll remember that."));

        // A correction while a task runs: its instruction and the piece both.
        let (ids, done) = worker.add_with_ids(["Open the budget spreadsheet"]);
        done.wait();
        let task = ids[0].to_string();
        u.heard(&flag, reading(vec![
            Change::Instruct { task: task.clone(), text: "not that one, the March budget".into() },
            Change::Remember { about: "budget spreadsheet".into(), text: "The budget spreadsheet Aaron means is the March one.".into(), task: Some(task.clone()) },
        ]));
        worker.idle().wait();
        assert_eq!(worker.tasks()[0].instructions, ["not that one, the March budget"]);
        let k = memory.knowledge();
        assert_eq!(k.records.len(), 2);
        assert_eq!((k.records[1].kind.as_str(), k.records[1].request.as_str()), ("correction", "Open the budget spreadsheet"));

        // Asked what it knows, it says; told to forget, it forgets.
        u.heard(&flag, reading(vec![Change::Recall { about: "calculator".into() }]));
        assert!(said.lock().unwrap().last().unwrap().contains("advanced mode"));
        u.heard(&flag, reading(vec![Change::Forget { record: "1".into() }]));
        assert_eq!(memory.knowledge().records.len(), 1);

        // Unsure what "it" is, Steer asks, and the next readings see the question.
        u.heard(&flag, reading(vec![Change::Ask { text: "Which window should I close?".into() }]));
        assert!(events.lock().unwrap().iter().any(|e| e["type"] == "ask" && e["text"] == "Which window should I close?"));
        assert_eq!(said.lock().unwrap().last().map(String::as_str), Some("Which window should I close?"));
        assert_eq!(memory.reading_context("the calculator").unwrap()["steer_asked"], "Which window should I close?");
        worker.stop().wait();
    }
}
