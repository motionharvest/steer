//! Haiku reads each stretch Jev flags and says exactly what it asks.
//!
//! Jev only finds where a request sits in the running transcript (see
//! [`crate::flag`]). For each flag, Haiku is shown the stretch, the words just
//! before and after it, and the task list, and it answers with the list
//! changes the stretch asks for: add, skip, go to, move, instruct or rename.
//! A stretch that turns out to be talk gives no change.
//!
//! A stretch is read once it settles (see [`SETTLE`]). A flag that grows, or
//! a new flag that starts within [`JOIN_GAP`] words of the last, extends the
//! same stretch, so a sentence Velma splits in two is read as one. Haiku
//! always answers for the whole stretch, and [`reconcile`] works out what is
//! new: the stretch's tasks belong to one add, and more or better titles go
//! out as a retitle of that add, so nothing is made twice.
//!
//! When the stretch announces something not yet said, such as "add three
//! tasks" before the three are named, or the words after it show the
//! sentence still going, Haiku answers that it is unfinished and nothing
//! changes. [`Follow::heard`] then reads it again, run on to the end of the
//! utterance, until it is finished or [`FOLLOW_WORDS`] more words have passed.

use crate::flag::Flag;
use crate::haiku::Haiku;
use crate::link::{self, Linker};
use crate::intent::{Change, List, Place, Task};
use crate::worker::{says_more, SMALL};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long Haiku may take before a reading counts as failed.
pub const LIMIT: Duration = Duration::from_secs(10);
/// After this long without a new utterance, new words start a stretch of their
/// own, so a fresh thought is never read as the end of an old one. Words that do
/// belong to an old request still reach its task, as an amend.
pub const QUIET: Duration = Duration::from_secs(5);

/// How many times a reading is asked when Haiku fails to answer.
pub const TRIES: usize = 2;
/// Words of context given on each side of the stretch.
pub const CONTEXT_WORDS: usize = 40;
/// Words shown of what was heard after the stretch.
pub const AFTER_WORDS: usize = 15;
/// An unfinished stretch is given up after this many more words.
pub const FOLLOW_WORDS: usize = 25;

const PROMPT: &str = r#"You work inside Steer, a computer-use agent that works through a task list for a person sitting at the computer. The person talks freely while it works, and another model has flagged a stretch of their speech that may be a request. You decide exactly what the stretch asks Steer to do to the task list.

You get JSON: "tasks", the list numbered as on screen, newest last unless the person moved them, with each task's state, any instructions it already has, "needs", what a held task is waiting for the person to say, and "note", what a done task found or changed, which the person has just been told; "working_now", the number of the task being worked on, if any; "working", the numbers of every task being worked on, since several can be worked at once ("working_now" is the most recently started of them); "before", the words said just before the stretch, whose own requests are already on the list; "stretch", the flagged words, which may end with some ordinary talk; and "after", the words heard right after it so far.

Some questions carry more, only when they need it: "memory", the things in play on the computer, most recent first (windows on screen, apps, web pages, files, and tasks with what they opened); "remembered", what the person has taught Steer, each with its number; and "steer_asked", a question Steer has just asked the person.

Reply with only JSON: {"changes": [...], "unfinished": false}. Each change is one of:
{"do": "add", "titles": ["..."]}: new work that is not on the list. One title per separate piece of work, in the order spoken, short and imperative, keeping every detail the speaker gave: names, places, dates, times and reasons.
{"do": "start", "topic": N, "title": "..."}: the person asks to start on, work on, get going with or do a whole topic in "topics", by the topic's own name, never by one thing it holds. "topic" is its number and "title" the request in short. Everything the topic holds is started, so add nothing for it.
{"do": "amend", "task": N, "title": "..."}: the stretch is more of a request that is already a task, whatever that task's state. "title" is that task's whole request as it now stands, the old details and the new ones together, short and imperative. Not for a stretch that says "rename" or "call it", which is a rename.
{"do": "skip", "task": N}: drop a task from the list.
{"do": "go_to", "task": N}: work on that task now.
{"do": "move", "task": N, "to": "top" | "next" | "bottom"}: change a task's place in the order. "top" is the very top of the list, above the task being worked on, for "put the backup first", "do the photos first" or "move it to the top". "next" is right after the task being worked on, for "do the photos next" or "after this one". "bottom" is the end of the list, for "leave the dentist for last".
{"do": "instruct", "task": N, "text": "..."}: guidance about how to do a task already on the list. "text" is the guidance in the speaker's words.
{"do": "rename", "task": N, "title": "..."}: the speaker says what a task should be called, or corrects its title. "title" is the new name as the speaker gives it, with nothing kept from the old title, and a rename is never also an instruct.
{"do": "ask", "text": "..."}: Steer asks the person one short question, ending with a question mark, when it cannot tell which thing they mean.
{"do": "remember", "about": "...", "text": "...", "task": N}: something to keep for later: how the person uses their computer, how they like a thing done, or which thing they meant. "about" is the thing it concerns, in the person's plain words and as few as possible, such as "notes", "calculator" or "budget spreadsheet". "text" is what to keep, one short sentence that makes sense on its own and names the thing. "task" is the task it corrects, left out when it corrects none.
{"do": "forget", "record": N}: drop the piece with that number in "remembered".
{"do": "recall", "about": "..."}: say what Steer remembers about a thing, or "" for everything.

Rules:
- People often say one request over several sentences, with pauses, restarts and corrections. So before you add, ask whether the stretch is more of a request in "before" that is already a task, most often the newest one. It is when the stretch is the rest of its sentence ("from my music folder" after "play the jazz record"), corrects it ("no, the twenty fifth"), says the same request again more fully ("I want a reminder on Friday at nine to call Sam" after "set a reminder"), or gives what a held task "needs". Then amend that task, and never add another. Amend only that task, never one the stretch is not about. Do this for a done, held or stuck task too: amending it has it worked again.
- When the person wants a task that is already done to come out different ("go back to the flight, it should have an aisle seat too", "the poster needs to be bigger", "make that one in blue"), instruct that task with what should be different: it is worked again, with all it had. This holds however long ago it was done, and also when they name only its thing. A remark about finished work that asks for no change ("that flight was cheap", "the poster looks nice", "it's near the station") is {"changes": []}.
- A separate thing to do is an add, even when it follows from the last task, such as "now write a poem in it" after "open a text editor". Put what "it" or "there" means into the title, from "before" and the list.
- Skip is only about the list, such as "skip that", "never mind" or "forget the photos". Words that ask for something to happen on the computer are work, even right after a task that is stuck or done: "you can close it" after "play the jazz record" is an add, "Close the music player", and never a skip.
- Tasks are numbered as on screen. "this", "that" or "it" with no task named means the task being worked on now, so a stretch such as "skip that" or "drop this" on its own is a whole request about that task. Positions such as "the second one" count from the top.
- Guidance that narrows or changes a task already on the list is instruct, not add. That includes a requirement or preference said as a plain statement, such as "for the dentist, it has to take my insurance" or "the photos should be in order". Work not on the list is add.
- The stretch may run across a pause in the middle of a sentence. Read it, with "before", as the speech it is. Never make a task out of only part of a sentence.
- The cut between "stretch" and "after" can fall too early, in the middle of a sentence. When the stretch's last sentence runs on into "after", read those words as part of it: "check the weather" with "for Saturday, and I told her" after it is "Check the weather for Saturday". What follows in "after" is read on its own later, so make no change for it here.
- When the stretch announces work it has not said yet, such as "add three tasks" before all three are named, or "set an alarm for" with no time, reply {"changes": [], "unfinished": true}. The same holds when its last words break off, such as "check the weather for". When it announces several tasks and has named only some so far, add the ones named. Do not guess the missing words and never take them from the task list. When "last" is true, nothing more of the stretch is coming, so never reply unfinished.
- Anything to do with an app, a window, a file or a page is work, such as "go to Friday in my calendar" or "scroll down a bit".
- The work in an add comes only from the words of the stretch. Never add a task's title from the list.
- Make changes only for what the stretch itself says. "before" is there to make sense of the stretch; a request in "before" is already on the list, and an instruction a task already has is never given again.
- Asking to rename a task, or to call it something, is always rename, never instruct or amend.
- "topics" are the lists the person has been talking through, each with what it "holds". "Start working on the garden", "let's get going on the slides" or "do everything on the garden list", when that names a topic, is one start with its number, never an add named after it: the person wants what the list holds done. The name may be spelled a little differently, and it may be the thing the topic is plainly about. A start needs the topic's own name in the words. When the words name one thing the topic holds, such as "go ahead and plant the roses" when Garden holds "Plant roses", that one thing is an add, and the topic is not started. When no topic fits, it is an add. Talking about a topic, or saying it could be started some day, starts nothing.
- Speech is written down by ear, so the name of an app or a window may come out as another word that sounds like it: "close fire box" when "memory" holds Firefox is {"do": "add", "titles": ["Close Firefox"]}. Use the name in "memory" when one sounds nearly the same and can take that action. When none does, add the task with the name as it was heard: a plain request is never left out for an odd name.
- More things for the same action are more work, never a wider title: "or the paint app or the maps" just after "Close the Calculator window" was put on the list is {"do": "add", "titles": ["Close the paint app", "Close the maps"]}. Never amend or instruct a task so that it does its action to several things.
- Something to leave as it is ("keep the calendar open", "leave the music on", "don't close the editor") asks for no work, so it is never an add of its own. When a task on the list could touch it, such as "close everything else", instruct that task with it; otherwise it is {"changes": []}.
- When "memory" is given, "it", "that", "this one" or "the other one" in a request for work on the computer, such as close, open, show, save or type into, means a thing in "memory": the most recent one that can take that action. That request is one add, with the thing's name in its title and never "it": "close it now" or "you can close it" just after the calculator was opened is only {"do": "add", "titles": ["Close the Calculator window"]}. It is never also a go_to, skip or instruct of the task that opened the thing, even when that task is done. "skip it" or "drop that" about the list are still list changes.
- When two or more things in "memory" fit equally well and nothing said picks one, do not guess: reply only {"do": "ask", "text": "..."}, as short as possible, such as "Which window should I close?". Never ask when one thing fits clearly. Never ask while the words may still be going on, such as "forget what I told you" with no "last": reply unfinished instead, since the rest may name the thing.
- When the stretch answers "steer_asked", make the change the words before it asked for, with the answer filled in.
- When the person tells Steer how they use their computer or how they like a thing done ("my notes are in Obsidian", "always open the calculator in advanced mode"), add a remember. Such a teaching asks for no work now, so it is only a remember: never add a task for it.
- When the person corrects how a task on the list is being done, or which thing they meant, make the change for the task as always (instruct or amend) and always also a remember with that task's number, so the correction is kept: "no, not that one, the one from March" while "Open my budget spreadsheet" is task 1 is {"do": "amend", "task": 1, "title": "Open my budget spreadsheet from March"} and {"do": "remember", "about": "budget spreadsheet", "text": "The budget spreadsheet Aaron means is the one from March.", "task": 1}.
- "what do you know" or "what have you learned about the calculator" is a recall. "forget that" or "that's wrong now" about a piece in "remembered" is a forget of that piece's number only, never of pieces about other things, and a remember of the new piece when one is said.
- An idea the person has only talked about becomes a request once they ask for it, such as "go ahead and reserve that canoe" or "build me that". Its title names the thing, found in "before" when they only say "that".
- "Go ahead", "go for it" or "do it" said on its own tells Steer to start what the person was just talking about, so here the work comes from "before". When that is an idea no task on the list holds, however loosely it was weighed, add it with what they said of it: "go ahead" after "maybe we could paint the fence, green I think" is {"do": "add", "titles": ["Paint the fence green"]}. When it is a request already on the list, that task starts by itself, so reply {"changes": []}: never add it again and never instruct it.
- A question whose answer Steer can find out is a request, though it names no app and tells nobody to do anything. It may be about the person's own messages, mail, calendar or files, about what a done task found, or a fact: "did the plumber write back", "am I free on Friday", "how much is a train to Boston". It is one add, whose title says what to find out: "Check whether the plumber wrote back". Put in who or what "he", "she", "it" or "that" means, and the place to look, from the tasks, their "note" and "before". It is an add of its own even when it follows up on a done task, or when a "note" seems to answer it: never an amend, an instruct or {"changes": []}.
- These questions are talk: how Steer's own work is going ("is it done yet"), one put to somebody else in the room, one that only remarks or wonders ("isn't that lovely", "why is he like that"), and one that weighs an idea ("should we paint it green").
- When the stretch is not a request to Steer after all (chatting, a story, a reaction, thinking aloud, words to someone else in the room), reply {"changes": []}.
- Brainstorming is thinking aloud, and it starts no work: an idea being weighed ("maybe", "or", "what if", "we could", "I'm not sure yet"), a wish or a plan of the person's own ("I'd love to build a birdhouse", "I might write a new ending"), or a detail of one ("with a green roof") is {"changes": []}, even when it opens with a verb, such as "Add some music there, maybe, I'm not sure yet". It is a request only when it asks Steer to act now: "find me plans for a birdhouse", "could you maybe open the calendar", "I'd love it if you played some jazz", or says "I want to" about a thing done on the computer, even a vague one: "I want to set a reminder", "I want to set a calendar". When "before" shows such ideas and the stretch changes one of them ("forget the green roof, plain wood would look better"), it is still talk.

Answer at once: do not think first, and write the JSON straight away."#;

/// What a question says when Jev is sure that its stretch asks for new work.
/// It goes with that question alone: as a rule for all of them it would have
/// ideas that are only being weighed taken for requests.
const SETTLED: &str = r#"It is already settled that the stretch asks Steer for new work, so do not judge that again: word it as an add. Asking for help, or to have something worked out, is such work, however vague it is and also when it is about the person's own day, plans or trouble. The title says what is to be worked out, in the words they used for it, found in "before" when they only say "that" or "it": "can you help me figure that out" after "I don't know where to start with this move" is {"do": "add", "titles": ["Work out where to start with the move"]}, and "can you help me figure it out" after "I don't know what I'm doing" is {"do": "add", "titles": ["Work out what I should be doing"]}. A title never says "the person". Never ask what they need help with or what they mean by it: the agent that gets the work finds that out by looking. Ask only which of several things in "memory" they mean. Reply {"changes": []} only when a task on the list already is that very work."#;

/// One flagged stretch and the words around it.
#[derive(Debug, Clone)]
pub struct Stretch {
    pub flag: Flag,
    pub before: String,
    /// The words heard right after the stretch so far. Jev can end a stretch in
    /// the middle of its sentence, so Haiku is shown how it runs on.
    pub after: String,
    /// The last reading of a stretch still unfinished when the person moved
    /// on: Haiku is told no more of it is coming.
    pub last: bool,
    /// Jev is sure that it asks for new work: Haiku is only to word it.
    pub sure: bool,
}

/// What Haiku made of one stretch.
#[derive(Debug, Clone, Default)]
pub struct Reading {
    pub changes: Vec<Change>,
    pub unfinished: bool,
    pub ms: u128,
    /// Haiku's reply as written, for logs.
    pub reply: String,
    /// The task Jev linked the stretch to, when this is Jev's quick reading.
    pub linked: Option<String>,
}

/// The question Haiku is sent for a stretch.
pub fn question(s: &Stretch, list: &List) -> Value {
    let number = |id: &str| list.tasks.iter().position(|t| t.id == id).map(|i| i + 1);
    let mut q = json!({
        "tasks": list.tasks.iter().enumerate().map(|(i, t)| {
            let mut o = json!({ "number": i + 1, "title": t.title, "state": t.state });
            if !t.instructions.is_empty() {
                o["instructions"] = t.instructions.clone().into();
            }
            if !t.note.is_empty() {
                o[if t.state == "held" { "needs" } else { "note" }] = t.note.clone().into();
            }
            o
        }).collect::<Vec<_>>(),
        "working_now": list.current.as_deref().and_then(number),
        "working": list.working.iter().filter_map(|id| number(id)).collect::<Vec<_>>(),
        "before": s.before,
        "stretch": s.flag.text,
        "after": s.after,
    });
    if s.last {
        q["last"] = true.into();
    }
    if s.sure {
        q["settled"] = SETTLED.into();
    }
    q
}

/// What a stretch's new reading changes, given what its earlier readings
/// already did. All of a stretch's tasks belong to one add: its first titles
/// are an [`Change::Add`], and a later reading with more or different titles
/// becomes a [`Change::Retitle`] of that add. No title is lost to another
/// thing `said` in the same stretch (see [`merged`]). Any other change is made
/// once.
pub fn reconcile(done: &[Change], fresh: Vec<Change>, said: &str) -> Vec<Change> {
    let added = done.iter().rev().find_map(|c| match c {
        Change::Add { id, .. } => Some(id.clone()),
        _ => None,
    });
    let titles_now = done.iter().rev().find_map(|c| match c {
        Change::Add { titles, .. } | Change::Retitle { titles, .. } => Some(titles.clone()),
        _ => None,
    });
    let same_kind = |a: &Change, b: &Change| match (a, b) {
        (Change::Instruct { task: x, .. }, Change::Instruct { task: y, .. }) => x == y,
        // The same stretch keeps one piece about a thing, however it is worded.
        (Change::Start { topic: x, .. }, Change::Start { topic: y, .. }) => x == y,
        (Change::Remember { about: x, .. }, Change::Remember { about: y, .. }) => x.eq_ignore_ascii_case(y),
        _ => a == b,
    };
    let mut titles: Vec<String> = vec![];
    let mut add_id = None;
    let mut out = vec![];
    for c in fresh {
        match c {
            Change::Add { id, titles: t, .. } => {
                add_id.get_or_insert(id);
                titles.extend(t);
            }
            // A title is given again only when it has changed since.
            Change::Rename { ref task, ref title } | Change::Amend { ref task, ref title } => {
                let last = done.iter().rev().find_map(|d| match d {
                    Change::Rename { task: t, title } | Change::Amend { task: t, title } if t == task => Some(title),
                    _ => None,
                });
                if last != Some(title) {
                    out.push(c);
                }
            }
            other if done.iter().any(|d| same_kind(d, &other)) => {}
            // The task an earlier reading made of these words was the topic itself.
            Change::Start { topic, title, .. } => out.push(Change::Start { topic, title, instead: added.clone() }),
            other => out.push(other),
        }
    }
    // The task made of them gives way to the topic's own, so it gets no new title.
    let replaced = out.iter().any(|c| matches!(c, Change::Start { instead: Some(_), .. }));
    if !titles.is_empty() {
        match (added.filter(|_| !replaced), titles_now) {
            (None, _) => out.insert(0, Change::Add { id: add_id.unwrap_or_default(), titles, draft: false }),
            (Some(add), Some(old)) => {
                let titles = merged(&old, titles, said);
                if titles != old {
                    out.insert(0, Change::Retitle { add, titles });
                }
            }
            _ => {}
        }
    }
    out
}

/// The titles of an add after a newer reading of its stretch. The newest
/// reading has heard the most, so its wording of a thing stands. But it may name
/// only what was said last, so a title goes to the old one it words anew, and
/// one that words none anew is a further thing to do, never put over another.
fn merged(old: &[String], new: Vec<String>, said: &str) -> Vec<String> {
    let words = |t: &str| t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect::<Vec<_>>();
    // What a title does, and the things it does it to.
    let parts = |t: &str| {
        let mut w = words(t);
        let verb = if w.is_empty() { String::new() } else { w.remove(0) };
        w.retain(|w| !SMALL.contains(&w.as_str()) && !matches!(w.as_str(), "up" | "off" | "out" | "app" | "window"));
        (verb, w)
    };
    let said = words(said);
    let heard = |t: &str| {
        let things = parts(t).1;
        !things.is_empty() && things.iter().all(|w| said.contains(w))
    };
    let whole = new.len() >= old.len();
    let mut out = old.to_vec();
    let mut taken = vec![false; old.len()];
    let mut left = vec![];
    for t in new {
        match old.iter().position(|o| o.trim().eq_ignore_ascii_case(t.trim())).filter(|&i| !taken[i]) {
            Some(i) => taken[i] = true,
            None => left.push(t),
        }
    }
    let mut more = vec![];
    for t in left {
        let (verb, things) = parts(&t);
        let shared = |i: usize| {
            let (v, o) = parts(&old[i]);
            // "Open the budget" and "close the budget" are two things to do.
            if v != verb && said.contains(&v) { 0 } else { o.iter().filter(|w| things.contains(w)).count() }
        };
        let free = |i: &usize| !taken[*i];
        let same = (0..old.len()).filter(free).filter(|&i| shared(i) > 0).max_by_key(|&i| (shared(i), std::cmp::Reverse(i)));
        // A reading of the whole again may have heard a word otherwise.
        let place = same.or_else(|| (0..old.len()).filter(free).find(|&i| whole && !(heard(&old[i]) && heard(&t))));
        match place {
            Some(i) => (out[i], taken[i]) = (t, true),
            None => more.push(t),
        }
    }
    out.extend(more);
    out
}

/// True when `new` can be the fuller wording of the request `old`, after
/// `stretch` was said: it keeps a word of the old one, and adds one the stretch
/// said, or a number, which speech may spell out.
fn amends(old: &str, new: &str, stretch: &str) -> bool {
    let words = |t: &str| {
        let words = t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !SMALL.contains(w)).map(str::to_string).collect::<Vec<_>>();
        words
    };
    let (old, new, said) = (words(old), words(new), words(stretch));
    let number = |w: &String| w.chars().any(|c| c.is_ascii_digit());
    new.iter().any(|w| old.contains(w)) && new.iter().any(|w| !old.contains(w) && (said.contains(w) || number(w)))
}

/// Drops add titles that repeat a task still to be done, word for word.
/// Titles come from the speech, so one that copies the list is Haiku reading
/// the list instead of the speech. A task that has ended can be asked for again.
pub fn without_copies(changes: Vec<Change>, list: &List) -> Vec<Change> {
    let on_list = |t: &str| list.tasks.iter().filter(|x| matches!(x.state.as_str(), "waiting" | "working" | "stopped")).any(|x| x.title.trim().eq_ignore_ascii_case(t.trim()));
    let plain = |t: &str| t.to_lowercase().split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let has = |task: &str, text: &str| {
        let text = plain(text);
        list.tasks.iter().filter(|x| x.id == task).flat_map(|x| &x.instructions).any(|i| {
            let i = plain(i);
            !text.is_empty() && (i.contains(&text) || text.contains(&i))
        })
    };
    changes
        .into_iter()
        .filter_map(|c| match c {
            Change::Add { id, titles, draft } => {
                let titles: Vec<String> = titles.into_iter().filter(|t| !on_list(t)).collect();
                (!titles.is_empty()).then_some(Change::Add { id, titles, draft })
            }
            // An instruction the task already has, perhaps in other words
            // around it, is not given again.
            Change::Instruct { task, text } if has(&task, &text) => None,
            other => Some(other),
        })
        .collect()
}

/// Turns Haiku's reply into changes against `list`. A change naming a task
/// that is not on the list is dropped. `None` when the reply is not JSON.
pub fn parse(reply: &str, list: &List, new_id: &mut dyn FnMut() -> String) -> Option<(Vec<Change>, bool)> {
    let json = match (reply.find('{'), reply.rfind('}')) {
        (Some(a), Some(b)) if b > a => &reply[a..=b],
        _ => reply,
    };
    let v: Value = serde_json::from_str(json).ok()?;
    let task = |c: &Value| -> Option<String> {
        let n = c["task"].as_u64()? as usize;
        list.tasks.get(n.checked_sub(1)?).map(|t| t.id.clone())
    };
    let text = |c: &Value, k: &str| c[k].as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
    let mut changes = vec![];
    for c in v["changes"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let change = match c["do"].as_str().unwrap_or("") {
            "add" => {
                let titles: Vec<String> = c["titles"].as_array().map(Vec::as_slice).unwrap_or(&[]).iter().filter_map(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_string).collect();
                (!titles.is_empty()).then(|| Change::Add { id: new_id(), titles, draft: false })
            }
            "start" => c["topic"].as_u64().map(|n| Change::Start { topic: n as u32, title: text(c, "title").unwrap_or_default(), instead: None }),
            "skip" => task(c).map(|task| Change::Skip { task }),
            "go_to" => task(c).map(|task| Change::GoTo { task }),
            "move" => {
                let to = match c["to"].as_str() {
                    Some("top" | "first") => Place::First,
                    Some("bottom" | "last") => Place::Last,
                    _ => Place::Next,
                };
                task(c).map(|task| Change::Move { task, to })
            }
            "instruct" => task(c).zip(text(c, "text")).map(|(task, text)| Change::Instruct { task, text }),
            "amend" => task(c).zip(text(c, "title")).map(|(task, title)| Change::Amend { task, title }),
            "rename" => task(c).zip(text(c, "title")).map(|(task, title)| Change::Rename { task, title }),
            "ask" => text(c, "text").map(|text| Change::Ask { text }),
            "remember" => text(c, "text").map(|words| Change::Remember { about: text(c, "about").unwrap_or_default(), text: words, task: task(c) }),
            "forget" => match &c["record"] {
                Value::Number(n) => Some(Change::Forget { record: n.to_string() }),
                Value::String(r) if !r.trim().is_empty() => Some(Change::Forget { record: r.trim().to_string() }),
                _ => None,
            },
            "recall" => Some(Change::Recall { about: text(c, "about").unwrap_or_default() }),
            _ => None,
        };
        changes.extend(change);
    }
    let unfinished = v["unfinished"].as_bool().unwrap_or(false) && changes.is_empty();
    Some((changes, unfinished))
}

fn add_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    format!("{:06x}", h.finish() & 0xff_ffff)
}

/// Reads one stretch against a list. [`Reader`] asks Haiku; a test can stand
/// in for it.
pub trait Ask: Send + Sync {
    fn read(&self, s: &Stretch, list: &List) -> Result<Reading, String>;
}

/// What a reading of a stretch should be shown beyond the list, from Steer's
/// memory; `None` leaves the question as it is.
pub type Remembers = Arc<dyn Fn(&Stretch) -> Option<Value> + Send + Sync>;

/// Asks Haiku about stretches, several at once.
pub struct Reader {
    haiku: Mutex<Haiku>,
    memory: Option<Remembers>,
}

impl Default for Reader {
    fn default() -> Self {
        Self::new()
    }
}

impl Reader {
    pub fn new() -> Self {
        // Two readings at once each find HEDGE processes ready.
        Reader { haiku: Mutex::new(Haiku::keeping(PROMPT, 2 * crate::haiku::HEDGE)), memory: None }
    }

    /// Shows each reading what `memory` gives for its stretch, such as the
    /// things in play when the stretch says "it" (see [`crate::memory`]).
    pub fn remembering(mut self, memory: Remembers) -> Self {
        self.memory = Some(memory);
        self
    }
}

/// The question for a stretch, with what the memory adds for it.
pub fn question_with(s: &Stretch, list: &List, memory: Option<&Remembers>) -> Value {
    let mut q = question(s, list);
    if let Some(Value::Object(extra)) = memory.and_then(|m| m(s)) {
        for (k, v) in extra {
            q[k] = v;
        }
    }
    q
}

/// Whether the stretch says the name of `topic`, or a word of it. Spaces do
/// not count, since the listener may write "CodeForge" as "code forge". With
/// no topics in the question it is false, and nothing can be started.
fn names_topic(question: &Value, topic: u32, words: &str) -> bool {
    const PLAIN: [&str; 8] = ["the", "and", "for", "app", "new", "project", "with", "list"];
    let close = |t: &str| t.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let said = close(words);
    let name = question["topics"].as_array().into_iter().flatten().find(|t| t["topic"] == topic).and_then(|t| t["name"].as_str()).unwrap_or_default();
    let words: Vec<String> = name.split_whitespace().map(close).filter(|w| w.len() > 2 && !PLAIN.contains(&w.as_str())).collect();
    !name.is_empty() && (said.contains(&close(name)) || words.iter().any(|w| said.contains(w.strip_suffix('s').filter(|w| w.len() > 3).unwrap_or(w))))
}

impl Ask for Reader {
    /// A reading whose processes all failed, or whose reply could not be
    /// read, is asked once more while time is left; what still fails is an
    /// error, so no reading is lost without a word.
    fn read(&self, s: &Stretch, list: &List) -> Result<Reading, String> {
        let t0 = Instant::now();
        let (mut plain, mut full) = (false, question_with(s, list, self.memory.as_ref()));
        let mut q = full.to_string();
        let mut tries = 0;
        loop {
            tries += 1;
            // Only handing the question over holds the lock; the wait is outside it.
            let jobs = self.haiku.lock().unwrap().ask_first(&q);
            // The flagger found a request here, so when the copies disagree
            // about whether there is one, the copy that finds it wins.
            let found = |reply: &str| parse(reply, list, &mut add_id).is_none_or(|(changes, unfinished)| !changes.is_empty() || unfinished);
            let failed = match crate::haiku::best(&jobs, LIMIT.saturating_sub(t0.elapsed()), found) {
                Ok(Some(reply)) => match parse(&reply, list, &mut add_id) {
                    // A topic starts by its own name alone. When the words do not
                    // hold it, they are read again as if there were no topics.
                    Some((changes, _)) if changes.iter().any(|c| matches!(c, Change::Start { topic, .. } if !names_topic(&full, *topic, &s.flag.text))) && !plain => {
                        plain = true;
                        full.as_object_mut().map(|o| o.remove("topics"));
                        q = full.to_string();
                        tries = 0;
                        continue;
                    }
                    Some((mut changes, unfinished)) => {
                        changes.retain(|c| !(plain && matches!(c, Change::Start { .. })));
                        return Ok(Reading { changes, unfinished, ms: t0.elapsed().as_millis(), reply, linked: None });
                    }
                    None => format!("Haiku's reply could not be read: {}", reply.chars().take(200).collect::<String>()),
                },
                Ok(None) => "Haiku did not answer".to_string(),
                Err(()) => return Err(format!("Haiku took longer than {} s", LIMIT.as_secs())),
            };
            if tries >= TRIES || t0.elapsed() >= LIMIT {
                return Err(format!("{failed} ({tries} tries)"));
            }
        }
    }
}

/// Words between two flags that still count as one stretch.
pub const JOIN_GAP: usize = 3;

/// The fewest new words a grown stretch is linked by on their own.
const MIN_TAIL: usize = 3;
/// How long after an utterance a word or two are a request of their own.
const APART: Duration = Duration::from_secs(2);

/// A stretch being followed: words `start..=end`, the flags that made it,
/// what it already changed, and whether Haiku found it unfinished.
///
/// Haiku reads a stretch by segments. A segment starts where a reading last
/// made changes, once at least [`MIN_TAIL`] words follow, so a stretch of
/// several commands said in a row reads each command's own words, with the
/// earlier ones given as the words before. A shorter tail is a revision of a
/// word or two, so the current segment is read again whole, and so is a
/// segment whose words Velma has revised since they made their changes.
#[derive(Debug, Clone)]
struct Open {
    start: usize,
    end: usize,
    last_flag: u32,
    /// Where the segment Haiku reads now starts.
    seg: usize,
    /// The segment's words as read when they last made changes.
    acted_on: Option<(usize, String)>,
    /// What the stretch changed, each with the segment that made it.
    done: Vec<(usize, Change)>,
    unfinished: bool,
    /// Its last reading would change a task already on the list, but its
    /// utterance had not ended, so that change waits for the whole sentence.
    held: bool,
    /// The list as it was when the segment was first read. Every reading of
    /// the segment is shown this list, so the tasks the segment itself made
    /// are never mistaken for tasks that were already there.
    list: Option<List>,
    /// The task Jev linked the stretch to, and the first word not yet sent
    /// to it as an instruction.
    linked: Option<(String, usize)>,
    /// One past the last word Jev used a tool for.
    tooled: Option<usize>,
    /// One past the stretch's last word when a reading last made changes.
    /// A stretch that grew after that is linked by its new words alone, so a
    /// detail said after an add is judged as a detail.
    acted: Option<usize>,
    /// Readings of the stretch begun and not yet made.
    reading: usize,
    /// Its last reading has begun: nothing more of it is read.
    last_asked: bool,
    /// Where the utterance the stretch ends in ended, once it has: the
    /// transcript's length then.
    said: usize,
    /// How far into the transcript its readings have seen.
    saw: usize,
    /// Where a later flag's words start, once one has closed the stretch: a
    /// follow-up that read into them no longer counts, since those words are
    /// that flag's to read.
    cut: Option<usize>,
}

/// What Jev's quick reading found: the change it is sure of, if any, with all
/// it answered, or an error. `None` when there is no linker.
pub type Early = Option<Result<(Option<Change>, link::Linking), String>>;

/// One reading, begun by [`Follow::flag`] or [`Follow::heard`]. It carries
/// what Jev and Haiku need, so it can run on any thread while others run,
/// and goes back to [`Follow::early`] and [`Follow::made`] in spoken order.
#[derive(Clone)]
pub struct Job {
    /// The stretch it reads, and the segment.
    of: u64,
    seg: usize,
    end: usize,
    /// A follow-up of an unfinished stretch counts only if the stretch is
    /// still unfinished once every earlier reading is made.
    follow_up: bool,
    /// Jev's words, the words before them, and the list as it is now.
    link: Option<(String, String, List)>,
    stretch: Stretch,
    /// The list Haiku reads against: the stretch's first.
    list: List,
    /// The task Jev linked these words to, once its reading is made.
    linked: Option<String>,
    /// Jev used a tool for these words, and nothing more is to come of them.
    tooled: bool,
    /// Jev is sure that these words ask for new work.
    new_work: bool,
    /// The stretch's last reading (see [`Stretch::last`]).
    last: bool,
}

impl Job {
    /// Jev's quick reading of the stretch's newest words.
    pub fn link(&self, linker: Option<&Linker>) -> Early {
        let (text, before, list) = self.link.as_ref()?;
        Some(linker?.link(text, before, list))
    }

    /// Haiku's reading of the whole stretch. When Jev is sure that it asks for
    /// new work and Haiku finds nothing in it, or only asks what is meant, Haiku
    /// is asked once more with that settled, so that a request is never lost as talk.
    pub fn read(&self, reader: &dyn Ask) -> Result<Reading, String> {
        let r = reader.read(&self.stretch, &self.list)?;
        if !self.new_work || r.unfinished || r.changes.iter().any(|c| !matches!(c, Change::Ask { .. })) {
            return Ok(r);
        }
        let again = reader.read(&Stretch { sure: true, ..self.stretch.clone() }, &self.list)?;
        Ok(Reading { ms: r.ms + again.ms, ..again })
    }
}

/// How a flag fits the stretch being followed.
enum Fit {
    Grows,
    Inside,
    New,
}

/// Follows flags as they come and grow, and begins a reading for each.
///
/// A flag that grows, or a new flag that starts within [`JOIN_GAP`] words of
/// the last one, extends the same stretch, so a sentence cut in two by a
/// pause, or by a flag that stopped early, is read as one, and its earlier
/// changes are not made again.
///
/// Readings run side by side, so a stretch can grow while its earlier
/// reading is still out. Each reading is made in the order it began, and
/// only then compared with what the stretch already changed ([`reconcile`]).
/// While a reading is out, later ones read the same segment, so every
/// reading of the same words is compared with the others' changes.
///
/// `words(from, to)` gives the transcript's words `from..to` joined by spaces,
/// and `len` how many words it holds; the caller owns the transcript, usually
/// through [`crate::flag::Flagger::words`].
pub struct Follow {
    reader: Arc<dyn Ask>,
    linker: Option<Arc<Linker>>,
    /// Stretches with readings still out, and the one being followed.
    stretches: HashMap<u64, Open>,
    open: Option<u64>,
    next: u64,
    /// Where the latest utterance ended: the transcript's length then.
    said: usize,
    said_at: Instant,
    /// Where the last few utterances ended, and when.
    ends: std::collections::VecDeque<(usize, Instant)>,
}

impl Default for Follow {
    fn default() -> Self {
        Self::new()
    }
}

impl Follow {
    pub fn new() -> Self {
        Self::with_reader(Arc::new(Reader::new()))
    }

    /// Follows with `reader` in place of Haiku.
    pub fn with_reader(reader: Arc<dyn Ask>) -> Self {
        Follow { reader, linker: None, stretches: HashMap::new(), open: None, next: 0, said: 0, said_at: Instant::now(), ends: Default::default() }
    }

    /// Has Jev link each stretch to a task on the list before Haiku reads it
    /// (see [`crate::link`]).
    pub fn with_linker(mut self, linker: Linker) -> Self {
        self.linker = Some(Arc::new(linker));
        self
    }

    fn current(&self) -> Option<&Open> {
        self.open.and_then(|id| self.stretches.get(&id))
    }

    /// Stops following the open stretch; it is kept until its readings are made.
    fn close(&mut self) {
        if let Some(id) = self.open.take() {
            if self.stretches.get(&id).is_some_and(|o| o.reading == 0) {
                self.stretches.remove(&id);
            }
        }
    }

    /// Forgets the stretch being followed, for a new transcript.
    pub fn reset(&mut self) {
        self.close();
        self.said = 0;
        self.ends.clear();
    }

    /// The stretch followed so far, for logs.
    pub fn stretch(&self) -> Option<(usize, usize)> {
        self.current().map(|o| (o.start, o.end))
    }

    fn begin(&mut self, id: u64, end: usize, follow_up: bool, last: bool, len: usize, words: &dyn Fn(usize, usize) -> String, list: &List) -> Job {
        let has_linker = self.linker.is_some();
        let o = self.stretches.get_mut(&id).expect("a stretch being followed");
        let unrevised = |a: usize| o.acted_on.as_ref().is_some_and(|(s, text)| *s == o.seg && words(o.seg, a) == *text);
        // Words that begin an utterance of their own, a while after the last, are
        // no revision of it, however few: "close the maps". Right after it they
        // can be the rest of a sentence that was cut.
        let tail = if o.acted.is_some_and(|a| self.ends.iter().any(|(e, at)| *e == a && at.elapsed() >= APART)) { 1 } else { MIN_TAIL };
        let seg = match o.acted {
            None => o.start,
            // A new segment starts only once no reading of the old one is out:
            // a reading still out may add the same words, and its changes are
            // reconciled only with readings of its own segment.
            Some(a) if a > o.seg && a + tail <= end + 1 && unrevised(a) && o.reading == 0 => a,
            Some(_) => o.seg,
        };
        if seg != o.seg {
            // A new segment reads against the list as it is now, which holds
            // what the earlier segments made.
            (o.seg, o.list) = (seg, None);
        }
        // Jev links against the list as it is now, tasks this stretch added
        // included; Haiku reads against the list from when the segment began.
        let read_list = o.list.get_or_insert_with(|| list.clone()).clone();
        // A tail of a word or two is a transcript revision or an unfinished
        // thought, so the whole stretch is linked instead.
        let link = has_linker.then(|| {
            let from = o.acted.filter(|&a| a > o.start && a + MIN_TAIL <= end + 1).unwrap_or(o.start);
            (words(from, end + 1), words(from.saturating_sub(CONTEXT_WORDS), from), list.clone())
        });
        let flag = Flag { id: o.last_flag, start: seg, end, text: words(seg, end + 1), grew: false, seen: len };
        let through = len.min(end + 1 + AFTER_WORDS);
        let after = if through > end + 1 { words(end + 1, through) } else { String::new() };
        o.saw = o.saw.max(through);
        let stretch = Stretch { before: words(seg.saturating_sub(CONTEXT_WORDS), seg), after, flag, last, sure: false };
        o.reading += 1;
        o.last_asked |= last;
        Job { of: id, seg, end, follow_up, link, stretch, list: read_list, linked: None, tooled: false, new_work: false, last }
    }

    fn fit(&self, flag: &Flag) -> Fit {
        let quiet = self.said > 0 && flag.start >= self.said && self.said_at.elapsed() > QUIET;
        match self.current() {
            Some(o) if quiet && flag.id != o.last_flag => Fit::New,
            Some(o) if flag.id == o.last_flag || (flag.start <= o.end + 1 + JOIN_GAP && flag.end > o.end) => Fit::Grows,
            Some(o) if flag.end <= o.end && flag.start >= o.start => Fit::Inside,
            _ => Fit::New,
        }
    }

    /// The last reading of the stretch being followed, when `flag` starts a
    /// new one and the stretch may still be unfinished: it was found
    /// unfinished, or a reading of it is still out. Ask for it before
    /// [`Follow::flag`], so it keeps its place in spoken order. It counts only
    /// if the stretch is still unfinished once its earlier readings are made,
    /// so an unfinished stretch is never dropped without a word, and a later
    /// stretch never takes its place.
    /// The last reading takes in the rest of the utterance the stretch ends
    /// in, and never the new flag's words.
    pub fn closing(&mut self, flag: &Flag, len: usize, words: &dyn Fn(usize, usize) -> String, list: &List) -> Option<Job> {
        if !matches!(self.fit(flag), Fit::New) {
            return None;
        }
        let o = self.open.and_then(|id| self.stretches.get_mut(&id))?;
        if flag.start <= o.end {
            return self.last_reading(None, len, words, list);
        }
        o.cut = Some(flag.start);
        self.last_reading(Some(flag.start - 1), len, words, list)
    }

    fn last_reading(&mut self, through: Option<usize>, len: usize, words: &dyn Fn(usize, usize) -> String, list: &List) -> Option<Job> {
        let id = self.open?;
        let o = self.stretches.get(&id)?;
        if o.last_asked || !(o.unfinished || o.held || o.reading > 0) {
            return None;
        }
        // The rest of the utterance the stretch ends in, once it has ended.
        let said = if o.said > o.end + 1 { o.said - 1 } else { o.end };
        let end = through.map_or(said, |t| said.min(t)).max(o.end);
        Some(self.begin(id, end, true, true, len, words, list))
    }

    /// A new or grown flag from the flagger: the reading it needs, or `None`
    /// when the stretch already covers it.
    pub fn flag(&mut self, flag: &Flag, len: usize, words: &dyn Fn(usize, usize) -> String, list: &List) -> Option<Job> {
        let id = match self.fit(flag) {
            Fit::Inside => return None,
            Fit::Grows => {
                let id = self.open?;
                let o = self.stretches.get_mut(&id)?;
                (o.start, o.end, o.last_flag) = (o.start.min(flag.start), flag.end.max(o.end), flag.id);
                id
            }
            Fit::New => {
                self.close();
                let id = self.next;
                self.next += 1;
                let o = Open { start: flag.start, end: flag.end, last_flag: flag.id, seg: flag.start, acted_on: None, done: vec![], unfinished: false, held: false, list: None, linked: None, tooled: None, acted: None, reading: 0, last_asked: false, said: if self.said > flag.end { self.said } else { 0 }, saw: 0, cut: None };
                self.stretches.insert(id, o);
                self.open = Some(id);
                id
            }
        };
        let end = self.stretches[&id].end;
        Some(self.begin(id, end, false, false, len, words, list))
    }

    /// An utterance ended with the transcript `len` words long: an unfinished
    /// stretch is read again, run on to that utterance's last word, so words a
    /// flag left out can finish it. Pass the length at the moment the
    /// utterance ended, so half-heard words of the next one are left out.
    /// While the stretch's reading is still out, whether it is unfinished is
    /// not known yet, so the follow-up is begun anyway and counts only if it
    /// is. `None` when nothing can be unfinished or no words came since.
    pub fn heard(&mut self, len: usize, words: &dyn Fn(usize, usize) -> String, list: &List) -> Option<Job> {
        let before = std::mem::replace(&mut self.said, len);
        self.said_at = Instant::now();
        self.ends.push_back((len, self.said_at));
        if self.ends.len() > 8 {
            self.ends.pop_front();
        }
        let id = self.open?;
        let o = self.stretches.get_mut(&id)?;
        if o.said <= o.end {
            o.said = len;
        }
        let out = o.reading > 0;
        // A change that waited for the end of its sentence is read again now.
        if o.held && !out && !o.last_asked {
            let end = o.end;
            return Some(self.begin(id, end, false, false, len, words, list));
        }
        // The stretch's own utterance went on past what its readings saw: the
        // rest may finish its last sentence, so it is read with that in view.
        if !o.last_asked && !o.unfinished && o.end >= before && o.saw > 0 && o.saw < len.min(o.end + 1 + AFTER_WORDS) {
            let end = o.end;
            return Some(self.begin(id, end, false, false, len, words, list));
        }
        if o.last_asked || (!o.unfinished && !out) || len <= o.end + 1 {
            return None;
        }
        if len > o.end + FOLLOW_WORDS {
            // Given up on: read a last time as it stands.
            return self.last_reading(None, len, words, list);
        }
        Some(self.begin(id, len - 1, true, false, len, words, list))
    }

    fn counts(&self, job: &Job) -> bool {
        self.stretches.get(&job.of).is_some_and(|o| !job.follow_up || ((o.unfinished || o.held) && o.cut.is_none_or(|c| job.end < c)))
    }

    /// Makes Jev's quick reading of `job`, once every earlier reading is made:
    /// when Jev is sure the words are a finished detail about a task on the
    /// list, the words not yet sent go to it as an instruction.
    pub fn early(&mut self, job: &mut Job, early: Early, words: &dyn Fn(usize, usize) -> String) -> Option<Result<Reading, String>> {
        if !self.counts(job) {
            return None;
        }
        let (change, l) = match early? {
            Ok(x) => x,
            Err(e) => return Some(Err(e)),
        };
        job.new_work = l.new_work();
        let change = change?;
        let o = self.stretches.get_mut(&job.of)?;
        let end = job.end;
        // Where the words start is worked out now, with what earlier
        // readings made, so no word is sent twice.
        let from = o.acted.filter(|&a| a > o.start && a + MIN_TAIL <= end + 1).unwrap_or(o.start);
        // The same command with a word or two more: "skip that" and then
        // "please" is not to skip the next one as well.
        if o.tooled.is_some_and(|t| from < t) {
            job.tooled = true;
            return None;
        }
        let Change::Instruct { task, .. } = change else {
            (o.tooled, o.acted) = (Some(end + 1), Some(end + 1));
            o.acted_on = Some((job.seg, job.stretch.flag.text.clone()));
            o.done.push((job.seg, change.clone()));
            job.tooled = true;
            let reply = format!("Jev: {:?} on {:?}, one request {:.2}", l.tool, l.target, l.single);
            return Some(Ok(Reading { changes: vec![change], unfinished: false, ms: l.ms, reply, linked: Some(String::new()) }));
        };
        let from = match &o.linked {
            Some((t, sent)) if *t == task => (*sent).max(from),
            _ => from,
        };
        o.linked = Some((task.clone(), end + 1));
        o.acted = Some(end + 1);
        o.acted_on = Some((job.seg, job.stretch.flag.text.clone()));
        let text = if from <= end { words(from, end + 1) } else { String::new() };
        if text.trim().is_empty() {
            return None;
        }
        let change = Change::Instruct { task: task.clone(), text };
        o.done.push((job.seg, change.clone()));
        job.linked = Some(task.clone());
        let reply = format!("Jev: {:?} about {:?}, finished {:.2}", l.kind, l.target, l.finished);
        Some(Ok(Reading { changes: vec![change], unfinished: false, ms: l.ms, reply, linked: Some(task) }))
    }

    /// True when `now` holds tasks this reading could not see and its own
    /// segment did not make. The job then holds the list with them in it.
    fn missed(&mut self, job: &mut Job, now: &List) -> bool {
        let Some(o) = self.stretches.get_mut(&job.of) else { return false };
        if job.linked.is_some() || job.tooled {
            return false;
        }
        let own: Vec<&String> = o
            .done
            .iter()
            .filter(|(s, _)| *s == job.seg)
            .filter_map(|(_, c)| if let Change::Add { id, .. } = c { Some(id) } else { None })
            .collect();
        let mine = |t: &Task| t.add.as_ref().is_some_and(|a| own.contains(&a));
        if !now.tasks.iter().any(|t| !mine(t) && !job.list.tasks.iter().any(|k| k.id == t.id)) {
            return false;
        }
        job.list = List { tasks: now.tasks.iter().filter(|t| !mine(t)).cloned().collect(), ..now.clone() };
        if o.seg == job.seg {
            o.list = Some(job.list.clone());
        }
        true
    }

    /// Makes Haiku's reading of `job`, once every earlier reading is made:
    /// only what the stretch has not already changed. `None` when the
    /// reading no longer counts.
    pub fn made(&mut self, job: &Job, r: Result<Reading, String>) -> Option<Result<Reading, String>> {
        let counts = self.counts(job);
        let open = self.open;
        // Half a sentence, such as "go ahead and reserve that", can seem to be
        // about a task on the list until its last word names something new.
        let ended = job.last || self.said > job.end;
        let o = self.stretches.get_mut(&job.of)?;
        o.reading = o.reading.saturating_sub(1);
        let r = counts.then(|| {
            let r = r.map(|mut r| {
                if job.last {
                    r.unfinished = false;
                }
                let mut fresh = without_copies(std::mem::take(&mut r.changes), &job.list);
                if job.tooled {
                    fresh.clear();
                }
                if let Some(task) = &job.linked {
                    // Jev judged the stretch a detail about a task on the list, so
                    // it makes no new task, and that task already has its words.
                    fresh.retain(|c| !matches!(c, Change::Add { .. }) && !matches!(c, Change::Instruct { task: t, .. } | Change::Amend { task: t, .. } if t == task));
                }
                // Asked for again in the same words after it ended, a task is new work.
                for c in &mut fresh {
                    let Change::Amend { task, title } = c else { continue };
                    let ended = job.list.tasks.iter().any(|t| t.id == *task && !matches!(t.state.as_str(), "waiting" | "working" | "stopped") && !says_more(&t.title, title));
                    if ended && !says_more(&job.stretch.flag.text, title) {
                        *c = Change::Add { id: format!("{task}-again-{}", job.seg), titles: vec![title.clone()], draft: false };
                    }
                }
                // An amend that has nothing to do with its task, or that says
                // nothing this stretch said, is Haiku mixing up the tasks.
                fresh.retain(|c| match c {
                    Change::Amend { task, title } => job.list.tasks.iter().find(|t| t.id == *task).is_some_and(|t| amends(&t.title, title, &job.stretch.flag.text)),
                    _ => true,
                });
                // Within its segment a reading is reconciled as before; what
                // earlier segments made is only never made again.
                fresh.retain(|c| !o.done.iter().any(|(s, d)| *s != job.seg && d == c));
                let here: Vec<Change> = o.done.iter().filter(|(s, _)| *s == job.seg).map(|(_, c)| c.clone()).collect();
                // A pause can end an utterance there too. When the words turn out
                // to be new work, the task they changed gets its title back.
                if fresh.iter().any(|c| matches!(c, Change::Add { .. })) {
                    for t in &job.list.tasks {
                        let about = |c: &Change| matches!(c, Change::Amend { task, .. } | Change::Instruct { task, .. } if *task == t.id);
                        if here.iter().any(|c| matches!(c, Change::Amend { task, .. } if *task == t.id)) && !fresh.iter().any(about) {
                            fresh.push(Change::Amend { task: t.id.clone(), title: t.title.clone() });
                        }
                    }
                }
                r.changes = reconcile(&here, fresh, &job.stretch.flag.text);
                let all = r.changes.len();
                if !ended {
                    r.changes.retain(|c| !matches!(c, Change::Amend { .. } | Change::Instruct { .. } | Change::Start { .. }));
                }
                o.held = r.changes.len() < all;
                if !r.changes.is_empty() && !o.held {
                    // A follow-up's words join the stretch only when they
                    // finish it; talk read on after an unfinished stretch
                    // stays outside it, so a later flag in that talk starts
                    // a stretch of its own.
                    o.end = o.end.max(job.end);
                    o.acted = Some(job.end + 1);
                    o.acted_on = Some((job.seg, job.stretch.flag.text.clone()));
                }
                r
            });
            if let Ok(r) = &r {
                o.done.extend(r.changes.iter().map(|c| (job.seg, c.clone())));
                // A follow-up reads the talk said after the stretch too, so
                // one that finds nothing to do does not settle it: only
                // changes, or the last reading, do.
                if !(job.follow_up && r.changes.is_empty()) {
                    o.unfinished = r.unfinished;
                }
            }
            if job.last {
                o.unfinished = false;
            }
            r
        });
        if o.reading == 0 && open != Some(job.of) {
            self.stretches.remove(&job.of);
        }
        r
    }
}

/// What [`run`] is fed: a flag from the flagger, or the end of an
/// utterance with the transcript's length at that moment.
#[derive(Debug, Clone)]
pub enum Event {
    Flag(Flag),
    Heard(usize),
}

/// A flag is read once it is settled: [`PAST_WORDS`] words have been heard
/// after it that Jev did not add to it and Jev does not hear its request
/// still being spoken, its utterance has ended, or nothing has changed for
/// [`SETTLE`]. A request still being spoken grows about every
/// word, so reading it sooner makes tasks out of half a sentence.
pub const SETTLE: Duration = Duration::from_millis(500);
/// Words after a flag that show it has stopped growing.
pub const PAST_WORDS: usize = 2;
/// How long the last growth must stand before words after it count.
pub const STAND: Duration = Duration::from_millis(250);

/// What reaches [`run`]'s loop: an event, a reading's part, or the end of events.
enum In {
    Ev(Event),
    Early(u64, Early),
    Read(u64, Result<Reading, String>),
    Closed,
}

/// A reading's place in spoken order, and its parts as they come back.
struct Slot {
    ev: Event,
    job: Job,
    early: Option<Early>,
    early_made: bool,
    read: Option<Result<Reading, String>>,
    /// It was read again because the list had changed under it.
    again: bool,
}

/// Files a part that came back, then makes every reading whose turn has come.
fn land(m: In, tx: &Sender<In>, places: &mut BTreeMap<u64, Slot>, head: &mut u64, follow: &mut Follow, words: &dyn Fn(usize, usize) -> String, list: &dyn Fn() -> List, out: &mut dyn FnMut(&Event, Result<Reading, String>)) {
    match m {
        In::Early(seq, e) => {
            if let Some(p) = places.get_mut(&seq) {
                p.early = Some(e);
            }
        }
        In::Read(seq, r) => {
            if let Some(p) = places.get_mut(&seq) {
                p.read = Some(r);
            }
        }
        _ => {}
    }
    while let Some(p) = places.get_mut(head) {
        if !p.early_made {
            let Some(e) = p.early.take() else { break };
            p.early_made = true;
            if let Some(r) = follow.early(&mut p.job, e, words) {
                out(&p.ev, r);
            }
        }
        let Some(r) = p.read.take() else { break };
        // Read before an earlier reading had made its tasks, the words may be
        // more of a request it could not see, so they are read once more.
        if !p.again && follow.missed(&mut p.job, &list()) {
            p.again = true;
            let (seq, work, tx, reader) = (*head, p.job.clone(), tx.clone(), follow.reader.clone());
            std::thread::spawn(move || {
                let r = catch_unwind(AssertUnwindSafe(|| work.read(&*reader))).unwrap_or_else(|_| Err("the reading failed".into()));
                let _ = tx.send(In::Read(seq, r));
            });
            break;
        }
        let p = places.remove(head).expect("the place at the head");
        *head += 1;
        if let Some(mut r) = follow.made(&p.job, r) {
            // A reading begun before an earlier one was made could not see its
            // tasks, so what it adds is held against the list as it is now.
            if let Ok(r) = &mut r {
                r.changes = without_copies(std::mem::take(&mut r.changes), &list());
            }
            out(&p.ev, r);
        }
    }
}

/// Reads flags from `rx` until it closes, then waits for the readings still
/// out. A flag is read once it is settled (see [`SETTLE`]), and only its
/// newest version is read.
///
/// Each reading runs on its own thread, so Jev and Haiku never wait on an
/// earlier reading. `out` gets the readings in the order they began, which
/// is spoken order: a reading's changes go out only once every earlier
/// reading has gone out or failed. `list()` gives the list at the moment a
/// reading begins.
///
/// `going()` is where a request starts that Jev hears still being spoken,
/// usually [`crate::flag::Flagger::going`].
pub fn run(rx: Receiver<Event>, follow: &mut Follow, words: &dyn Fn(usize, usize) -> String, len: &dyn Fn() -> usize, going: &dyn Fn() -> Option<usize>, list: &dyn Fn() -> List, out: &mut dyn FnMut(&Event, Result<Reading, String>)) {
    let (tx, inbox) = channel::<In>();
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for e in rx {
                if tx.send(In::Ev(e)).is_err() {
                    return;
                }
            }
            let _ = tx.send(In::Closed);
        });
    }
    let mut queue: VecDeque<Event> = VecDeque::new();
    let mut places: BTreeMap<u64, Slot> = BTreeMap::new();
    let (mut began, mut head) = (0u64, 0u64);
    let mut closed = false;
    // The transcript's length when the last utterance ended. A flag that
    // arrives after its utterance has ended is settled at once.
    let mut heard = 0;
    loop {
        let ev = match queue.pop_front() {
            Some(e) => e,
            None if closed && places.is_empty() => return,
            None => match inbox.recv() {
                Ok(In::Ev(e)) => e,
                Ok(In::Closed) | Err(_) => {
                    closed = true;
                    continue;
                }
                Ok(m) => {
                    land(m, &tx, &mut places, &mut head, follow, words, list, out);
                    continue;
                }
            },
        };
        let ev = match ev {
            Event::Flag(mut f) => {
                // Wait for the flag to settle, keeping only its newest version.
                let (mut grew_at, mut moved_at, mut seen) = (Instant::now(), Instant::now(), len());
                loop {
                    let newer = queue.iter().rposition(|e| matches!(e, Event::Flag(g) if g.id == f.id));
                    if let Some(Event::Flag(g)) = newer.and_then(|i| queue.remove(i)) {
                        f = g;
                        queue.retain(|e| !matches!(e, Event::Flag(h) if h.id == f.id));
                        grew_at = Instant::now();
                    }
                    let n = len();
                    if n != seen {
                        (seen, moved_at) = (n, Instant::now());
                    }
                    let ended = heard > f.end || queue.iter().any(|e| matches!(e, Event::Heard(h) if *h > f.end));
                    let still = going().is_some_and(|g| g + JOIN_GAP >= f.start && g <= f.end + 1 + JOIN_GAP);
                    let past = n >= f.end + 1 + PAST_WORDS && grew_at.elapsed() >= STAND && !still;
                    if closed || ended || past || moved_at.elapsed().min(grew_at.elapsed()) >= SETTLE {
                        break;
                    }
                    match inbox.recv_timeout(Duration::from_millis(50)) {
                        Ok(In::Ev(e)) => queue.push_back(e),
                        Ok(In::Closed) | Err(RecvTimeoutError::Disconnected) => closed = true,
                        Ok(m) => land(m, &tx, &mut places, &mut head, follow, words, list, out),
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                }
                Event::Flag(f)
            }
            Event::Heard(n) => {
                heard = heard.max(n);
                Event::Heard(n)
            }
        };
        let l = list();
        let jobs: Vec<Job> = match &ev {
            // A stretch the flag closes is read a last time first, in its place.
            Event::Flag(f) => follow.closing(f, len(), words, &l).into_iter().chain(follow.flag(f, len(), words, &l)).collect(),
            Event::Heard(n) => follow.heard(*n, words, &l).into_iter().collect(),
        };
        for job in jobs {
            let seq = began;
            began += 1;
            let (mut work, tx, reader, linker) = (job.clone(), tx.clone(), follow.reader.clone(), follow.linker.clone());
            std::thread::spawn(move || {
                // A part that panics still frees its place.
                let e = catch_unwind(AssertUnwindSafe(|| work.link(linker.as_deref()))).unwrap_or_else(|_| Some(Err("Jev's link failed".into())));
                work.new_work = matches!(&e, Some(Ok((_, l))) if l.new_work());
                let _ = tx.send(In::Early(seq, e));
                let r = catch_unwind(AssertUnwindSafe(|| work.read(&*reader))).unwrap_or_else(|_| Err("the reading failed".into()));
                let _ = tx.send(In::Read(seq, r));
            });
            // A last reading goes out under its own stretch's flag.
            let ev = if job.last { Event::Flag(job.stretch.flag.clone()) } else { ev.clone() };
            places.insert(seq, Slot { ev, job, early: None, early_made: false, read: None, again: false });
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_topic_is_started_by_its_own_name_alone() {
        let q = json!({ "topics": [{ "topic": 3, "name": "CodeForge" }, { "topic": 9, "name": "Workshop slides" }, { "topic": 14, "name": "Garden" }] });
        for (text, topic, named) in [("start working on code forge", 3, true), ("get going on the slides", 9, true), ("go ahead and plant the roses", 14, false), ("start on the garden", 7, false)] {
            assert_eq!(names_topic(&q, topic, text), named, "{text}");
        }
    }

    #[test]
    fn a_later_reading_that_names_only_the_last_thing_overwrites_none() {
        let t = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let said = "I don't need the calculator, the paint app or the maps. I can close photos, close um chess";
        let old = t(&["Close the calculator", "Close paint", "Close maps", "Close photos"]);
        let five = t(&["Close the calculator", "Close paint", "Close maps", "Close photos", "Close chess"]);
        assert_eq!(merged(&old, t(&["Close chess"]), said), five);
        assert_eq!(merged(&old, five.clone(), said), five);
        assert_eq!(merged(&old, t(&["Close photos", "Close chess"]), said), five);
        assert_eq!(merged(&t(&["Close paint"]), t(&["Close chess"]), said), t(&["Close paint", "Close chess"]));
        // "It" is a thing no word of the speech names.
        assert_eq!(merged(&t(&["Close the music player", "Open maps"]), t(&["Close chess"]), "close it and open maps, close chess"), t(&["Close the music player", "Open maps", "Close chess"]));
        // The same thing in fuller, corrected or better heard words is no further one.
        assert_eq!(merged(&t(&["Set an alarm for seven"]), t(&["Set an alarm for eight"]), "set an alarm for seven, no, eight"), t(&["Set an alarm for eight"]));
        assert_eq!(merged(&t(&["Open the calendar"]), t(&["Open the calculator"]), "open the calculator"), t(&["Open the calculator"]));
        assert_eq!(merged(&t(&["Open the budget"]), t(&["Open the budget", "Close the budget"]), "open the budget then close the budget"), t(&["Open the budget", "Close the budget"]));
    }

    #[test]
    fn a_grown_stretch_retitles_its_add_and_repeats_nothing() {
        let add = |id: &str, t: &[&str]| Change::Add { id: id.into(), titles: t.iter().map(|s| s.to_string()).collect(), draft: false };
        let first = reconcile(&[], vec![add("a", &["Check the weather"]), Change::Skip { task: "b2".into() }], "");
        assert_eq!(first, vec![add("a", &["Check the weather"]), Change::Skip { task: "b2".into() }]);
        let more = reconcile(&first, vec![add("b", &["Check the weather", "Set an alarm"]), Change::Skip { task: "b2".into() }], "");
        assert_eq!(more, vec![Change::Retitle { add: "a".into(), titles: vec!["Check the weather".into(), "Set an alarm".into()] }]);
        assert_eq!(reconcile(&first, vec![add("c", &["Check the weather"])], ""), vec![]);
    }

    use super::*;
    use crate::intent::Task;

    /// Stands in for Haiku: adds one task named by the stretch's words, and
    /// keeps the stretch and the words before it that it was shown.
    #[derive(Default)]
    struct Echo(Mutex<Vec<(String, String)>>);

    impl Ask for Echo {
        fn read(&self, s: &Stretch, list: &List) -> Result<Reading, String> {
            self.0.lock().unwrap().push((s.flag.text.clone(), s.before.clone()));
            let titles: Vec<String> = s.flag.text.split(" and ").map(str::to_string).collect();
            let reply = json!({ "changes": [{ "do": "add", "titles": titles }] }).to_string();
            let (changes, unfinished) = parse(&reply, list, &mut add_id).unwrap();
            Ok(Reading { changes, unfinished, ms: 0, reply, linked: None })
        }
    }

    #[test]
    fn a_stretch_that_made_changes_reads_only_its_new_words() {
        let said: Vec<&str> = "add the weather in boston add calling the plumber now".split(' ').collect();
        let words = |a: usize, b: usize| said[a..b.min(said.len())].join(" ");
        let flag = |end: usize| Flag { id: 1, start: 0, end, text: words(0, end + 1), grew: true, seen: end + 1 };
        let echo = Arc::new(Echo::default());
        let mut f = Follow::with_reader(echo.clone());
        let mut step = |end: usize| {
            let job = f.flag(&flag(end), end + 1, &words, &List { tasks: vec![], current: None, working: vec![] }).unwrap();
            let r = job.read(echo.as_ref());
            f.made(&job, r).unwrap().unwrap().changes
        };
        let first = step(4);
        assert!(matches!(&first[..], [Change::Add { titles, .. }] if titles == &["add the weather in boston"]));
        // The second command is read on its own, the first given as the words before.
        let second = step(8);
        assert_eq!(echo.0.lock().unwrap()[1], ("add calling the plumber".to_string(), "add the weather in boston".to_string()));
        assert!(matches!(&second[..], [Change::Add { titles, .. }] if titles == &["add calling the plumber"]), "a new add, not a retitle: {second:?}");
        // A tail of one word is a revision, so the segment is read again whole
        // and its add is retitled, never made twice.
        let third = step(9);
        assert_eq!(echo.0.lock().unwrap()[2].0, "add calling the plumber now");
        assert!(matches!(&third[..], [Change::Retitle { titles, .. }] if titles == &["add calling the plumber now"]), "{third:?}");
    }

    #[test]
    fn a_segment_whose_words_were_revised_is_read_again_with_the_new_words() {
        let said = Mutex::new("add calling the play skip the photos".split(' ').map(str::to_string).collect::<Vec<_>>());
        let words = |a: usize, b: usize| {
            let w = said.lock().unwrap();
            w[a.min(w.len())..b.min(w.len())].join(" ")
        };
        let echo = Arc::new(Echo::default());
        let mut f = Follow::with_reader(echo.clone());
        let flag = |end: usize| Flag { id: 1, start: 0, end, text: words(0, end + 1), grew: true, seen: end + 1 };
        let empty = List { tasks: vec![], current: None, working: vec![] };
        let job = f.flag(&flag(3), 4, &words, &empty).unwrap();
        let r = job.read(echo.as_ref());
        f.made(&job, r).unwrap().unwrap();
        // Velma revises the last word the first reading acted on.
        said.lock().unwrap()[3] = "plumber".into();
        let job = f.flag(&flag(6), 7, &words, &empty).unwrap();
        assert_eq!(echo.0.lock().unwrap().len(), 1);
        let r = job.read(echo.as_ref());
        assert_eq!(echo.0.lock().unwrap()[1].0, "add calling the plumber skip the photos", "the revised segment is read again with the new words");
        let changes = f.made(&job, r).unwrap().unwrap().changes;
        assert!(matches!(&changes[..], [Change::Retitle { .. }]), "the revision retitles the add, never makes it twice: {changes:?}");
    }

    /// Reads "that" as the campsite until the canoe is named.
    struct Canoe;

    impl Ask for Canoe {
        fn read(&self, s: &Stretch, list: &List) -> Result<Reading, String> {
            let reply = match s.flag.text.contains("canoe") {
                true => json!({ "changes": [{ "do": "add", "titles": ["Reserve a canoe"] }] }),
                false => json!({ "changes": [{ "do": "amend", "task": 1, "title": "Reserve a campsite" }] }),
            };
            let (changes, unfinished) = parse(&reply.to_string(), list, &mut add_id).unwrap();
            Ok(Reading { changes, unfinished, ms: 0, reply: String::new(), linked: None })
        }
    }

    /// What each step's reading changes: the stretch grown to a word, or an
    /// utterance ended at a length.
    fn canoe(steps: &[(&str, usize)]) -> Vec<Option<Vec<Change>>> {
        let said: Vec<&str> = "go ahead and reserve that canoe".split(' ').collect();
        let words = |a: usize, b: usize| said[a.min(said.len())..b.min(said.len())].join(" ");
        let list = List { tasks: vec![Task { id: "t1".into(), title: "Find a campsite".into(), state: "working".into(), add: None, instructions: vec![], note: String::new() }], current: None, working: vec!["t1".into()] };
        let mut f = Follow::with_reader(Arc::new(Canoe));
        steps
            .iter()
            .map(|&(what, n)| {
                let job = match what {
                    "flag" => f.flag(&Flag { id: 1, start: 0, end: n, text: words(0, n + 1), grew: true, seen: n + 1 }, n + 1, &words, &list),
                    _ => f.heard(n, &words, &list),
                }?;
                let r = job.read(&Canoe);
                f.made(&job, r).map(|r| r.unwrap().changes)
            })
            .collect()
    }

    #[test]
    fn half_a_sentence_never_changes_another_task() {
        let got = canoe(&[("flag", 4), ("flag", 5), ("heard", 6)]);
        assert_eq!(got[0], Some(vec![]), "the campsite is left alone while the sentence goes on");
        assert!(matches!(&got[1].as_ref().unwrap()[..], [Change::Add { titles, .. }] if titles == &["Reserve a canoe"]), "{got:?}");
        assert_eq!(got[2], None);
    }

    #[test]
    fn a_change_to_a_task_is_made_once_its_sentence_has_ended() {
        let got = canoe(&[("flag", 4), ("heard", 5)]);
        assert_eq!(got, vec![Some(vec![]), Some(vec![Change::Amend { task: "t1".into(), title: "Reserve a campsite".into() }])]);
    }

    #[test]
    fn a_task_changed_by_words_that_were_new_work_gets_its_title_back() {
        let got = canoe(&[("flag", 4), ("heard", 5), ("flag", 5), ("heard", 6)]);
        assert!(got[1].is_some());
        let last = got[3].as_ref().or(got[2].as_ref()).unwrap();
        let all: Vec<&Change> = got[2..].iter().flatten().flatten().collect();
        assert!(all.iter().any(|c| matches!(c, Change::Add { titles, .. } if titles == &["Reserve a canoe"])), "{got:?}");
        assert!(all.contains(&&Change::Amend { task: "t1".into(), title: "Find a campsite".into() }), "{last:?}");
    }

    fn list() -> List {
        let t = |id: &str, title: &str, state: &str| Task { id: id.into(), title: title.into(), state: state.into(), add: None, instructions: vec![], note: String::new() };
        List { tasks: vec![t("a1", "Archive newsletters", "working"), t("b2", "Find a dentist", "waiting")], current: Some("a1".into()), working: vec!["a1".into()] }
    }

    #[test]
    fn a_tool_is_used_once_for_its_words_and_haiku_adds_nothing() {
        let said = ["skip", "that", "please", "and", "open", "the", "maps"];
        let words = |a: usize, b: usize| said[a..b.min(said.len())].join(" ");
        let flag = |end: usize| Flag { id: 1, start: 0, end, text: words(0, end + 1), grew: end > 1, seen: end + 1 };
        let skip = |task: &str| Some(Ok((Some(Change::Skip { task: task.into() }), link::Linking::default())));
        let haiku = |c: Vec<Change>| Ok(Reading { changes: c, unfinished: false, ms: 0, reply: String::new(), linked: None });
        let add = || Change::Add { id: "a".into(), titles: vec!["Open the maps".into()], draft: false };
        let mut f = Follow::with_reader(Arc::new(Echo(Mutex::default())));
        let mut job = f.flag(&flag(1), 2, &words, &list()).unwrap();
        assert_eq!(f.early(&mut job, skip("1"), &words).unwrap().unwrap().changes, [Change::Skip { task: "1".into() }]);
        assert!(f.made(&job, haiku(vec![Change::Skip { task: "1".into() }, add()])).unwrap().unwrap().changes.is_empty());
        // The list has moved on, and "that" would now be another task.
        let mut job = f.flag(&flag(2), 3, &words, &list()).unwrap();
        assert!(f.early(&mut job, skip("2"), &words).is_none());
        assert!(f.made(&job, haiku(vec![Change::Skip { task: "2".into() }])).unwrap().unwrap().changes.is_empty());
        // What is asked for after it is read as ever.
        let mut job = f.flag(&flag(6), 7, &words, &list()).unwrap();
        assert!(f.early(&mut job, None, &words).is_none());
        assert_eq!(f.made(&job, haiku(vec![add()])).unwrap().unwrap().changes, [add()]);
    }

    /// Takes every stretch for talk until it is told that it is a request.
    struct Doubts;
    impl Ask for Doubts {
        fn read(&self, s: &Stretch, _: &List) -> Result<Reading, String> {
            let changes = if s.sure { vec![Change::Add { id: "a".into(), titles: vec!["Work it out".into()], draft: false }] } else { vec![] };
            Ok(Reading { changes, unfinished: false, ms: 1, reply: String::new(), linked: None })
        }
    }

    #[test]
    fn what_jev_is_sure_is_new_work_is_never_lost_as_talk() {
        let words = |_: usize, _: usize| "can you help me figure that out".to_string();
        let flag = Flag { id: 1, start: 0, end: 6, text: words(0, 7), grew: false, seen: 7 };
        for (sure, adds) in [(0.95, 1), (0.5, 0)] {
            let mut f = Follow::with_reader(Arc::new(Doubts));
            let mut job = f.flag(&flag, 7, &words, &list()).unwrap();
            let l = link::Linking { kind: Some(("new".into(), sure)), finished: 0.9, ..Default::default() };
            assert!(f.early(&mut job, Some(Ok((None, l))), &words).is_none(), "Haiku words it");
            let read = job.read(&Doubts);
            assert_eq!(f.made(&job, read).unwrap().unwrap().changes.len(), adds, "{sure}");
        }
    }

    #[test]
    fn an_instruction_a_task_already_has_is_not_given_again() {
        let mut l = list();
        l.tasks[1].instructions.push("For the dentist, it has to take my insurance.".into());
        let i = |task: &str, text: &str| Change::Instruct { task: task.into(), text: text.into() };
        let kept = without_copies(vec![i("b2", "it has to take my insurance"), i("b2", "Saturdays only"), i("a1", "it has to take my insurance")], &l);
        assert_eq!(kept, vec![i("b2", "Saturdays only"), i("a1", "it has to take my insurance")]);
    }

    #[test]
    fn replies_become_changes() {
        let mut id = || "x".to_string();
        let reply = r#"Here: {"changes": [{"do": "skip", "task": 2}, {"do": "add", "titles": ["Check the weather", " "]}, {"do": "move", "task": 9, "to": "first"}, {"do": "rename", "task": 1, "title": "Archive old mail"}], "unfinished": false}"#;
        let (c, unfinished) = parse(reply, &list(), &mut id).unwrap();
        assert!(!unfinished);
        assert_eq!(
            c,
            vec![
                Change::Skip { task: "b2".into() },
                Change::Add { id: "x".into(), titles: vec!["Check the weather".into()], draft: false },
                Change::Rename { task: "a1".into(), title: "Archive old mail".into() },
            ]
        );
    }

    #[test]
    fn the_memorys_changes_are_read() {
        let mut id = || "x".to_string();
        let reply = r#"{"changes": [{"do": "ask", "text": "Which window should I close?"}, {"do": "remember", "about": "calculator", "text": "Open the calculator in advanced mode.", "task": 1}, {"do": "remember", "about": "notes", "text": "Notes are in Obsidian."}, {"do": "forget", "record": 3}, {"do": "recall", "about": ""}]}"#;
        let (c, _) = parse(reply, &list(), &mut id).unwrap();
        assert_eq!(
            c,
            vec![
                Change::Ask { text: "Which window should I close?".into() },
                Change::Remember { about: "calculator".into(), text: "Open the calculator in advanced mode.".into(), task: Some("a1".into()) },
                Change::Remember { about: "notes".into(), text: "Notes are in Obsidian.".into(), task: None },
                Change::Forget { record: "3".into() },
                Change::Recall { about: String::new() },
            ]
        );
    }

    #[test]
    fn a_question_is_unchanged_when_the_memory_adds_nothing() {
        let f = Flag { id: 1, start: 0, end: 3, text: "check the weather".into(), grew: false, seen: 4 };
        let s = Stretch { flag: f, before: String::new(), after: String::new(), last: false, sure: false };
        let none: Remembers = Arc::new(|_| None);
        assert_eq!(question_with(&s, &list(), Some(&none)), question(&s, &list()));
        let some: Remembers = Arc::new(|_| Some(json!({ "memory": ["window \"Calculator\""] })));
        assert_eq!(question_with(&s, &list(), Some(&some))["memory"][0], "window \"Calculator\"");
    }

    #[test]
    fn adds_never_copy_the_list() {
        let add = |t: &[&str]| Change::Add { id: "x".into(), titles: t.iter().map(|s| s.to_string()).collect(), draft: false };
        assert_eq!(without_copies(vec![add(&["find a dentist", "Call the plumber"])], &list()), vec![add(&["Call the plumber"])]);
        assert_eq!(without_copies(vec![add(&["Find a dentist"])], &list()), vec![]);
    }

    #[test]
    fn unfinished_only_when_nothing_else() {
        let mut id = || "x".to_string();
        assert_eq!(parse(r#"{"changes": [], "unfinished": true}"#, &list(), &mut id), Some((vec![], true)));
        assert!(parse("not json", &list(), &mut id).is_none());
    }

    #[test]
    fn the_question_numbers_tasks_and_names_the_current_one() {
        let f = Flag { id: 1, start: 0, end: 1, text: "skip that".into(), grew: false, seen: 2 };
        let q = question(&Stretch { flag: f, before: String::new(), after: String::new(), last: false, sure: false }, &list());
        assert_eq!(q["working_now"], 1);
        assert_eq!(q["tasks"][1]["number"], 2);
        assert_eq!(q["stretch"], "skip that");
    }

    /// Stands in for Haiku as it read run 1 of the Task-16 rehearsal: its
    /// first answer of the session is a wrong "unfinished". After that it
    /// adds one task per "add a task to …" whose words are complete, and
    /// finds a stretch unfinished when its last word breaks off.
    #[derive(Default)]
    struct FirstUnfinished(Mutex<usize>);

    impl Ask for FirstUnfinished {
        fn read(&self, s: &Stretch, list: &List) -> Result<Reading, String> {
            let n = std::mem::replace(&mut *self.0.lock().unwrap(), 1);
            let text = s.flag.text.as_str();
            let dangling = ["in", "honestly"].iter().any(|w| text.ends_with(w));
            let reply = if n == 0 || (dangling && !s.last) {
                json!({ "changes": [], "unfinished": true })
            } else {
                let titles: Vec<String> = text
                    .split("add a task to ")
                    .skip(1)
                    .map(|t| t.split(" so ").next().unwrap().split(" and ").next().unwrap().to_string())
                    .filter(|t| !t.ends_with(" in"))
                    .collect();
                json!({ "changes": titles.iter().map(|t| json!({ "do": "add", "titles": [t] })).collect::<Vec<_>>() })
            };
            let reply = reply.to_string();
            let (changes, unfinished) = parse(&reply, list, &mut add_id).unwrap();
            Ok(Reading { changes, unfinished, ms: 0, reply, linked: None })
        }
    }

    /// Feeds `events` to [`run`], each after its pause in milliseconds, and
    /// gives what went out: the flag's id (0 for an utterance's end) and
    /// each add's titles, a retitle's titles marked so, or "unfinished" or
    /// "talk" for a reading that changed nothing.
    fn outputs(said: &str, reader: Arc<dyn Ask>, events: Vec<(u64, Event)>) -> Vec<(u32, String)> {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for (pause, ev) in events {
                std::thread::sleep(Duration::from_millis(pause));
                tx.send(ev).unwrap();
            }
        });
        let words: Vec<String> = said.split(' ').map(str::to_string).collect();
        let n = words.len();
        let text = move |a: usize, b: usize| words[a.min(n)..b.min(n)].join(" ");
        let mut got = vec![];
        let mut follow = Follow::with_reader(reader);
        let empty = List { tasks: vec![], current: None, working: vec![] };
        run(rx, &mut follow, &text, &|| n, &|| None, &|| empty.clone(), &mut |ev, r| {
            let id = match ev {
                Event::Flag(f) => f.id,
                Event::Heard(_) => 0,
            };
            let r = r.unwrap();
            if r.changes.is_empty() {
                got.push((id, if r.unfinished { "unfinished" } else { "talk" }.to_string()));
            }
            for c in r.changes {
                got.push((id, match c {
                    Change::Add { titles, .. } => titles.join(", "),
                    Change::Retitle { titles, .. } => format!("retitle: {}", titles.join(", ")),
                    other => format!("{other:?}"),
                }));
            }
        });
        got
    }

    fn span(words: &[&str], phrase: &str) -> (usize, usize) {
        let p: Vec<&str> = phrase.split(' ').collect();
        let start = words.windows(p.len()).position(|w| w == p.as_slice()).unwrap();
        (start, start + p.len() - 1)
    }

    #[test]
    fn a_stretch_left_unfinished_is_read_a_last_time_and_never_joins_a_later_one() {
        // Run 1 of the Task-16 rehearsal: the photos request read as unfinished, a
        // follow-up over the talk after it read as unfinished too, and then the
        // weather request said later carried the photos task under its own flag.
        let said = "add a task to sort the photos from the trip so I was telling my sister about the long drive home and honestly add a task to look up the weather in boston and the traffic was terrible";
        let words: Vec<&str> = said.split(' ').collect();
        let flag = |id, phrase: &str| {
            let (start, end) = span(&words, phrase);
            Event::Flag(Flag { id, start, end, text: phrase.into(), grew: false, seen: end + 1 })
        };
        let (_, photos) = span(&words, "the trip");
        let (_, honestly) = span(&words, "and honestly");
        let (_, boston) = span(&words, "in boston");
        let got = outputs(said, Arc::new(FirstUnfinished::default()), vec![
            (0, flag(1, "add a task to sort the photos from the trip")),
            (0, Event::Heard(photos + 1)),
            (400, Event::Heard(honestly + 1)),
            (400, flag(2, "add a task to look up the weather in")),
            (700, flag(2, "add a task to look up the weather in boston")),
            (0, Event::Heard(boston + 1)),
        ]);
        let made: Vec<&(u32, String)> = got.iter().filter(|(_, c)| c != "unfinished").collect();
        assert_eq!(
            made,
            [&(1, "sort the photos from the trip".to_string()), &(2, "look up the weather in boston".to_string())],
            "each request is made once, under its own flag, and nothing is retitled: {got:?}"
        );
        assert_eq!(got[0], (1, "unfinished".to_string()), "the unfinished reading is shown, not dropped: {got:?}");
    }

    #[test]
    fn a_stretch_still_unfinished_when_the_talk_runs_on_is_read_a_last_time() {
        let said = "add a task to sort the photos from the trip so I was telling my sister about the long drive home and the traffic was terrible the whole way and then we stopped for gas near the bridge and it rained";
        let words: Vec<&str> = said.split(' ').collect();
        let (start, end) = span(&words, "add a task to sort the photos from the trip");
        let got = outputs(said, Arc::new(FirstUnfinished::default()), vec![
            (0, Event::Flag(Flag { id: 1, start, end, text: words[start..=end].join(" "), grew: false, seen: end + 1 })),
            (0, Event::Heard(end + 1)),
            (300, Event::Heard(words.len())),
        ]);
        assert_eq!(got, [(1, "unfinished".to_string()), (1, "sort the photos from the trip".to_string())]);
    }

    /// Stands in for Haiku when it reads a request as unfinished, then the
    /// request with the talk after it as talk: only a last reading adds.
    #[derive(Default)]
    struct TalkUntilLast(Mutex<usize>);

    impl Ask for TalkUntilLast {
        fn read(&self, s: &Stretch, list: &List) -> Result<Reading, String> {
            let n = std::mem::replace(&mut *self.0.lock().unwrap(), 1);
            let reply = match (n, s.last) {
                (0, _) => json!({ "changes": [], "unfinished": true }),
                (_, false) => json!({ "changes": [] }),
                (_, true) => json!({ "changes": [{ "do": "add", "titles": [s.flag.text.trim_start_matches("add a task to ").split(" so ").next()] }] }),
            }
            .to_string();
            let (changes, unfinished) = parse(&reply, list, &mut add_id).unwrap();
            Ok(Reading { changes, unfinished, ms: 0, reply, linked: None })
        }
    }

    #[test]
    fn a_follow_up_that_finds_only_talk_leaves_the_stretch_for_its_last_reading() {
        let said = "add a task to sort the photos from the trip so I was telling my sister about the drive home add a task to call the garage";
        let words: Vec<&str> = said.split(' ').collect();
        let flag = |id, phrase: &str| {
            let (start, end) = span(&words, phrase);
            Event::Flag(Flag { id, start, end, text: phrase.into(), grew: false, seen: end + 1 })
        };
        let (_, home) = span(&words, "drive home");
        let got = outputs(said, Arc::new(TalkUntilLast::default()), vec![
            (0, flag(1, "add a task to sort the photos from the trip")),
            (300, Event::Heard(home + 1)),
            (300, flag(2, "add a task to call the garage")),
        ]);
        assert_eq!(got[..3], [(1, "unfinished".to_string()), (0, "talk".to_string()), (1, "sort the photos from the trip".to_string())], "{got:?}");
    }

    /// Finds the first request unfinished, then reads a follow-up as talk
    /// unless it runs on into the soup request, when it adds both, slowly.
    #[derive(Default)]
    struct ReadsOnIntoTheNext(Mutex<usize>);

    impl Ask for ReadsOnIntoTheNext {
        fn read(&self, s: &Stretch, list: &List) -> Result<Reading, String> {
            let n = std::mem::replace(&mut *self.0.lock().unwrap(), 1);
            let text = s.flag.text.as_str();
            let reply = if n == 0 {
                json!({ "changes": [], "unfinished": true })
            } else if s.last || text.starts_with("add a task to look") && !text.contains("soup") {
                json!({ "changes": [{ "do": "add", "titles": ["look up the weather"] }] })
            } else if text.starts_with("add a task to look") {
                std::thread::sleep(Duration::from_millis(300));
                json!({ "changes": [{ "do": "add", "titles": ["look up the weather", "find soup"] }] })
            } else {
                json!({ "changes": [{ "do": "add", "titles": ["find soup"] }] })
            }
            .to_string();
            let (changes, unfinished) = parse(&reply, list, &mut add_id).unwrap();
            Ok(Reading { changes, unfinished, ms: 0, reply, linked: None })
        }
    }

    #[test]
    fn a_follow_up_that_reads_into_a_later_flag_gives_those_words_up() {
        let said = "add a task to look up the weather in boston and the traffic was bad also add a task to find soup";
        let words: Vec<&str> = said.split(' ').collect();
        let (start, end) = span(&words, "add a task to find soup");
        let got = outputs(said, Arc::new(ReadsOnIntoTheNext::default()), vec![
            (0, Event::Flag(Flag { id: 1, start: 0, end: 8, text: "add a task to look up the weather in".into(), grew: false, seen: 9 })),
            (300, Event::Heard(words.len())),
            (0, Event::Flag(Flag { id: 2, start, end, text: "add a task to find soup".into(), grew: false, seen: end + 1 })),
        ]);
        let made: Vec<&(u32, String)> = got.iter().filter(|(_, c)| c != "unfinished").collect();
        assert_eq!(made, [&(1, "look up the weather".to_string()), &(2, "find soup".to_string())], "{got:?}");
    }

    /// Reads a list announced and then named across a pause: the named
    /// titles in order, unfinished while none is named. The weather reading
    /// takes half a second and the alarm reading most of one, so the stretch
    /// grows while they are out.
    struct SlowListReader;

    impl Ask for SlowListReader {
        fn read(&self, s: &Stretch, list: &List) -> Result<Reading, String> {
            let text = s.flag.text.as_str();
            let titles: Vec<&str> = ["check the weather for saturday", "set an alarm for seven", "order more paper"].into_iter().filter(|t| text.contains(t)).collect();
            if text.ends_with("saturday") {
                std::thread::sleep(Duration::from_millis(500));
            } else if text.ends_with("seven") {
                std::thread::sleep(Duration::from_millis(800));
            }
            let reply = if titles.is_empty() { json!({ "changes": [], "unfinished": true }) } else { json!({ "changes": [{ "do": "add", "titles": titles }] }) }.to_string();
            let (changes, unfinished) = parse(&reply, list, &mut add_id).unwrap();
            Ok(Reading { changes, unfinished, ms: 0, reply, linked: None })
        }
    }

    #[test]
    fn a_reading_begun_while_an_earlier_one_is_out_never_adds_its_words_again() {
        // The "add three across a split" sample: the paper reading began after the
        // weather reading was made but before the alarm reading was, read only the
        // words after the weather, and added the alarm a second time.
        let said = "add three tasks check the weather for saturday set an alarm for seven and order more paper";
        let words: Vec<&str> = said.split(' ').collect();
        let grown = |phrase: &str| {
            let (_, end) = span(&words, phrase);
            Event::Flag(Flag { id: 1, start: 0, end, text: words[..=end].join(" "), grew: true, seen: end + 1 })
        };
        let got = outputs(said, Arc::new(SlowListReader), vec![
            (0, grown("three tasks")),
            (700, grown("for saturday")),
            (450, grown("for seven")),
            (450, grown("more paper")),
            (0, Event::Heard(words.len())),
        ]);
        let adds = got.iter().filter(|(_, c)| c != "unfinished" && !c.starts_with("retitle")).count();
        assert_eq!(adds, 1, "one add, retitled as the list grows: {got:?}");
        assert_eq!(got.last().unwrap().1, "retitle: check the weather for saturday, set an alarm for seven, order more paper", "{got:?}");
    }
}
