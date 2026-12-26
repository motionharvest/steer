//! Jev places a flagged stretch: what it belongs with, or which tool it asks for.
//!
//! Haiku says exactly what a stretch asks (see [`crate::read`]), and takes
//! about a second to do it. Jev answers in about a tenth of that, so before
//! Haiku is asked, Jev is shown the stretch, the list and the trace, and
//! answers a few questions in one request: what kind of speech it is, what it
//! is about, which of Steer's own tools it asks for, and whether it is one
//! whole request.
//!
//! What it is about is settled here and not by Jev alone. Jev gives the odds of
//! every task and every idea of the trace; those are then weighed by the words
//! that were said (see [`weigh`]): a thing whose own words were said, in its
//! title or in what the trace holds under it, counts for more, the more so the
//! fewer others share the word. When no such word was said, the task last
//! added to counts for more, since talk mostly goes on about that one.
//!
//! When all that is sure, a detail goes to its task at once as an instruction
//! in the speaker's words, and a tool is used at once; Haiku's reading of the
//! same words then adds nothing to it. Otherwise Jev's answer changes nothing
//! and Haiku's reading is used as it is. New work is always Haiku's to word, but
//! whether there is any is Jev's to say: when it is sure (see [`SURE_NEW`]) and
//! Haiku finds nothing in the words, Haiku is asked again with that settled.
//!
//! "Start listening" is not here: while Steer is paused no word leaves for
//! Jev, so it is heard by its own phrases alone (see [`crate::pause`]).

use crate::intent::{Change, List, Place, Tool};
use crate::worker::SMALL;
use crate::trace::{Act, Spot};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub(crate) const JEV_URL: &str = "https://api.typesafe.ai/v1/systemone";
pub(crate) const JEV_MODEL: &str = "jev-latest";

/// Below this confidence in the kind of speech, it is left to Haiku.
pub const MIN_KIND: f64 = 0.6;
/// From this confidence in the tool, the kind need only be the likeliest.
pub const PLAIN_TOOL: f64 = 0.9;
/// Below these weighed odds of what it is about, it is left to Haiku.
pub const MIN_TARGET: f64 = 0.7;
/// Below this probability that the person finished saying it, it waits.
pub const MIN_FINISHED: f64 = 0.5;
/// Below this probability that it asks for one thing only, it is left to Haiku,
/// which can read several out of it.
pub const MIN_SINGLE: f64 = 0.5;

/// From this confidence that it is new work, it is not taken for talk. Of 600
/// labelled turns, none that was something else reached it.
pub const SURE_NEW: f64 = 0.8;

/// From this probability two requests that Haiku put in one line are one piece
/// of work, and one of them is given up for the other.
pub const SAME: f64 = 0.65;

/// The odds each thing starts with, so that one Jev passed over can still be
/// what was named.
const FLOOR: f64 = 0.02;
/// How much a word said that only one thing holds multiplies its odds.
const WORD: f64 = 3.0;
/// How much being last added to multiplies a task's, when nothing was named.
const LATEST: f64 = 2.0;
/// The most ideas of the trace that are offered beside the list.
const IDEAS: usize = 25;

/// The kinds of speech, each with what it is and examples. Those of talk are
/// from turns labelled for this, where words to somebody else sounded most
/// like words to Steer.
fn kinds() -> Value {
    json!({
        "detail": {
            "what": "Said to the assistant: more about how to do something already on the list or in the outline: a detail, requirement, preference or correction.",
            "examples": ["for the dentist, it has to take my insurance", "only the ones from this week", "use the blue folder for that"],
        },
        "new": {
            "what": "Said to the assistant: new work that is not on the list yet. An idea in the outline that the person now wants done is new work too. So is asking for help with a problem, or to have something worked out, however vague it is and also when it is about the person's own day, plans or trouble and names nothing to do on the computer.",
            "examples": ["open my email", "can you help me figure that out, after I don't know where to start with this move", "help me with this", "what should I be doing right now"],
        },
        "tool": {
            "what": "Said to the assistant: a command about its own list, outline or listening, and not work to do on the computer.",
            "examples": ["skip that", "do the photos next", "take the canoe off the list", "what did you find for the hotel", "you can stop listening now"],
        },
        "talk": {
            "what": "Not for the assistant. Chatting, a story, a reaction, a remark about the past, or thinking aloud: an idea being weighed, or a wish or plan of their own that asks for nothing. Or words to someone else: when `said_just_before` speaks to a person by name, on a call, or to someone who just came in or is leaving, what follows is for them, even when it sounds like a correction, an instruction or an answer, and even when a task on the list is about something alike.",
            "examples": [
                "I'd love to paint the shed this summer, maybe blue",
                "what if the first page had a big photo",
                "get the oat milk not the almond one, after oh you're heading to the store now",
                "no put them in the other folder the red one by your elbow, after thanks for helping me with all this paper Lena",
                "hold off on the email for now, after hi Jo yeah I can hear you, while an email task is on the list",
                "man we took so many photos on that trip, while a photo task works",
            ],
        },
    })
}

/// Something Steer can do itself when it is asked to.
struct ToolSpec {
    id: &'static str,
    /// What Jev is told it is for.
    what: &'static str,
    /// The least confidence it is used on: more where a mistake costs more.
    sure: f64,
    /// What it comes to for what the words are about; none when it does not
    /// work on that, or Haiku is to read the words after all.
    does: fn(&About) -> Option<Change>,
}

/// What the words are about, as a tool works on it.
struct About<'a> {
    /// The task's id and state, when it is one.
    task: Option<(&'a str, &'a str)>,
    /// Its item in the trace, when it has one.
    item: Option<u32>,
}

impl About<'_> {
    fn open(&self) -> Option<String> {
        self.task.filter(|(_, state)| !matches!(*state, "done" | "skipped")).map(|t| t.0.to_string())
    }
    fn act(&self, act: Act) -> Option<Change> {
        Some(Change::Item { item: self.item?, act })
    }
}

/// Every tool Jev can choose. A tool is added by a line here, and by what its
/// change does in `session.rs` when no change there does it yet.
const TOOLS: &[ToolSpec] = &[
    ToolSpec { id: "stop_listening", what: "The assistant itself is to stop listening to the person, for now or for good. Not muting a microphone or a call, and not stopping work or music.", sure: 0.8, does: |_| Some(Change::Tool { tool: Tool::StopListening }) },
    ToolSpec { id: "show_outline", what: "Show the outline or trace of what is being talked about on the screen.", sure: 0.7, does: |_| Some(Change::Tool { tool: Tool::ShowTrace }) },
    ToolSpec { id: "hide_outline", what: "Hide or close the outline or trace.", sure: 0.7, does: |_| Some(Change::Tool { tool: Tool::HideTrace }) },
    ToolSpec { id: "clear_finished", what: "Clear everything that is finished off the list or outline.", sure: 0.7, does: |_| Some(Change::Tool { tool: Tool::Tidy }) },
    ToolSpec { id: "tell", what: "Say how one thing on the list stands, or what was found for it.", sure: 0.7, does: |a| Some(Change::Tell { task: a.task?.0.into() }) },
    ToolSpec {
        id: "remove",
        what: "Take one thing off the list or outline for good: remove, delete, skip, cancel, drop or forget it.",
        sure: 0.8,
        does: |a| a.open().map(|task| Change::Skip { task }).or_else(|| a.act(Act::Remove)),
    },
    ToolSpec { id: "hold", what: "Set one thing aside for now and keep it on the list, to be gone on with later.", sure: 0.8, does: |a| if a.task.is_some() { a.open()?; a.act(Act::Stop) } else { a.act(Act::Stop) } },
    ToolSpec {
        id: "work_on",
        what: "Work on one thing of the list now, switch to it, or go on with one that was set aside.",
        sure: 0.7,
        does: |a| a.open().map(|task| Change::GoTo { task }),
    },
    ToolSpec { id: "do_next", what: "Do one thing of the list next, right after what is being worked on.", sure: 0.7, does: |a| Some(Change::Move { task: a.open()?, to: Place::Next }) },
    ToolSpec { id: "do_first", what: "Put one thing at the top of the list.", sure: 0.7, does: |a| Some(Change::Move { task: a.open()?, to: Place::First }) },
    ToolSpec { id: "do_last", what: "Put one thing at the end of the list, to be done after all the others.", sure: 0.7, does: |a| Some(Change::Move { task: a.open()?, to: Place::Last }) },
];

/// What Jev places words against, beside the list itself.
#[derive(Debug, Clone, Default)]
pub struct Scene {
    /// The task last made or added to.
    pub latest: Option<String>,
    /// The trace's ideas and requests, those with a task and those without.
    pub spots: Vec<Spot>,
}

/// The task last made or added to, shared by who changes the list and who asks Jev.
pub type Latest = Arc<Mutex<Option<u32>>>;

/// One thing the words may be about.
#[derive(Debug, Clone, PartialEq)]
struct Candidate {
    /// `t<N>` for task number N, `i<N>` for the trace's item N.
    key: String,
    says: String,
    /// The words that name it.
    words: HashSet<String>,
}

/// The words of `text` that can name a thing, without their endings.
fn naming(text: &str) -> HashSet<String> {
    // What is said to the assistant about any of them names none of them.
    const COMMANDS: [&str; 34] = [
        "task", "list", "skip", "remove", "delete", "drop", "cancel", "stop", "start", "next", "first", "last", "now", "later", "one", "thing", "open", "find", "make", "get", "want", "need", "can", "you", "about", "also", "all", "not", "back", "was", "are", "has", "have", "should",
    ];
    let words = text.to_lowercase();
    let words = words.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 2 || w.chars().all(|c| c.is_numeric()) && !w.is_empty());
    words.filter(|w| !SMALL.contains(w) && !COMMANDS.contains(w)).map(crate::trace::stem).collect()
}

fn candidates(stretch: &str, list: &List, scene: &Scene) -> Vec<Candidate> {
    let mut all: Vec<Candidate> = vec![];
    for (i, t) in list.tasks.iter().enumerate() {
        let spot = scene.spots.iter().find(|s| s.task.is_some_and(|n| n.to_string() == t.id));
        let under = spot.map(|s| format!("{} {} {}", s.topic, s.text, s.notes.join(" "))).unwrap_or_default();
        let noted = spot.filter(|s| !s.notes.is_empty()).map(|s| format!(" ({})", s.notes.join("; "))).unwrap_or_default();
        all.push(Candidate { key: format!("t{}", i + 1), says: format!("Task number {} ({}): {}{noted}", i + 1, t.state, t.title), words: naming(&format!("{} {} {under}", t.title, t.instructions.join(" "))) });
    }
    let said = naming(stretch);
    let mut ideas: Vec<(bool, u32, Candidate)> = scene
        .spots
        .iter()
        .filter(|s| s.task.is_none())
        .map(|s| {
            let place = if s.topic.is_empty() { "Topic of the outline".to_string() } else { format!("Idea in the outline under \"{}\"", s.topic) };
            let c = Candidate { key: format!("i{}", s.item), says: format!("{place}: {}", s.text), words: naming(&format!("{} {}", s.text, s.notes.join(" "))) };
            (c.words.is_disjoint(&said), s.item, c)
        })
        .collect();
    // Those that were named come first, then the newest.
    ideas.sort_by_key(|(unnamed, item, _)| (*unnamed, std::cmp::Reverse(*item)));
    all.extend(ideas.into_iter().take(IDEAS).map(|(_, _, c)| c));
    all
}

/// Jev's odds of what the words are about, weighed by what was said. The best
/// first; they add up to one, with `none` among them.
///
/// A word counts by how few things hold it: one that names a single thing
/// counts whole, one that three hold a third for each.
fn weigh(odds: &Map<String, Value>, stretch: &str, all: &[Candidate], latest: Option<&str>, current: Option<&str>) -> Vec<(String, f64)> {
    let said = naming(stretch);
    let holding = |w: &String| all.iter().filter(|c| c.words.contains(w)).count() as f64;
    let named: Vec<f64> = all.iter().map(|c| c.words.intersection(&said).map(|w| 1.0 / holding(w)).sum()).collect();
    let any = named.iter().any(|n| *n > 0.0);
    let odd = |k: &str| odds.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let mut out: Vec<(String, f64)> = all
        .iter()
        .zip(&named)
        .map(|(c, n)| {
            // "This" and "it" are the task in hand.
            let own = odd(&c.key) + if current == Some(&c.key) { odd("current") } else { 0.0 };
            let by_words = WORD.powf(n.min(2.0));
            let by_place = if !any && latest == Some(&c.key) { LATEST } else { 1.0 };
            (c.key.clone(), (own + FLOOR) * by_words * by_place)
        })
        .collect();
    out.push(("none".into(), odd("none") + FLOOR));
    let sum: f64 = out.iter().map(|o| o.1).sum();
    out.iter_mut().for_each(|o| o.1 /= sum);
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}

/// Jev's answers about one stretch, with what it is about already weighed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Linking {
    pub kind: Option<(String, f64)>,
    /// `t<N>` for task number N, `i<N>` for an item of the trace, or `none`.
    pub target: Option<(String, f64)>,
    pub tool: Option<(String, f64)>,
    pub finished: f64,
    pub single: f64,
    pub ms: u128,
}

/// The number of a task on the list, as it is shown.
fn number(list: &List, id: Option<&String>) -> Option<usize> {
    list.tasks.iter().position(|t| Some(&t.id) == id).map(|i| i + 1)
}

/// The state Jev reads: the words before the stretch, the stretch, and the
/// list numbered as on screen with each task's state and instructions.
fn state(stretch: &str, before: &str, list: &List, scene: &Scene) -> Value {
    let named = |n: usize| json!({ "number": n, "title": list.tasks[n - 1].title });
    json!({
        "what_this_is": "A person sits at a computer while an assistant works through their task list, and talks freely. The assistant also keeps an outline of what they talk about. Another model flagged a stretch of their speech that may be for the assistant.",
        "said_just_before": before,
        "stretch": stretch,
        "tasks": list.tasks.iter().enumerate().map(|(i, t)| {
            let mut o = json!({ "number": i + 1, "title": t.title, "state": t.state });
            if !t.instructions.is_empty() { o["instructions"] = t.instructions.clone().into(); }
            o
        }).collect::<Vec<_>>(),
        "task_last_added_to": number(list, scene.latest.as_ref()).map(named),
        "task_being_worked_on_now": number(list, list.current.as_ref()).map(named),
        "tasks_being_worked_on_now": list.working.iter().filter_map(|id| number(list, Some(id))).map(named).collect::<Vec<_>>(),
    })
}

fn questions(all: &[Candidate]) -> Value {
    let mut target = Map::new();
    target.insert("current".into(), "The task being worked on now, when the stretch says \"this\", \"that\" or \"it\" and means the current one.".into());
    target.extend(all.iter().map(|c| (c.key.clone(), c.says.clone().into())));
    target.insert("none".into(), "None of them: the stretch is about something else, or about the assistant itself.".into());
    let mut tools: Map<String, Value> = TOOLS.iter().map(|t| (t.id.into(), t.what.into())).collect();
    tools.insert("none".into(), "None of these: it asks for something else, for work on the computer, or for nothing.".into());
    json!({
        "kind": { "type": "choice", "instructions": "What is the stretch, read with the words said just before it?", "criteria": kinds() },
        "target": {
            "type": "choice",
            "instructions": "What does the stretch belong with? Match it by what the thing is for, not only by shared words: \"it has to take my insurance\" is about finding a dentist. When it names nothing and simply goes on, it most likely belongs with `task_last_added_to`. Answer none when it is about new work or about none of them.",
            "criteria": target,
        },
        "tool": { "type": "choice", "instructions": "If the stretch is a command to the assistant about its own list, outline or listening, which one is it?", "criteria": tools },
        "finished": {
            "type": "noul",
            "instructions": "Has the person finished saying what they want in the stretch? Answer no when it stops in the middle, such as \"for the dentist\" or \"make sure it\".",
        },
        "single": {
            "type": "noul",
            "instructions": "Is everything in the stretch one single request? Answer no when it asks for two different things, such as \"skip the dentist and open my email\".",
        },
    })
}

fn read_answers(v: &Value, stretch: &str, all: &[Candidate], latest: Option<&str>, current: Option<&str>) -> Linking {
    let choice = |k: &str| v[k]["choice"].as_str().map(|c| (c.to_string(), v[k]["confidence"].as_f64().unwrap_or(0.0)));
    let noul = |k: &str| v[k]["noul"].as_f64().unwrap_or(0.0);
    let target = v["target"]["probabilities"].as_object().and_then(|o| weigh(o, stretch, all, latest, current).into_iter().next());
    Linking { kind: choice("kind"), target, tool: choice("tool"), finished: noul("finished"), single: noul("single"), ms: 0 }
}

impl Linking {
    /// Whether Jev is sure that this asks for new work, and that it was said to the end.
    pub fn new_work(&self) -> bool {
        self.kind.as_ref().is_some_and(|(k, sure)| k == "new" && *sure >= SURE_NEW) && self.finished >= MIN_FINISHED
    }
}

/// What Jev is sure enough of to be done at once: a detail for a task still to
/// be done, or a tool. Nothing when Haiku is to read the words.
pub fn placed(l: &Linking, stretch: &str, list: &List, scene: &Scene) -> Option<Change> {
    let (kind, k) = l.kind.as_ref()?;
    // A tool chosen without a doubt says itself that the words are a command.
    let certain = l.tool.as_ref().is_some_and(|t| t.0 != "none" && t.1 >= PLAIN_TOOL);
    let plain = kind == "tool" && certain;
    if (*k < MIN_KIND && !plain) || l.finished < MIN_FINISHED {
        return None;
    }
    let target = l.target.as_ref().filter(|t| t.1 >= MIN_TARGET).map(|t| t.0.as_str());
    let task = target.and_then(|t| list.tasks.get(t.strip_prefix('t')?.parse::<usize>().ok()?.checked_sub(1)?));
    match kind.as_str() {
        // A detail that is certainly also a command is Haiku's to tell apart.
        "detail" if !certain => task.filter(|t| matches!(t.state.as_str(), "waiting" | "working" | "stopped")).map(|t| Change::Instruct { task: t.id.clone(), text: stretch.into() }),
        "tool" if l.single >= MIN_SINGLE => {
            let (tool, sure) = l.tool.as_ref()?;
            let tool = TOOLS.iter().find(|t| t.id == tool && *sure >= t.sure)?;
            let item = match task {
                Some(t) => scene.spots.iter().find(|s| s.task.is_some_and(|n| n.to_string() == t.id)).map(|s| s.item),
                None => target.and_then(|t| t.strip_prefix('i')?.parse().ok()),
            };
            (tool.does)(&About { task: task.map(|t| (t.id.as_str(), t.state.as_str())), item })
        }
        _ => None,
    }
}

/// Reads the scene anew for each stretch.
pub type Scenes = Arc<dyn Fn() -> Scene + Send + Sync>;

/// Asks Jev to link stretches, keeping its connection open between them.
pub struct Linker {
    key: String,
    scenes: Option<Scenes>,
    http: ureq::Agent,
}

impl Linker {
    pub fn new(key: String) -> Result<Self, String> {
        if key.is_empty() {
            return Err("No Jev key. Add one in Steer's settings.".into());
        }
        Ok(Linker { key, scenes: None, http: ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(3)).build() })
    }

    pub fn from_settings() -> Result<Self, String> {
        Self::new(crate::keys::jev_key())
    }

    /// Has each stretch placed against the trace too, and the task last added to.
    pub fn seeing(mut self, scenes: Scenes) -> Self {
        self.scenes = Some(scenes);
        self
    }

    /// What to do at once about a stretch, if Jev is sure, and what it answered.
    pub fn link(&self, stretch: &str, before: &str, list: &List) -> Result<(Option<Change>, Linking), String> {
        let scene = self.scenes.as_ref().map(|s| s()).unwrap_or_default();
        let l = self.ask(stretch, before, list, &scene)?;
        Ok((placed(&l, stretch, list, &scene), l))
    }

    pub fn ask(&self, stretch: &str, before: &str, list: &List, scene: &Scene) -> Result<Linking, String> {
        let t0 = Instant::now();
        let all = candidates(stretch, list, scene);
        let body = json!({ "model": JEV_MODEL, "state": state(stretch, before, list, scene), "questions": questions(&all) });
        let v = self.post(body)?;
        let key = |id: Option<&String>| number(list, id).map(|n| format!("t{n}"));
        let (latest, current) = (key(scene.latest.as_ref()), key(list.current.as_ref()));
        Ok(Linking { ms: t0.elapsed().as_millis(), ..read_answers(&v["answers"], stretch, &all, latest.as_deref(), current.as_deref()) })
    }

    /// How likely it is that two requests are parts of one, which was heard in
    /// pieces or said again.
    pub fn same(&self, topic: &str, first: &str, later: &str) -> Result<f64, String> {
        let question = json!({
            "type": "noul",
            "instructions": {
                "question": "Would carrying out both `first` and `later` make or do one and the same thing twice?",
                "background": "A person asked their computer assistant for things out loud, and both requests were noted under the heading `topic`. A long request is sometimes heard in pieces. Then `later` is only the rest of `first`: it names the same kind of result again, often repeats a part of it, and adds details that `first` lacks. Details that only one of them has do not make them two things.",
                "yes": ["Make a birthday card for Ana with a cat in a garden, and balloons above | Make a card with balloons above that fits an A5 page and print it", "Find a hotel in Rome | Find a hotel near the station with breakfast"],
                "no": ["Write to Ana about the garden | Write to Tom about the garden", "Make a card with a cat | Make a card with a dog", "Write the report | Mail the report to Tom", "Make a photo album | Show the photo album"],
            },
        });
        let v = self.post(json!({ "model": JEV_MODEL, "state": { "topic": topic, "first": first, "later": later }, "questions": { "same": question } }))?;
        v["answers"]["same"]["noul"].as_f64().ok_or("Jev gave no answer.".into())
    }

    fn post(&self, body: Value) -> Result<Value, String> {
        match self.http.post(JEV_URL).set("content-type", "application/json").set("authorization", &format!("Bearer {}", self.key)).send_json(body) {
            Ok(res) => res.into_json().map_err(|e| format!("Jev's answer could not be read: {e}")),
            Err(ureq::Error::Status(code, res)) => {
                let text: String = res.into_string().unwrap_or_default().chars().take(200).collect();
                Err(format!("Jev answered {code}: {text}"))
            }
            Err(e) => Err(format!("Jev could not be reached: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intent::Task;

    fn list() -> List {
        let t = |id: &str, title: &str, state: &str| Task { id: id.into(), title: title.into(), state: state.into(), add: None, instructions: vec![], note: String::new() };
        List { tasks: vec![t("1", "Archive newsletters", "working"), t("2", "Find a dentist", "waiting"), t("3", "Back up photos", "done")], current: Some("1".into()), working: vec!["1".into()] }
    }

    fn scene() -> Scene {
        let s = |item, task, text: &str, notes: &[&str]| Spot { item, task, topic: "Errands".into(), text: text.into(), notes: notes.iter().map(|n| n.to_string()).collect() };
        Scene { latest: Some("2".into()), spots: vec![s(7, Some(2), "Find a dentist", &["Needs: Takes my insurance"]), s(8, None, "Bring a canoe", &[]), s(9, Some(3), "Back up photos", &[])] }
    }

    fn l(kind: &str, target: &str, tool: &str, sure: f64) -> Linking {
        Linking { kind: Some((kind.into(), sure)), target: Some((target.into(), sure)), tool: Some((tool.into(), sure)), finished: 0.9, single: 0.9, ms: 0 }
    }

    /// Asks the real Jev: `cargo test --lib one_request_in -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn one_request_in_two_parts_is_told_from_two_that_are_alike() {
        let jev = Linker::from_settings().unwrap();
        let mut wrong = 0;
        for (want, topic, a, b) in [
            (true, "Underwater scene", "Generate a picture of an underwater scene with a coral reef, a tropical fish and a big sea turtle in the foreground, and a sunken pirate ship in the background, feeling inviting but also a nice big background", "Generate a picture of an old pirate ship in the background that feels inviting, as a big background spanning two monitors, either one ultra-widescreen image or two images; that have been um attached together in the middle; needs to be um added as the desktop on my on my computer here"),
            (true, "Desktop", "Close all open windows to get back to the desktop", "Close all open windows and show the desktop"),
            (true, "Dentist", "Find a dentist near downtown", "Find a dentist that takes Delta Dental and is open on Saturdays"),
            (true, "Merge requests", "Write a summary of the merge requests", "Write a one-page summary of the merge requests in a Word document"),
            (true, "Dinner", "Book a table for Friday", "Book a table for four people at seven at the Italian place"),
            (false, "Invoice", "Reply to Dana about the invoice", "Reply to Omar about the invoice"),
            (false, "Pictures", "Generate a picture of a lighthouse", "Generate a picture of a red fox"),
            (false, "Appointments", "Find a dentist near downtown", "Find a plumber near downtown"),
            (false, "Email", "Open my email", "Reply to the last email from Dana"),
            (false, "Weekend", "Find a campsite for the weekend", "Rent a canoe for the weekend"),
            (false, "Release", "Write the release notes", "Send the release notes to the team"),
            (false, "Boston trip", "Book a flight to Boston on Monday", "Book a flight back from Boston on Friday"),
            (false, "Wallpapers", "Make a wallpaper with a coral reef", "Make a phone background with a mountain lake"),
            (false, "CodeForge", "Summarize the CodeForge merges", "Open the CodeForge merge summary"),
            (true, "Birthday video", "Make a short video of Nora's birthday photos with music and a title at the start", "Make a video with a title at the start that is under a minute and loud enough for the living room; and then put it on the desktop"),
            (true, "Budget", "Make a spreadsheet of the household costs by month", "Make a sheet with a chart of the costs and a total at the bottom"),
            (false, "Birthday", "Make a video of the birthday photos", "Make an invitation for the birthday party"),
            (false, "Logo", "Make a logo with a fox", "Make a second logo with a fox in blue to compare"),
        ] {
            let p = jev.same(topic, a, b).unwrap();
            wrong += usize::from((p >= SAME) != want);
            println!("{p:.2} {} {a:.60} | {b:.60}", if want { "one" } else { "two" });
        }
        assert_eq!(wrong, 0);
    }

    fn does(l: &Linking) -> Option<Change> {
        placed(l, "the words", &list(), &scene())
    }

    #[test]
    fn a_sure_finished_detail_goes_to_its_task() {
        assert_eq!(does(&l("detail", "t2", "none", 0.9)), Some(Change::Instruct { task: "2".into(), text: "the words".into() }));
        assert_eq!(does(&l("detail", "t2", "none", 0.5)), None, "unsure");
        assert_eq!(does(&Linking { finished: 0.2, ..l("detail", "t2", "none", 0.9) }), None, "unfinished");
        assert_eq!(does(&l("detail", "t9", "none", 0.9)), None);
        assert_eq!(does(&l("detail", "t3", "none", 0.9)), None, "finished work takes no more instructions");
        assert_eq!(does(&l("detail", "i8", "none", 0.9)), None, "the trace's own reading notes it");
        assert_eq!(does(&l("new", "none", "none", 0.9)), None);
        assert_eq!(does(&l("detail", "t2", "remove", 0.95)), None, "a detail and a command at once");
    }

    #[test]
    fn new_work_is_settled_only_when_jev_is_sure_and_it_was_said_to_the_end() {
        assert!(l("new", "none", "none", 0.9).new_work());
        assert!(!l("new", "none", "none", 0.6).new_work() && !l("talk", "none", "none", 0.9).new_work());
        assert!(!Linking { finished: 0.2, ..l("new", "none", "none", 0.9) }.new_work());
    }

    #[test]
    fn a_tool_is_used_on_what_the_words_are_about() {
        assert_eq!(does(&l("tool", "none", "stop_listening", 0.9)), Some(Change::Tool { tool: Tool::StopListening }));
        assert_eq!(does(&l("tool", "t2", "remove", 0.9)), Some(Change::Skip { task: "2".into() }));
        assert_eq!(does(&l("tool", "i8", "remove", 0.9)), Some(Change::Item { item: 8, act: Act::Remove }));
        assert_eq!(does(&l("tool", "t3", "remove", 0.9)), Some(Change::Item { item: 9, act: Act::Remove }), "a finished one is taken off the trace");
        assert_eq!(does(&l("tool", "t2", "hold", 0.9)), Some(Change::Item { item: 7, act: Act::Stop }));
        assert_eq!(does(&l("tool", "t2", "do_next", 0.9)), Some(Change::Move { task: "2".into(), to: Place::Next }));
        assert_eq!(does(&l("tool", "t3", "tell", 0.9)), Some(Change::Tell { task: "3".into() }));
        assert_eq!(does(&l("tool", "i8", "work_on", 0.9)), None, "an idea to be done is new work, which Haiku words");
        assert_eq!(does(&l("tool", "none", "remove", 0.9)), None, "nothing to remove");
        assert_eq!(does(&l("tool", "t2", "remove", 0.75)), None, "removing takes more certainty than the rest");
        assert_eq!(does(&Linking { single: 0.2, ..l("tool", "t2", "remove", 0.9) }), None, "two requests are Haiku's to tell apart");
        assert_eq!(does(&l("talk", "t2", "remove", 0.9)), None);
    }

    fn best(stretch: &str, odds: Value, latest: Option<&str>) -> (String, f64) {
        weigh(odds.as_object().unwrap(), stretch, &candidates(stretch, &list(), &scene()), latest, Some("t1")).remove(0)
    }

    #[test]
    fn words_that_are_in_an_item_make_it_likelier() {
        let even = json!({ "t1": 0.3, "t2": 0.3, "i8": 0.2, "none": 0.2 });
        assert_eq!(best("the canoe should be red", even.clone(), None).0, "i8");
        assert_eq!(best("it is the insurance that matters", even.clone(), None).0, "t2", "a word noted under it in the trace");
        // Named or not, Jev's own certainty is not overturned by one word.
        assert_eq!(best("the canoe should be red", json!({ "t1": 0.95, "i8": 0.02 }), None).0, "t1");
    }

    #[test]
    fn what_names_nothing_goes_on_about_the_task_last_added_to() {
        let even = json!({ "t1": 0.4, "t2": 0.4, "none": 0.2 });
        assert_eq!(best("only the ones from this week", even.clone(), Some("t2")).0, "t2");
        assert_eq!(best("only the newsletters from this week", even, Some("t2")).0, "t1", "unless it names another");
    }

    #[test]
    fn the_task_in_hand_has_the_odds_of_this_and_it() {
        let (key, p) = best("make it shorter", json!({ "current": 0.5, "t1": 0.4, "none": 0.1 }), None);
        assert!(key == "t1" && p > 0.75, "{key} {p}");
    }
}
