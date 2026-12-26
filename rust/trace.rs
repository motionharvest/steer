//! The trace: a tree of what is being talked about, revised as the person talks.
//!
//! Topics are at the top and their details below them. Two things change it:
//!
//! - What the person says. Haiku reads the newest words against the tree as it
//!   stands and answers with small changes: add, set, drop, done, or link an
//!   item to a task. While the trace shows, words still being spoken are read
//!   too, so the tree follows along; each reading may only change what differs.
//!   While it is closed, finished words are read all the same, so a task starts
//!   with the details said before it and opening shows the talk so far. While
//!   Steer is paused nothing is read.
//! - The worker's list. An item linked to a task is marked done when that task
//!   ends, straight from the list with no model in between, and its notes with
//!   it, as is what the task found, which is written below it. It stays until the
//!   person acknowledges it, and no reading, drop or tidying by itself takes it
//!   off (see [`Act::Acknowledge`]). A skipped task's item goes. The list also says
//!   which tasks are being worked on now; the others wait.
//!
//! A reading never starts work: only the command path adds tasks, and a reading
//! links them to the ideas they came from. When the person drops an idea that
//! is already being worked on, the trace has the worker skip it.
//!
//! Asking to start on a topic by its name starts its whole list (see
//! [`Trace::start`]): every item there that is something to do gets a task of
//! its own, linked to it as it is made, and what is said twice is done once.
//!
//! A call that is over becomes a topic too (see [`Trace::call`]), with who agreed
//! to do what. Those are ideas like the others: what the user agreed to can be
//! started by asking, and what somebody else did is never work here.
//!
//! The whole tree goes to the panel after each change, as a `trace` event; the
//! panel works out what is new, changed or gone and moves it.

use crate::agreed::{self, Reading};
use crate::haiku::{first, Haiku};
use crate::size::{self, Size};
use crate::transcript::{time_of_day, Transcript, Who};
use crate::worker::{Status, Task};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

mod organize;

/// Utterances kept until a reading takes them, and unplaced tasks shown to a reading.
const KEPT: usize = 40;
const KEPT_TASKS: usize = 15;
/// Words an unfinished utterance must grow by before it is read again.
const GROWN: usize = 5;
/// The deepest an item goes: a topic, its idea, a request that came of it, and
/// that request's detail.
const DEPTH: usize = 4;
const LIMIT: Duration = Duration::from_secs(12);
/// The label of what a task found.
pub(crate) const FOUND: &str = "Found";

/// What a reading is told about the items that somebody else agreed to do.
const OWED: &str = "these items are what the named somebody agreed to do. Use done on one when the person says that it was done or has come, and never when it is only expected, late or asked after.";

const PROMPT: &str = r#"You keep a small outline of what one person is talking about while they talk to their computer assistant. You get the outline as it stands, the assistant's tasks, and the newest words. Answer with the changes that bring the outline up to date.

The outline has topics at the top, such as "Camping trip" or "Workshop slides". Below a topic go its ideas and requests, such as "Bring a canoe" or "Find a campsite", and its details. Below an idea or request go its own details, and what it is made of. Four levels are the most.

It maps the whole conversation, not only what the assistant is asked to do: ideas, choices being weighed and details all go in, as they are said. Writing something in the outline starts no work.

Rules:
- Something to make, change, fix or add is an item with no label that starts with a verb, never a detail or a note, also when it is said as a wish or a fault: "the title should be bigger" is "Make the title bigger", "the search is broken" is "Fix the search". What the thing that a request looks for or makes should be like is a detail of that request instead, below it: "it should allow dogs too", said of the campsite to be found, is "Needs: Dogs allowed" below "Find a campsite", also when that is done already.
- A topic names a thing, a project or an event, never something to do: "Notes app", not "Add dark mode" or "Finish the notes app setup". When the words say what an idea or request belongs to ("for the notes app, I want...", "the notes app needs...", "a dark mode for the notes app"), that is its topic, and everything said of it goes below that one topic, also a part of it ("the settings page"), and also when it was said in between other things. Make the topic first when it is not there yet.
- Item text is short: two to five words, in the person's own terms, with no full stop. A request starts with a verb.
- An idea is something that could be done, made or chosen, such as "Rent bikes" or "Photo at the top". It has no label, and neither has a topic or a request.
- A detail says something about the item it goes under, and has a one-word label: "When" (a day, date or clock time), "Length" (how long it takes: "about half an hour" is never "When"), "Where", "Price", "Needs", "Item", "Who", "Note". Put it under the very item it is about: a month said of one idea goes below that idea, not beside it.
- Something to leave as it is ("keep the calendar and the music open", "don't touch the old photos") is no request and no idea, but one detail of the work it limits, however many things it names: "Note: Keep the calendar and music open" below "Close the other windows", or below the topic when no such request is there.
- When the person changes a detail, such as another day, use set on the item that is there. Never add a second version of the same thing. Two choices still being weighed ("by the lake, or in the mountains") are two items, beside each other, never one item that holds both ("Lake or mountains"), since either may be given up.
- One idea is one item: "page numbers in the export" is "Add page numbers to the export", and adds no item for an export of its own.
- Words that name no other topic belong to the topic in hand: after "the notes app needs a dark mode", "and the export should have page numbers" is about the notes app too, and Export is no topic of its own.
- When they come back to a topic, use the topic that is there.
- When they ask for an idea that is there to be done ("go ahead and reserve that canoe"), it stays the same item in the same place, with its details: use set to make its words say what is asked. Never add a second item for it.
- TASKS are what the assistant is doing. A task marked "unplaced" must be linked: to the idea or request it came from, with "link", giving "text" when its words should now say what is being done ("Bring a canoe" becomes "Reserve a canoe"); or, when it is only one part of an idea (an invitation for a quiz night, when "Quiz night" is there), to a new item below that idea, which keeps its words; or, when no item says it, to a new item, with "add" and "task", under the topic it belongs to. A topic is never linked itself. Go by what the task is about, not by what was talked of last: link it only to an item, and put it only under a topic, that shares its subject, and give it a topic of its own when none does. Only a task in TASKS makes an item a task: an idea that is only talked about stays an idea, and a task about something else is never linked to it.
- Asking to start or work on a topic that is there ("start working on the slides", "do the whole garden list") adds and changes nothing: the assistant starts what is on its list.
- Use done only when the person says that they themselves finished a thing, or that a whole topic is finished. The assistant's tasks are crossed out without you.
- Use drop when they take a thing back ("forget the mountains", "no bikes", "scrap that", "we're not doing the party after all"). "That" or "it" is what they were just talking about. Drop the one item that names all of what they gave up: the topic when it is the whole topic. Everything below it goes too, and its work stops when it was a task, so drop only what they plainly gave up. A task elsewhere whose own words show that it was for what they gave up is dropped as well, with its own drop: "Find a cabin (task 1: Find a cabin in the mountains)" goes with the mountains, and a task for the lake stays.
- These are no reason to drop: doubt ("I'm not sure about the bikes", "the canoe might be too much"), having forgotten something ("I forgot the tent"), "forget it" or "never mind" about something that is not in the outline, and another person's words. When they swap one thing for another ("not a campsite, a cabin"), use set on the item that is there, and its work goes on.
- Leave out filler, half sentences whose meaning is not clear yet, words to a person in the room that are about nothing in particular, and remarks about the assistant or this outline itself.
- NEW WORDS may still be going on, and part of them may already be in the outline from an earlier reading. Change only what differs. EARLIER words are there for context alone: add nothing from them.

Answer with one JSON object and nothing else:
{"ops":[ ... ], "about":"3"}
"about" is the item, by its number or its new name, that NEW WORDS end on, even when nothing changes; leave it out when they are about nothing in the outline, or are only a short word such as "yes" or "go ahead".
Each op is one of:
{"op":"add","as":"a","under":"3","label":"When","text":"Friday","task":7}   "as" is a new name for later ops to put things under; "under" is an item number or such a name, left out for a topic; "label" and "task" only when they apply
{"op":"set","id":"4","text":"Saturday"}
{"op":"link","id":"4","task":7,"text":"Reserve a canoe"}   "text" only when the words change
{"op":"done","id":"4"}
{"op":"drop","id":"4"}
When nothing changes, "ops" is [].

Example. OUTLINE: (empty). TASKS: (none). NEW WORDS: "I want to plan a camping trip for next Friday up by the lake find me a campsite with a fire pit"
{"ops":[{"op":"add","as":"a","text":"Camping trip"},{"op":"add","under":"a","label":"When","text":"Next Friday"},{"op":"add","under":"a","label":"Where","text":"By the lake"},{"op":"add","as":"b","under":"a","text":"Find a campsite"},{"op":"add","under":"b","label":"Needs","text":"Fire pit"}],"about":"b"}

Example. OUTLINE: "1 Garden". TASKS: (none). NEW WORDS: "maybe a pond at the back or just a bird bath and um the roses could go in around October"
{"ops":[{"op":"add","as":"a","under":"1","text":"Dig a pond"},{"op":"add","under":"a","label":"Where","text":"At the back"},{"op":"add","under":"1","text":"Bird bath"},{"op":"add","as":"b","under":"1","text":"Plant roses"},{"op":"add","under":"b","label":"When","text":"October"}],"about":"b"}

Example. OUTLINE: (empty). TASKS: (none). NEW WORDS: "for the notes app I want the search to find old notes too and we still have to finish the setup"
{"ops":[{"op":"add","as":"a","text":"Notes app"},{"op":"add","under":"a","text":"Search old notes"},{"op":"add","as":"b","under":"a","text":"Finish the setup"}],"about":"b"}

Example. OUTLINE: "1 Garden", "  2 Build a raised bed", "    3 Needs: Cedar boards", "  4 Plant tomatoes". TASKS: "6 unplaced: Build a raised bed from cedar". NEW WORDS: "yes let's do that, go ahead and build the bed"
{"ops":[{"op":"link","id":"2","task":6}],"about":"2"}"#;

const START: &str = r#"A person asked their computer assistant to start on one topic of the outline you get, which means to do its whole list. Each line is an item with its number. Decide what the pieces of work are.

- Every item that is something to do, make, find, fix or decide on is a piece of work, wherever it stands, also below another item. An idea counts: the person has now asked for all of them.
- Items that say the same thing, in the same or other words, are one piece, also when one says it more exactly ("Terminal-style dark theme" and "Dark mode") or names the fault that the other mends ("Save the settings" and "Fix the settings page", which does not save). Ask of each two items: would doing one leave nothing to do for the other? Then they are one, and its title holds what both say: name one of them as "item" and the rest in "same". When one of them already has a task, name that one as "item".
- An item that asks for a change is work whatever its label: "Note: Bigger title" is "Make the title bigger".
- A fact, a reason, a choice already made, or a labelled detail that asks for no change (When, Where, Price, Needs and the like) is no work of its own. It belongs to the pieces beside or above it, and goes in "leave".
- An item to keep, leave or not touch something as it is ("Keep the calendar open") asks for nothing to be done: "leave".
- Under a call, "You" is the person, and what "You" agreed to do is work. What anybody else there agreed to do is theirs, not work: "leave".
- An item below another that only says how, with what or for whom that other is done ("Photos from last year" below "Add a photo page") is a detail of it, with or without a label: "leave".
- An item that only groups the items below it is no work of its own either: "leave".
- An item with a task already, or one that is done or stopped, needs nothing, unless others repeat it.
- "title" is the whole request for one agent that sees nothing but the outline: short and imperative, naming the topic when the item alone would not say what it is about, and adding nothing the outline does not say. "Dark mode" under "Notes app" is "Add a dark mode to the notes app".
- "size" is how much thought the whole list calls for, taken together. "large": its open pieces make up one bigger thing and have to fit each other, as with an app, a site, slides or a report, or a plan with many sides; the more pieces that hang together, the sooner it is large, and six or more nearly always are. "change": a few pieces that each take some care but hardly touch one another. "quick": errands, or things to open, look up or send, however many.
- Only when nothing in the topic is something to do, and none of it has a task, make the topic itself the one piece: its own number as "item", and what the person asked for as "title".

Account for every item. Answer with one JSON object and nothing else:
{"tasks":[{"item":3,"title":"Add a dark mode to the notes app","same":[7]}],"leave":[4,5],"size":"change"}"#;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Item {
    id: u32,
    under: Option<u32>,
    label: String,
    text: String,
    /// The person said it is finished; a linked task says so by its status.
    done: bool,
    task: Option<u32>,
    /// The finished task above it that it is a note of, and is crossed out with.
    covered: Option<u32>,
    /// Said of something that was finished by then. It keeps that open, even as
    /// a detail, until work there ends again or the person says it is done.
    late: bool,
    /// The person asked for everything below it: finished once all its tasks
    /// are. Holds the newest item's number then; later ideas are still open.
    started: Option<u32>,
    /// Set aside by the person: nothing in it is worked on until they resume it.
    frozen: bool,
    /// It was frozen when its topic was started, and so was left out of that.
    left_out: bool,
    /// Its task was running or waiting when Steer closed, and waits for the
    /// person to resume it or say "go ahead".
    paused: bool,
    /// Where on a call it was said.
    spoken: Option<Spoken>,
}

/// A place in a call's transcript, and whose words are there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Spoken {
    call: PathBuf,
    line: u32,
    /// When it was said, as a clock shows it.
    clock: String,
    who: Who,
}

impl Item {
    /// Whether it says something to do or a topic, and no detail. What the user
    /// agreed to on a call is one, though it is labelled; what others did is not.
    fn idea(&self) -> bool {
        self.label.is_empty() || self.agreed(true)
    }

    /// Whether what it is in stays open for it: something to do, or what
    /// was said once it was finished, or what somebody else still owes the user, though that is never the user's work.
    fn owed(&self) -> bool {
        self.idea() || self.late || self.agreed(false)
    }

    /// Whether the user, or else somebody else, agreed to it on a call.
    fn agreed(&self, me: bool) -> bool {
        !self.label.is_empty() && self.spoken.as_ref().is_some_and(|s| (s.who == Who::Me) == me)
    }
}

/// What the menu on an item does, to it and everything under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Act {
    /// The person has seen that it is done: it goes. On a topic, everything in
    /// it that is done.
    Acknowledge,
    /// What is still to be done goes. What is done stays to be acknowledged,
    /// unless it is the very item this is said of.
    Remove,
    /// Freezes them: their work stops, and they stay in the tree until Resume.
    Stop,
    Resume,
}

/// An idea or a request of the tree, with what else names it.
#[derive(Debug, Clone, PartialEq)]
pub struct Spot {
    pub item: u32,
    pub task: Option<u32>,
    /// The topic it stands under; empty for a topic itself.
    pub topic: String,
    pub text: String,
    /// The details below it, and below those.
    pub notes: Vec<String>,
}

/// The tree and the tasks it is drawn against.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Tree {
    items: Vec<Item>,
    next: u32,
    /// The topic last added to or changed.
    now: Option<u32>,
    /// Every task seen: its words, and whether it is done.
    tasks: BTreeMap<u32, (String, bool)>,
    /// The tasks being worked on now.
    active: HashSet<u32>,
    /// Tasks tidied away or taken back, which are not placed again.
    gone: HashSet<u32>,
    /// Tasks whose items the person dropped while they were being worked on.
    stops: Vec<u32>,
    /// Tasks the worker was told to freeze.
    held: HashSet<u32>,
    /// The tasks that were skipped, which are over without being done.
    given_up: HashSet<u32>,
    /// What tasks found, until each has an item to go under.
    found: HashMap<u32, String>,
    /// What each task was told since it was asked for; the worker's list has it.
    #[serde(skip)]
    told: BTreeMap<u32, Vec<String>>,
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// A label written into the text, as in "Note: Two seats", taken out of it. It
/// becomes the label when there is none; otherwise that of the item is right.
fn apart(label: &str, text: &str) -> (String, String) {
    const LABELS: &[&str] = &["Note", "Needs", "Step", "When", "Where", "Who", "Price", "Length", "Item"];
    let (mut label, mut text) = (label.to_string(), text.trim());
    while let Some((l, rest)) = text.split_once(": ").filter(|(l, _)| same(l, &label) || LABELS.iter().any(|k| same(l, k))) {
        if label.is_empty() {
            label = l.trim().into();
        }
        text = rest.trim();
    }
    (label, text.into())
}

/// The words of `text` that say what it is about: no short or common words,
/// and no days, which many topics share.
fn subject(text: &str) -> Vec<String> {
    const COMMON: &[&str] = &[
        "about", "after", "again", "another", "before", "find", "from", "good", "have", "into", "just", "like", "make", "more", "most", "need", "needs", "next", "online", "open", "over", "some", "that", "their", "them", "then", "there",
        "these", "they", "thing", "this", "those", "with", "write", "your", "today", "tomorrow", "tonight", "week", "weekend", "month", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday",
    ];
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 3 && !COMMON.contains(w)).map(stem).collect()
}

/// What a task is about: its first word is what to do, and says nothing of it.
fn subject_of(task: &str) -> Vec<String> {
    subject(task.split_once(' ').map_or("", |w| w.1))
}

/// A word without its ending, so "shelves" is "shelf" and "camping" is "camp".
pub(crate) fn stem(word: &str) -> String {
    if let Some(w) = word.strip_suffix("ves") {
        return format!("{w}f");
    }
    ["ing", "s"].iter().find_map(|e| word.strip_suffix(e)).filter(|w| w.chars().count() > 3).unwrap_or(word).to_string()
}

impl Tree {
    fn get(&self, id: u32) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    fn children(&self, id: Option<u32>) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(move |i| i.under == id)
    }

    fn depth(&self, id: u32) -> usize {
        1 + self.get(id).and_then(|i| i.under).map_or(0, |u| self.depth(u))
    }

    fn root(&self, id: u32) -> u32 {
        self.get(id).and_then(|i| i.under).map_or(id, |u| self.root(u))
    }

    /// The tasks whose items are in another topic than `topic`.
    fn elsewhere(&self, topic: u32) -> Vec<u32> {
        self.items.iter().filter(|i| self.root(i.id) != topic).filter_map(|i| i.task).collect()
    }

    /// Whether an item is finished. One with ideas or requests below it is as
    /// soon as each of those is, and opens again when something new goes there;
    /// details, such as When or Found, count for nothing, and what somebody else
    /// agreed to on a call counts until the person says it was done. One with a task of
    /// its own needs that done as well, and its notes go with it (see `cover`).
    fn done(&self, i: &Item) -> bool {
        let mut below = self.below(i.id).into_iter().filter(|c| c.owed()).peekable();
        let own = self.over(i) || (i.task.is_none() && i.idea() && below.peek().is_some());
        (own && below.all(|c| self.over(c) || (c.task.is_none() && self.done(c)))) || i.started.is_some_and(|last| self.list_done(i.id, last))
    }

    /// Whether an item is a request that was carried out, or work the person said
    /// is done. It stays, marked as done, until they acknowledge it: nothing
    /// else takes it off, and what is still to be done below it changes nothing.
    fn complete(&self, i: &Item) -> bool {
        i.task.is_some_and(|t| self.ended(t) && !self.given_up.contains(&t)) || i.done && i.covered.is_none() && i.owed() && !self.children(Some(i.id)).any(Item::owed)
    }

    /// The person has seen that a request is done. It goes with its notes, and
    /// what it is in goes with the last thing in it. Other work below it stays.
    fn acknowledge(&mut self, id: u32) {
        let Some(under) = self.get(id).map(|i| i.under) else { return };
        let above: Vec<(u32, bool)> = std::iter::successors(under, |u| self.get(*u)?.under).filter_map(|u| self.get(u)).map(|i| (i.id, self.done(i) && !self.complete(i))).collect();
        for c in self.others(id) {
            self.items.iter_mut().filter(|i| i.id == c).for_each(|i| i.under = under);
        }
        self.remove(id);
        for (u, _) in above.into_iter().take_while(|a| a.1) {
            if self.children(Some(u)).any(Item::owed) {
                break;
            }
            self.remove(u);
        }
    }

    /// The nearest items below one that are work of their own, and no notes of it.
    fn others(&self, id: u32) -> Vec<u32> {
        self.children(Some(id)).flat_map(|c| if c.task.is_some() || c.owed() && c.covered.is_none() { vec![c.id] } else { self.others(c.id) }).collect()
    }

    /// Takes an item and what is below it off the tree, but for the requests in
    /// it that are done and not acknowledged, and what those stand under.
    fn give_up(&mut self, id: u32) {
        if self.get(id).is_none_or(|i| self.complete(i)) {
            return;
        }
        let below: Vec<u32> = self.children(Some(id)).map(|c| c.id).collect();
        below.into_iter().for_each(|c| self.give_up(c));
        if self.children(Some(id)).next().is_none() {
            return self.remove(id);
        }
        // Its own work ends, and it is only a heading.
        if let Some(t) = self.items.iter_mut().find(|i| i.id == id).and_then(|i| i.task.take()) {
            if !self.ended(t) {
                self.stops.push(t);
            }
            self.gone.insert(t);
        }
    }

    /// Whether an item's own part is over, whatever is below it: its task is
    /// done, as is the one it is a note of, or the person said it is finished.
    fn over(&self, i: &Item) -> bool {
        !i.late && (i.done || i.covered.is_some() || i.task.is_some_and(|t| self.ended(t)))
    }

    /// Everything below `id`, itself left out.
    fn below(&self, id: u32) -> Vec<&Item> {
        self.children(Some(id)).flat_map(|c| std::iter::once(c).chain(self.below(c.id))).collect()
    }

    /// Whether a started list is finished: it has tasks, each is done, nobody
    /// else owes anything in it, and nothing was added to it since that is not a task yet.
    fn list_done(&self, id: u32, last: u32) -> bool {
        let below = self.below(id);
        let tasks: Vec<_> = below.iter().filter_map(|i| i.task).collect();
        !tasks.is_empty() && tasks.iter().all(|t| self.tasks.get(t).is_some_and(|t| t.1)) && !below.iter().any(|i| (i.id > last || i.left_out || i.agreed(false)) && i.task.is_none() && i.owed() && !self.over(i))
    }

    /// The items whose whole list can be started, for the reading of commands.
    fn topics(&self) -> Vec<Value> {
        let open = |i: &&Item| i.idea() && i.task.is_none() && !self.done(i);
        self.items
            .iter()
            .filter(open)
            .filter_map(|i| {
                let todo: Vec<&str> = self.below(i.id).into_iter().filter(open).map(|c| c.text.as_str()).collect();
                (i.under.is_none() || !todo.is_empty()).then(|| json!({ "topic": i.id, "name": i.text, "holds": todo }))
            })
            .collect()
    }

    /// One item and everything below it, as [`START`] reads it.
    fn list_of(&self, id: u32) -> String {
        let mut out = String::new();
        let mut on = false;
        let mut deep = 0;
        for l in self.lines(true).lines() {
            let d = l.len() - l.trim_start().len();
            let n = l.trim_start().split(' ').next().and_then(|n| n.parse::<u32>().ok());
            if n == Some(id) {
                (on, deep) = (true, d);
            } else if on && d <= deep {
                break;
            }
            if on {
                out.push_str(&l[deep..]);
                if n.and_then(|n| self.get(n)).is_some_and(|i| i.frozen) {
                    out.push_str(" (stopped)");
                }
                out.push('\n');
            }
        }
        out
    }

    /// The work [`START`] found in a list, as items and titles, after folding
    /// what repeats another into it. An item it did not account for is work
    /// too, unless it is a detail, so none is left behind.
    fn plan(&mut self, topic: u32, answer: &str, said: &str) -> Option<Vec<(u32, String)>> {
        // It may have been removed since.
        self.get(topic)?;
        let json = answer.get(answer.find('{')?..=answer.rfind('}')?)?;
        let v: Value = serde_json::from_str(json).ok()?;
        let number = |v: &Value| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()).map(|n| n as u32);
        let here: Vec<u32> = self.below(topic).iter().map(|i| i.id).collect();
        let mut seen: HashSet<u32> = v["leave"].as_array()?.iter().filter_map(number).collect();
        let mut work = vec![];
        for t in v["tasks"].as_array()? {
            let Some(item) = number(&t["item"]).filter(|i| here.contains(i) || *i == topic) else { continue };
            let title = t["title"].as_str().unwrap_or_default().trim().trim_end_matches('.').to_string();
            if !seen.insert(item) && work.iter().any(|(i, _)| *i == item) {
                continue;
            }
            for other in t["same"].as_array().into_iter().flatten().filter_map(number) {
                // Only an item with no task of its own is folded away.
                let thawed = [item, other].iter().all(|i| self.get(*i).is_some_and(|i| !i.frozen));
                if thawed && other != item && here.contains(&other) && seen.insert(other) && self.get(other).is_some_and(|i| i.task.is_none()) && !self.below(other).iter().any(|i| i.id == item) {
                    self.items.iter_mut().filter(|i| i.under == Some(other)).for_each(|i| i.under = Some(item));
                    self.items.retain(|i| i.id != other);
                }
            }
            work.push((item, title));
        }
        for id in here {
            let missed = self.get(id).filter(|i| !seen.contains(&id) && i.idea()).map(|i| i.text.clone());
            work.extend(missed.map(|text| (id, text)));
        }
        // What is frozen is left alone, and stays open.
        for i in &mut self.items {
            i.left_out = i.frozen;
        }
        // What others agreed to on a call is theirs to do, and a call with
        // nothing for the user has no work in it.
        work.retain(|(id, _)| self.get(*id).is_some_and(|i| !i.agreed(false)));
        let any = self.get(topic).is_some_and(|i| i.frozen || i.spoken.is_some() || self.done(i)) || self.below(topic).iter().any(|i| i.task.is_some() || i.frozen);
        work.retain(|(id, _)| self.get(*id).is_some_and(|i| i.task.is_none() && !self.done(i) && !i.frozen));
        // The topic is work itself only when there is no other.
        if any || work.len() > 1 {
            work.retain(|(id, _)| *id != topic);
        }
        if work.is_empty() && !any {
            work.push((topic, said.to_string()));
        }
        for (id, title) in &mut work {
            if title.is_empty() {
                *title = self.get(*id).map(|i| i.text.clone()).unwrap_or_default();
            }
        }
        Some(work)
    }

    /// Whether words for a new item only ask to start on a topic that is there.
    fn asks_to_start(&self, text: &str) -> bool {
        const ASK: &[&str] = &["start", "starting", "begin", "work", "working", "on", "get", "going", "go", "ahead", "with", "do", "the", "all", "of", "continue", "topic", "list", "everything", "and"];
        let words = |t: &str| t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect::<Vec<_>>();
        let said = words(text);
        if !said.first().is_some_and(|w| ASK.contains(&w.as_str())) {
            return false;
        }
        let rest: Vec<_> = said.iter().filter(|w| !ASK.contains(&w.as_str())).collect();
        !rest.is_empty() && self.items.iter().filter(|i| i.label.is_empty() && !self.below(i.id).is_empty()).any(|i| { let name = words(&i.text); rest.iter().all(|w| name.contains(w)) })
    }

    /// Adds a call as a topic of its own, with who agreed to do what below it.
    fn call(&mut self, t: &Transcript, read: Option<&Reading>) {
        let lines = t.lines();
        let name = match read {
            Some(r) if !r.about.is_empty() => format!("Call about {}", r.about),
            _ => "Call".to_string(),
        };
        let topic = self.add(None, "", &name, None);
        self.said(topic, t, lines.first().map_or(0, |l| l.id), t.times().0, Who::Me);
        for a in read.map(|r| &r.agreed[..]).unwrap_or_default() {
            let id = self.add(Some(topic), &agreed::speaker(t, a.who), &a.what, None);
            self.said(id, t, a.line, lines.iter().find(|l| l.id == a.line).map_or(0, |l| l.at), a.who);
            if let Some(when) = &a.when {
                self.add(Some(id), "When", when, None);
            }
        }
        if read.is_none_or(|r| r.agreed.is_empty()) {
            let note = if read.is_some() { "Nobody agreed to do anything" } else { "Could not be read for what was agreed" };
            self.add(Some(topic), "Note", note, None);
        }
        self.now = Some(topic);
    }

    /// Links an item to its place in a call's transcript.
    fn said(&mut self, id: u32, t: &Transcript, line: u32, at: u64, who: Who) {
        if let Some(i) = self.items.iter_mut().find(|i| i.id == id) {
            i.spoken = Some(Spoken { call: t.path().to_path_buf(), line, clock: time_of_day(at), who });
        }
    }

    /// Writes the names a call's voices have now on what they agreed to.
    fn names(&mut self, t: &Transcript) {
        let mut renamed: Vec<(String, String)> = vec![];
        let its = |i: &Item| i.spoken.as_ref().filter(|s| s.call == t.path()).map(|s| s.who);
        for i in self.items.iter_mut().filter(|i| i.agreed(false)) {
            let Some(who) = its(i) else { continue };
            let name = agreed::speaker(t, who);
            if i.label != name {
                renamed.push((std::mem::replace(&mut i.label, name.clone()), name));
            }
        }
        // Only one who agreed to something is known by an old name here, so the
        // others are known by their number: "Send Voice 2 the drawings".
        for l in t.lines() {
            if let Who::Voice(v) = l.who {
                renamed.push((format!("Voice {v}"), agreed::speaker(t, l.who)));
            }
        }
        for i in self.items.iter_mut().filter(|i| its(i).is_some()) {
            for (old, name) in &renamed {
                i.text = whole_word(&i.text, old, name);
            }
        }
    }

    fn unplaced(&self) -> Vec<u32> {
        self.tasks.keys().copied().filter(|t| !self.gone.contains(t) && !self.items.iter().any(|i| i.task == Some(*t))).collect()
    }

    /// Forgets the oldest unplaced tasks past what one reading takes.
    fn trim(&mut self) {
        let u = self.unplaced();
        self.gone.extend(&u[..u.len().saturating_sub(KEPT_TASKS)]);
    }

    fn add(&mut self, under: Option<u32>, label: &str, text: &str, task: Option<u32>) -> u32 {
        // A topic or a task has no label, so words of its own stay as they are.
        let (label, text) = if task.is_some() || under.is_none() { (label.into(), text.into()) } else { apart(label, text) };
        self.next += 1;
        let above = under.and_then(|u| self.get(u));
        let frozen = above.is_some_and(|i| i.frozen);
        // What a task found belongs to its end. Anything else that is said of
        // finished work is new, and opens it again.
        let covered = above.filter(|_| label == FOUND).and_then(|i| i.covered.or(i.task.filter(|t| self.ended(*t))));
        let late = label != FOUND && !label.is_empty() && under.is_some_and(|u| self.past(u));
        self.items.push(Item { id: self.next, under, label, text, task, frozen, covered, late, ..Item::default() });
        self.now = Some(self.root(self.next));
        self.next
    }

    /// Whether an item, or something it is in, is finished, or is a task that
    /// has ended, though something said since keeps it open.
    fn past(&self, id: u32) -> bool {
        self.get(id).is_some_and(|i| self.done(i) || i.task.is_some_and(|t| self.ended(t)) || i.under.is_some_and(|u| self.past(u)))
    }

    /// New words for an item, from the person: what was finished is open again.
    fn say(&mut self, id: u32, text: &str) {
        let late = self.get(id).is_some_and(|i| i.text != text) && self.past(id);
        self.set(id, text);
        if let Some(i) = self.items.iter_mut().find(|i| late && i.id == id) {
            (i.covered, i.late) = (None, !i.label.is_empty() || i.task.is_some());
        }
    }

    fn ended(&self, task: u32) -> bool {
        self.tasks.get(&task).is_some_and(|t| t.1)
    }

    /// The notes of an item's task: all below it that is no task itself, nor
    /// belongs to one that is still to be done.
    fn notes(&self, id: u32) -> Vec<u32> {
        let mut out = vec![];
        for c in self.children(Some(id)).filter(|c| c.task.is_none_or(|t| self.ended(t))) {
            out.extend(c.task.is_none().then_some(c.id));
            out.extend(self.notes(c.id));
        }
        out
    }

    /// Crosses a finished task's notes out with it, and what it found.
    fn cover(&mut self, task: u32) {
        let Some(id) = self.items.iter().find(|i| i.task == Some(task)).map(|i| i.id) else { return };
        let notes = self.notes(id);
        self.items.iter_mut().filter(|i| notes.contains(&i.id)).for_each(|i| (i.covered, i.late) = (i.covered.or(Some(task)), false));
        // What was said of it, or of what it is in, was said before this end.
        let mut up = Some(id);
        while let Some(u) = up {
            self.items.iter_mut().filter(|i| i.id == u || (i.under == Some(u) && !i.label.is_empty())).for_each(|i| i.late = false);
            up = self.get(u).and_then(|i| i.under);
        }
    }

    /// Goes by a task's end, and by its being taken up again: that opens its
    /// notes, and what is above it. What the person finished there stays so.
    fn turned(&mut self, task: u32, was: bool, done: bool) {
        if done && !was {
            self.cover(task);
        } else if was && !done {
            self.items.iter_mut().filter(|i| i.covered == Some(task)).for_each(|i| i.covered = None);
            if let Some(id) = self.items.iter().find(|i| i.task == Some(task)).map(|i| i.id) {
                self.reopen(id);
            }
        }
    }

    /// Something to do in an item means that neither it nor what it is in is
    /// finished, though the person had said so.
    fn reopen(&mut self, id: u32) {
        let mut up = Some(id);
        while let Some(i) = up.and_then(|u| self.items.iter_mut().find(|i| i.id == u)) {
            i.done = false;
            up = i.under;
        }
    }

    /// Takes an item and everything below it off the tree.
    fn remove(&mut self, id: u32) {
        let below: Vec<u32> = self.children(Some(id)).map(|c| c.id).collect();
        for b in below {
            self.remove(b);
        }
        if let Some(i) = self.get(id) {
            if let Some(t) = i.task {
                if self.tasks.get(&t).is_some_and(|t| !t.1) {
                    self.stops.push(t);
                }
                self.gone.insert(t);
            }
        }
        self.items.retain(|i| i.id != id);
        if self.now == Some(id) {
            self.now = None;
        }
    }

    /// Has paused work go on: all of it, or what is at or below one item. What
    /// the person froze themselves stays frozen. True when there was any.
    fn unpause(&mut self, at: Option<u32>) -> bool {
        let here: Option<HashSet<u32>> = at.map(|id| self.below(id).iter().map(|i| i.id).chain([id]).collect());
        let mut any = false;
        for i in self.items.iter_mut().filter(|i| i.paused && here.as_ref().is_none_or(|h| h.contains(&i.id))) {
            (i.paused, any) = (false, true);
        }
        any
    }

    /// Freezes or resumes an item and everything below it.
    fn freeze(&mut self, id: u32, frozen: bool) {
        let all: HashSet<u32> = self.below(id).iter().map(|i| i.id).chain([id]).collect();
        self.items.iter_mut().filter(|i| all.contains(&i.id)).for_each(|i| (i.frozen, i.paused) = (frozen, false));
    }

    /// Comes back after a restart: nothing works, and each unfinished task is
    /// paused in its place, or gets one now if it had none yet.
    fn back(&mut self, tasks: &[crate::worker::Kept]) {
        self.active.clear();
        self.stops.clear();
        // The numbers of tasks that were not kept are given out again, and
        // what is remembered of them is not of the new ones.
        self.gone.retain(|n| tasks.iter().any(|t| t.id == *n));
        self.given_up.retain(|n| tasks.iter().any(|t| t.id == *n));
        self.found.retain(|n, _| tasks.iter().any(|t| t.id == *n));
        for t in tasks {
            // Placing a task afterwards would leave it paused with no mark.
            if !self.gone.contains(&t.id) && !self.items.iter().any(|i| i.task == Some(t.id)) && t.status != Status::Skipped {
                self.tasks.insert(t.id, (t.text.clone(), t.status == Status::Done));
                match self.says(t.id) {
                    Some(item) => self.link(item, Some(t.id)),
                    None => drop(self.add(None, "", t.text.trim_end_matches('.'), Some(t.id))),
                }
            }
            let (was, done) = (self.ended(t.id), t.status == Status::Done);
            self.tasks.entry(t.id).and_modify(|k| k.1 = done).or_insert_with(|| (t.text.clone(), done));
            for i in self.items.iter_mut().filter(|i| i.task == Some(t.id)) {
                i.paused = !i.frozen && (i.paused || t.unfinished());
            }
            self.turned(t.id, was, done);
            // A tree kept before notes were crossed out has its details open.
            for n in self.items.iter().find(|i| done && i.task == Some(t.id)).map(|i| self.notes(i.id)).unwrap_or_default() {
                self.items.iter_mut().filter(|i| i.id == n && !i.label.is_empty() && i.covered.is_none() && !i.late).for_each(|i| i.covered = Some(t.id));
            }
        }
        // An item whose task was not kept is an idea again, unless it was done.
        for i in self.items.iter_mut().filter(|i| i.task.is_some_and(|n| !tasks.iter().any(|t| t.id == n))) {
            i.done |= i.task.and_then(|n| self.tasks.get(&n)).is_some_and(|t| t.1);
            (i.task, i.paused) = (None, false);
        }
        self.tasks.retain(|n, _| tasks.iter().any(|t| t.id == *n));
        self.place_found();
        self.held = self.items.iter().filter(|i| i.frozen || i.paused).filter_map(|i| i.task).filter(|n| !self.tasks[n].1).collect();
    }

    /// The tasks to freeze and to resume, for the worker to go by the tree. An
    /// item may become a task, or be added below another, while it is frozen.
    fn turns(&mut self) -> (Vec<u32>, Vec<u32>) {
        let open = |i: &&Item| !i.done && i.task.and_then(|t| self.tasks.get(&t)).is_some_and(|t| !t.1);
        let tasks = |frozen: bool| self.items.iter().filter(open).filter(move |i| (i.frozen || i.paused) == frozen).filter_map(|i| i.task);
        let want: HashSet<u32> = tasks(true).collect();
        let freeze: Vec<u32> = tasks(true).filter(|t| !self.held.contains(t)).collect();
        let resume: Vec<u32> = tasks(false).filter(|t| self.held.contains(t)).collect();
        self.held = want;
        (freeze, resume)
    }

    /// True when something at or below `id` is a task still to be done.
    fn working(&self, id: u32) -> bool {
        self.get(id).is_some_and(|i| i.task.is_some() && !self.over(i)) || self.children(Some(id)).any(|c| self.working(c.id))
    }

    /// The finished items that can be taken off: a finished note goes with its
    /// task, and nothing goes while work below it is going on.
    fn finished(&self) -> impl Iterator<Item = u32> + '_ {
        self.items.iter().filter(|i| self.done(i) && i.covered.is_none() && !self.working(i.id)).map(|i| i.id)
    }

    fn first_finished(&self) -> Option<u32> {
        self.finished().next()
    }

    /// Removes what is finished, each with everything below it. A finished
    /// item with work still going below it stays, so tidying stops nothing.
    fn tidy(&mut self) {
        // Notes go only with their task, which something new may have opened.
        while let Some(id) = self.first_finished() {
            self.remove(id);
        }
        let ended: Vec<u32> = self.unplaced().into_iter().filter(|t| self.tasks[t].1).collect();
        for t in &ended {
            self.found.remove(t);
        }
        self.gone.extend(ended);
    }

    fn list(&mut self, tasks: &[(u32, String, Status)]) {
        for (id, text, status) in tasks {
            let done = *status == Status::Done;
            if *status == Status::Working {
                self.active.insert(*id);
            } else {
                self.active.remove(id);
            }
            if *status == Status::Skipped {
                // Given up: its item goes, with nothing left to stop. Other
                // work going on below it was not given up, so then the item
                // stays, as an idea.
                self.tasks.insert(*id, (text.clone(), true));
                self.given_up.insert(*id);
                if let Some(i) = self.items.iter().find(|i| i.task == Some(*id)).map(|i| i.id) {
                    if self.working(i) || self.below(i).iter().any(|b| self.complete(b)) {
                        self.items.iter_mut().filter(|x| x.id == i).for_each(|x| x.task = None);
                    } else {
                        self.remove(i);
                    }
                }
                self.gone.insert(*id);
                continue;
            }
            self.given_up.remove(id);
            // A task tidied away and then taken up again comes back.
            let was = self.ended(*id);
            if was && !done {
                self.gone.remove(id);
            }
            let old = self.tasks.insert(*id, (text.clone(), done));
            self.turned(*id, was, done);
            // An item that reads as its task's title goes on doing so.
            if let Some((old, _)) = old.filter(|o| o.0 != *text) {
                let title = |t: &str| t.trim_end_matches('.').to_string();
                if let Some(i) = self.items.iter().find(|i| i.task == Some(*id) && same(&i.text, &title(&old))).map(|i| i.id) {
                    self.set(i, &title(text));
                }
            }
        }
    }

    /// Writes what tasks found below their items.
    fn place_found(&mut self) {
        let ready: Vec<(u32, u32)> = self.items.iter().filter_map(|i| i.task.filter(|t| self.found.contains_key(t)).map(|t| (i.id, t))).collect();
        for (id, task) in ready {
            let Some(text) = self.found.remove(&task) else { continue };
            match self.items.iter_mut().find(|i| i.under == Some(id) && i.label == FOUND) {
                Some(f) => f.text = text,
                None => {
                    self.add(Some(id), FOUND, &text, None);
                }
            }
            self.now = Some(self.root(id));
        }
    }

    /// The tasks to stop, now that their items were dropped. `then` holds each
    /// task's words when the reading began: one asked for in other words since
    /// is still wanted, so it goes on and is placed again.
    fn take_stops(&mut self, then: &BTreeMap<u32, (String, bool)>) -> Vec<u32> {
        let (stop, keep): (Vec<u32>, Vec<u32>) = std::mem::take(&mut self.stops).into_iter().partition(|t| self.tasks.get(t).map(|t| &t.0) == then.get(t).map(|t| &t.0));
        for t in keep {
            self.gone.remove(&t);
        }
        stop
    }

    /// Makes one reading's changes. A change that names something not there is left out.
    /// The names its new items were given come back.
    fn apply(&mut self, ops: &[Value]) -> HashMap<String, u32> {
        let mut names: HashMap<String, u32> = HashMap::new();
        for op in ops {
            let word = |k: &str| match &op[k] {
                Value::String(s) => s.trim().to_string(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            };
            let find = |tree: &Tree, k: &str| names.get(&word(k)).copied().or_else(|| word(k).parse().ok()).filter(|i| tree.get(*i).is_some());
            let task = word("task").parse::<u32>().ok().filter(|t| self.unplaced().contains(t));
            let text = word("text").trim_end_matches('.').to_string();
            if word("op") == "add" {
                let under = find(self, "under");
                if text.is_empty() || (under.is_none() && !word("under").is_empty()) {
                    continue;
                }
                // A task an item already says goes to that item, not beside it, and
                // one put below the idea it came from takes the idea's place:
                // "Reserve a canoe" is what "Bring a canoe" has become.
                let from = under.filter(|u| self.became(*u, &text));
                if let Some((t, item)) = task.and_then(|t| Some((t, self.says(t).or(from)?))) {
                    self.link(item, Some(t));
                    if from == Some(item) {
                        self.set(item, &text);
                    }
                    if !word("as").is_empty() {
                        names.insert(word("as"), item);
                    }
                    continue;
                }
                // Said before there is a task for it, it is that idea all the same.
                if let Some(item) = from.filter(|_| task.is_none() && label_free(&word("label"))) {
                    self.set(item, &text);
                    if !word("as").is_empty() {
                        names.insert(word("as"), item);
                    }
                    continue;
                }
                // "Start working on the slides" is about the topic, not a new item in it.
                if task.is_none() && label_free(&word("label")) && self.asks_to_start(&text) {
                    continue;
                }
                // A detail with nothing to belong to is left out.
                let label = word("label");
                if under.is_none() && !label.is_empty() {
                    continue;
                }
                // Too deep: beside its parent instead of below it.
                let under = under.map(|u| if self.depth(u) >= DEPTH { self.get(u).and_then(|i| i.under).unwrap_or(u) } else { u });
                // Work put in a topic it has nothing to do with goes to its own.
                let under = match (task, under) {
                    (Some(t), Some(u)) => self.belongs(&self.tasks[&t].0, self.root(u)).or(under),
                    _ => under,
                };
                let there = self.children(under).find(|i| same(&i.label, &label) && same(&i.text, &text)).map(|i| (i.id, i.task.is_some()));
                let id = match there {
                    // The same request made again, by another task, is another item.
                    Some((id, taken)) if !(taken && task.is_some()) => {
                        self.set(id, &text);
                        if task.is_some() {
                            self.link(id, task);
                        }
                        id
                    }
                    _ => {
                        let id = self.add(under, &label, &text, task);
                        // More to do reopens what the person had called finished.
                        if let Some(u) = under.filter(|_| label.is_empty()) {
                            self.reopen(u);
                        }
                        id
                    }
                };
                if !word("as").is_empty() {
                    names.insert(word("as"), id);
                }
                continue;
            }
            let Some(id) = find(self, "id") else { continue };
            match word("op").as_str() {
                "set" if !text.is_empty() => self.say(id, &text),
                "link" if task.is_some() => {
                    self.carry_out(id, &text, task.unwrap_or_default());
                }
                // A task still going is ended by the worker, never here.
                "done" if !self.working(id) => {
                    // A thing that is finished has nothing left to do in it.
                    let all: Vec<u32> = self.below(id).into_iter().filter(|i| i.owed()).map(|i| i.id).chain([id]).collect();
                    self.items.iter_mut().filter(|i| all.contains(&i.id)).for_each(|i| (i.done, i.late) = (true, false));
                }
                "drop" => self.give_up(id),
                _ => {}
            }
        }
        names
    }

    fn set(&mut self, id: u32, text: &str) {
        let label = self.get(id).map_or("", |i| &i.label);
        let text = &if label.is_empty() { text.to_string() } else { apart(label, text).1 };
        if let Some(i) = self.items.iter_mut().find(|i| i.id == id && i.text != *text) {
            i.text = text.clone();
            self.now = Some(self.root(id));
        }
    }

    /// Whether `text`, a task's words, is about just what the idea `id` is about.
    fn became(&self, id: u32, text: &str) -> bool {
        self.get(id).is_some_and(|i| {
            let (idea, task) = (subject_of(&i.text), subject_of(text));
            i.under.is_some() && i.idea() && i.task.is_none() && !i.frozen && !self.done(i) && !idea.is_empty() && idea.iter().all(|w| task.contains(w)) && task.iter().all(|w| idea.contains(w))
        })
    }

    /// The item that already says what `task` is: it does the same, all it is
    /// about is in the task's title, and no other item fits as well.
    fn says(&self, task: u32) -> Option<u32> {
        let words = &self.tasks.get(&task)?.0;
        let title = subject(words);
        let verb = |t: &str| t.split(' ').next().unwrap_or_default().to_lowercase();
        let fits = |i: &&Item| {
            let own = subject(&i.text);
            i.under.is_some() && i.idea() && i.task.is_none() && !self.done(i) && own.len() > 1 && verb(&i.text) == verb(words) && own.iter().all(|w| title.contains(w))
        };
        let mut found = self.items.iter().filter(fits);
        let one = found.next()?.id;
        found.next().is_none().then_some(one)
    }

    /// Has `task` carry out the item `on`, which keeps its place and what is
    /// under it. A topic is never a task: the work goes below it, and so does
    /// work whose words belong to another topic than the one `on` is in. What
    /// another task carries out keeps its item, and this task goes beside it.
    /// Work about nothing said in the whole topic stands on its own.
    fn carry_out(&mut self, on: u32, text: &str, task: u32) -> u32 {
        let said = self.tasks.get(&task).map(|t| t.0.trim_end_matches('.').to_string()).unwrap_or_default();
        let item = self.get(on).map(|i| (i.under, i.task.is_some()));
        // Where a new item goes, or none when `on` itself is the work.
        let new = match (self.belongs(&said, self.root(on)), item) {
            (Some(topic), _) => Some(Some(topic)),
            (None, Some((None, _))) => Some(Some(on)),
            _ if !subject_of(&said).is_empty() && self.shared(&said, self.root(on)) == 0 => Some(None),
            (None, Some((under, true))) => Some(under),
            _ => None,
        };
        let id = match new {
            None => on,
            Some(None) => self.add(None, "", if text.is_empty() { &said } else { text }, None),
            Some(topic) => {
                let text = if text.is_empty() { &said } else { text };
                let there = self.children(topic).find(|i| i.task.is_none() && i.label.is_empty() && same(&i.text, text)).map(|i| i.id);
                there.unwrap_or_else(|| self.add(topic, "", text, None))
            }
        };
        self.link(id, Some(task));
        if !text.is_empty() {
            self.set(id, text);
        }
        self.now = Some(self.root(id));
        id
    }

    /// The topic a task's words belong to, when they share nothing with
    /// `chosen` and something with another: a reading now and then picks the
    /// wrong one. `None` leaves the reading's own choice.
    fn belongs(&self, said: &str, chosen: u32) -> Option<u32> {
        if self.shared(said, chosen) > 0 {
            return None;
        }
        self.children(None).map(|t| (self.shared(said, t.id), t.id)).filter(|(n, _)| *n > 0).max_by_key(|(n, _)| *n).map(|(_, id)| id)
    }

    /// Whether the item a change names, by its number, is carried out by a task.
    fn has_task(&self, id: &Value) -> bool {
        let id = id.as_u64().or_else(|| id.as_str()?.trim().parse().ok());
        self.items.iter().any(|i| Some(u64::from(i.id)) == id && i.task.is_some())
    }

    /// How many words of a task's subject are said somewhere in a topic.
    fn shared(&self, said: &str, topic: u32) -> usize {
        let there: Vec<String> = self.items.iter().filter(|i| self.root(i.id) == topic).flat_map(|i| subject(&i.text)).collect();
        subject_of(said).iter().filter(|w| there.contains(w)).count()
    }

    fn link(&mut self, id: u32, task: Option<u32>) {
        let notes = self.notes(id);
        let mut covered = None;
        if let Some(i) = self.items.iter_mut().find(|i| i.id == id) {
            i.task = task;
            covered = i.covered.take();
            // What was agreed on a call goes on saying who did.
            if i.spoken.is_none() {
                i.label.clear();
            }
        }
        // A note of a finished task that is now a task itself has its own notes.
        self.items.iter_mut().filter(|i| covered.is_some() && i.covered == covered && notes.contains(&i.id)).for_each(|i| i.covered = None);
        self.reopen(id);
        // A quick task may have ended before it got its place.
        if let Some(t) = task.filter(|t| self.ended(*t)) {
            self.cover(t);
        }
    }

    /// Whether the tree in words says that an item is done. "When: Friday" is
    /// true as before when the task it is a detail of is done.
    fn marked(&self, i: &Item) -> bool {
        self.complete(i) || self.done(i) && (i.done || i.idea())
    }

    /// The tree as a reading sees it, one item a line.
    fn outline(&self) -> String {
        self.lines(false)
    }

    /// `titled` adds each running task's own words, which may say more than its
    /// item does: that "Find a cabin" is for the mountains, when they are dropped.
    fn lines(&self, titled: bool) -> String {
        fn walk(t: &Tree, under: Option<u32>, deep: usize, titled: bool, out: &mut String) {
            for i in t.children(under) {
                let label = if i.label.is_empty() { String::new() } else { format!("{}: ", i.label) };
                let task = i.task.map(|n| match t.tasks.get(&n).filter(|k| titled && !k.1 && !same(&k.0, &i.text)) {
                    Some(k) => format!(" (task {n}: {})", k.0.trim_end_matches('.')),
                    None => format!(" (task {n})"),
                }).unwrap_or_default();
                let done = if t.marked(i) { " (done)" } else { "" };
                out.push_str(&format!("{}{} {label}{}{task}{done}\n", "  ".repeat(deep), i.id, i.text));
                walk(t, Some(i.id), deep + 1, titled, out);
            }
        }
        let mut out = String::new();
        walk(self, None, 0, titled, &mut out);
        if out.is_empty() {
            "(empty)\n".into()
        } else {
            out
        }
    }

    /// The tree without its numbers, for the agent of `task`: its topic, with
    /// its own line marked, or all of it while the task has no place yet.
    fn words(&self, task: u32) -> String {
        let topic = self.items.iter().find(|i| i.task == Some(task)).map(|i| self.root(i.id));
        fn line(t: &Tree, i: &Item, task: u32, deep: usize, out: &mut String) {
            let label = if i.label.is_empty() { String::new() } else { format!("{}: ", i.label) };
            let mine = if i.task == Some(task) { " (this request)" } else { "" };
            out.push_str(&format!("{}- {label}{}{mine}{}\n", "  ".repeat(deep), i.text, if t.marked(i) { " (done)" } else if i.frozen { " (stopped: not to be done now)" } else { "" }));
            for c in t.children(Some(i.id)) {
                line(t, c, task, deep + 1, out);
            }
        }
        let mut out = String::new();
        for i in self.children(None).filter(|i| topic.is_none_or(|t| t == i.id)) {
            line(self, i, task, 0, &mut out);
        }
        out.trim_end().to_string()
    }

    fn beside(&self, task: u32) -> (String, Vec<String>, usize) {
        let Some(item) = self.items.iter().find(|i| i.task == Some(task)) else { return Default::default() };
        let root = self.root(item.id);
        let own = self.below(item.id);
        let notes = own.iter().filter(|i| i.task.is_none()).map(|i| if i.label.is_empty() { i.text.clone() } else { format!("{}: {}", i.label, i.text) }).collect();
        let others = self.below(root).into_iter().filter(|i| i.idea() && !self.done(i) && i.id != item.id && !own.iter().any(|o| o.id == i.id)).count();
        let topic = self.get(root).filter(|r| r.id != item.id).map(|r| r.text.clone()).unwrap_or_default();
        (topic, notes, others)
    }

    fn question(&self, unplaced: &[u32], earlier: &[String], new: &str) -> String {
        let mut tasks: String = unplaced.iter().map(|t| format!("{t} unplaced: {}\n", self.tasks[t].0)).collect();
        if tasks.is_empty() {
            tasks = "(none unplaced)\n".into();
        }
        let earlier = if earlier.is_empty() { "(none)".to_string() } else { earlier.join("\n") };
        let new = if new.is_empty() { "(none; only place the tasks)" } else { new };
        // Said only when somebody owes something: it draws the eye from the rest.
        let owed: Vec<String> = self.items.iter().filter(|i| i.agreed(false) && !self.over(i)).map(|i| i.id.to_string()).collect();
        let owed = if owed.is_empty() { String::new() } else { format!("OWED ({}): {OWED}\n\n", owed.join(", ")) };
        format!("OUTLINE:\n{}\nTASKS:\n{tasks}\nEARLIER:\n{earlier}\n\n{owed}NEW WORDS:\n{new}", self.lines(true))
    }

    /// The items that are about work: a request, what it is in and what is
    /// below it, and likewise for what was agreed on a call. The others are only
    /// talk. They are kept, for the readings and the agents, but not drawn.
    fn at_work(&self) -> HashSet<u32> {
        let mut out = HashSet::new();
        for i in self.items.iter().filter(|i| i.task.is_some() || self.complete(i) || i.under.is_some() && i.spoken.is_some()) {
            out.extend(self.below(i.id).iter().map(|b| b.id));
            out.extend(std::iter::successors(Some(i.id), |u| self.get(*u).and_then(|i| i.under)));
        }
        out
    }

    fn event(&self, open: bool) -> Value {
        let at_work = self.at_work();
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|i| {
                let review = self.complete(i);
                let (done, active) = (review || self.done(i), i.task.is_some_and(|t| self.active.contains(&t)));
                let mut item = json!({ "id": i.id, "under": i.under, "label": i.label, "text": i.text, "task": i.task.is_some(), "of": i.task, "paused": i.paused && !done, "working": active && !done && !i.frozen, "done": done, "review": review, "frozen": i.frozen, "aside": !at_work.contains(&i.id) });
                if let Some(s) = &i.spoken {
                    item["said"] = json!({ "call": s.call, "line": s.line, "clock": s.clock });
                }
                item
            })
            .collect();
        json!({ "type": "trace", "open": open, "now": self.now, "items": items })
    }
}

/// `text` with `old` written as `new` wherever it stands by itself, so that
/// "Voice 1" is not found in "Voice 12".
fn whole_word(text: &str, old: &str, new: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(old).filter(|_| !old.is_empty()) {
        let after = &rest[at + old.len()..];
        let alone = !after.starts_with(char::is_alphanumeric) && !rest[..at].ends_with(char::is_alphanumeric);
        out.push_str(&rest[..at]);
        out.push_str(if alone { new } else { old });
        rest = after;
    }
    out + rest
}

/// The changes in a reading's answer; `None` when it is not one.
fn ops(answer: &str) -> Option<Vec<Value>> {
    let json = answer.get(answer.find('{')?..=answer.rfind('}')?)?;
    serde_json::from_str::<Value>(json).ok()?.get("ops")?.as_array().cloned()
}

fn label_free(label: &str) -> bool {
    label.trim().is_empty()
}

/// Whether an answer is a list of work, as [`START`] asks for.
fn ops_like(answer: &str) -> bool {
    let json = answer.find('{').zip(answer.rfind('}')).and_then(|(a, b)| answer.get(a..=b));
    json.and_then(|j| serde_json::from_str::<Value>(j).ok()).is_some_and(|v| v["tasks"].is_array() && v["leave"].is_array())
}

/// The item, or the name of a new one, that an answer says the words end on.
fn about(answer: &str) -> String {
    let json = answer.find('{').zip(answer.rfind('}')).and_then(|(a, b)| answer.get(a..=b));
    match json.and_then(|j| serde_json::from_str::<Value>(j).ok()).map(|v| v["about"].clone()) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// Answers one question; `None` when it could not.
pub type Ask = Box<dyn FnMut(&str) -> Option<String>>;
/// Makes a reader with the prompt it answers by.
pub type MakeAsk = Box<dyn Fn(&str) -> Ask + Send>;

/// The reader Steer uses.
fn by_haiku() -> MakeAsk {
    haiku_within(LIMIT)
}

fn haiku_within(limit: Duration) -> MakeAsk {
    Box::new(move |prompt| {
        let mut haiku = Haiku::new(prompt);
        Box::new(move |q| first(&[haiku.ask(q)], limit).ok().flatten())
    })
}

/// What the trace has the worker do.
pub struct Work {
    /// Skips a task whose idea was dropped.
    pub stop: Box<dyn Fn(u32) + Send + Sync>,
    /// Adds a task for each title and returns their ids, waiting for nothing.
    pub add: Box<dyn Fn(Vec<String>) -> Vec<u32> + Send + Sync>,
    /// Freezes a task, or has it carry on, waiting for nothing.
    pub freeze: Box<dyn Fn(u32, bool) + Send + Sync>,
    /// Says how large the topic is that these tasks were started with.
    pub whole: Box<dyn Fn(Vec<u32>, Size) + Send + Sync>,
    /// Gives up the first task for the second, whose whole request this is.
    pub fold: Box<dyn Fn(u32, u32, String) + Send + Sync>,
}

/// "Go ahead" this soon after other words may be about them, and how long
/// those words take to become a request.
const FRESH: Duration = Duration::from_secs(10);
const UNDERSTOOD: Duration = Duration::from_secs(4);

/// The trace as it is kept across a restart (see `keep.rs`).
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    open: bool,
    tree: Tree,
    unread: Vec<String>,
}

impl Kept {
    /// Whether a task still has its place, or waits for one.
    pub fn holds(&self, task: u32) -> bool {
        self.tree.items.iter().any(|i| i.task == Some(task)) || !self.tree.gone.contains(&task)
    }
}

#[derive(Default)]
struct State {
    tree: Tree,
    open: bool,
    /// Finished utterances not read yet.
    unread: Vec<String>,
    /// The last few read, for context.
    earlier: Vec<String>,
    /// The words still being spoken, and how many of them were read.
    partial: String,
    partial_read: usize,
    /// Topics to start, each with the request as it was understood.
    starts: Vec<(u32, String)>,
    /// Tasks to place wait for a reading.
    place: bool,
    /// A reading is out.
    reading: bool,
    /// Steer is paused: no words still being spoken are read until it is back.
    paused: bool,
    stopped: bool,
    /// When the person last finished an utterance.
    spoke: Option<Instant>,
    /// The topic the person's finished words were last about, and the tasks
    /// of every other topic then.
    talk: Option<u32>,
    left: Vec<u32>,
    /// When the whole tree was last put in order.
    order: organize::Order,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    emit: Arc<dyn Fn(Value) + Send + Sync>,
    work: Work,
}

impl Shared {
    fn resume_all(&self, s: &mut State) {
        if s.tree.unpause(None) {
            self.turn(s);
            self.show(s);
        }
    }

    fn show(&self, s: &mut State) {
        (self.emit)(s.tree.event(s.open));
    }

    /// Has the worker freeze and resume what the tree now says. The lock is
    /// held, so two changes reach the worker in the order they were made.
    fn turn(&self, s: &mut State) {
        let (freeze, resume) = s.tree.turns();
        freeze.into_iter().for_each(|t| (self.work.freeze)(t, true));
        resume.into_iter().for_each(|t| (self.work.freeze)(t, false));
    }
}

/// The trace, shared by the session's threads and the circle's menu.
pub struct Trace(Arc<Shared>);

impl Trace {
    pub fn new(emit: Arc<dyn Fn(Value) + Send + Sync>, work: Work) -> Trace {
        Trace::reading_with(
            emit,
            work,
            by_haiku(),
        )
    }

    pub fn reading_with(emit: Arc<dyn Fn(Value) + Send + Sync>, work: Work, make: MakeAsk) -> Trace {
        let shared = Arc::new(Shared { state: Mutex::default(), wake: Condvar::new(), emit, work });
        let weak = Arc::downgrade(&shared);
        thread::spawn(move || read_on(weak, make));
        Trace(shared)
    }

    /// The items whose whole list can be started, by number, name and what they hold.
    pub fn topics(&self) -> Vec<Value> {
        self.0.state.lock().unwrap().tree.topics()
    }

    /// Starts everything there is to do under a topic, by its number in
    /// [`Trace::topics`]. `said` is the request, for a topic with nothing
    /// below it. False when there is no such topic.
    pub fn start(&self, topic: u32, said: &str) -> bool {
        let mut s = self.0.state.lock().unwrap();
        if s.tree.get(topic).is_none() {
            return false;
        }
        if !s.starts.iter().any(|(t, _)| *t == topic) {
            s.starts.push((topic, said.to_string()));
        }
        self.0.wake.notify_all();
        true
    }

    /// Opens or closes the trace.
    pub fn open(&self, open: bool) {
        let mut s = self.0.state.lock().unwrap();
        if s.open != open {
            s.open = open;
            self.0.show(&mut s);
            self.0.wake.notify_all();
        }
    }

    /// While Steer is paused, no words still being spoken are read. What was
    /// finished before the pause is read and placed all the same: a request
    /// made just before "stop listening" is still a request.
    pub fn pause(&self, paused: bool) {
        let mut s = self.0.state.lock().unwrap();
        s.paused = paused;
        s.partial.clear();
        s.partial_read = 0;
        self.0.wake.notify_all();
    }

    /// Does what the menu on an item says, to it and everything below it.
    pub fn act(&self, id: u32, act: Act) {
        let mut s = self.0.state.lock().unwrap();
        if s.tree.get(id).is_none() {
            return;
        }
        let mut stops = vec![];
        match act {
            Act::Acknowledge | Act::Remove => {
                let done = |t: &Tree, id: u32| t.get(id).is_some_and(|i| t.complete(i));
                if done(&s.tree, id) {
                    s.tree.acknowledge(id);
                } else if act == Act::Remove {
                    s.tree.give_up(id);
                } else {
                    let all: Vec<u32> = s.tree.below(id).iter().map(|i| i.id).collect();
                    all.into_iter().filter(|i| done(&s.tree, *i)).collect::<Vec<_>>().into_iter().for_each(|i| s.tree.acknowledge(i));
                }
                stops = std::mem::take(&mut s.tree.stops);
            }
            // Resume on what is not frozen itself is for the paused work in it.
            Act::Resume if s.tree.get(id).is_some_and(|i| !i.frozen) => drop(s.tree.unpause(Some(id))),
            Act::Stop | Act::Resume => s.tree.freeze(id, act == Act::Stop),
        }
        self.0.turn(&mut s);
        self.0.show(&mut s);
        drop(s);
        stops.into_iter().for_each(|t| (self.0.work.stop)(t));
    }

    /// Resumes a task's item when it is frozen: the person asked for it by name.
    pub fn wake(&self, task: u32) {
        let frozen = self.0.state.lock().unwrap().tree.items.iter().find(|i| (i.frozen || i.paused) && i.task == Some(task)).map(|i| i.id);
        if let Some(id) = frozen {
            self.act(id, Act::Resume);
        }
    }

    /// The person said "go ahead" and nothing else: work paused by a restart
    /// goes on. Right after other words it may be about those, so then this
    /// waits until they are understood, and `asked` tells whether they became
    /// a request, which it was for.
    pub fn go_ahead(self: &Arc<Self>, asked: impl Fn() -> bool + Send + 'static) {
        let mut s = self.0.state.lock().unwrap();
        if !s.tree.items.iter().any(|i| i.paused) || asked() {
            return;
        }
        if s.spoke.is_some_and(|t| t.elapsed() < FRESH) {
            drop(s);
            let trace = Arc::downgrade(self);
            thread::spawn(move || {
                thread::sleep(UNDERSTOOD);
                if let Some(t) = trace.upgrade().filter(|_| !asked()) {
                    t.resume_all();
                }
            });
            return;
        }
        self.0.resume_all(&mut s);
    }

    /// Has all work paused by a restart go on.
    pub fn resume_all(&self) {
        self.0.resume_all(&mut self.0.state.lock().unwrap());
    }

    /// The tree as it stands, to be kept.
    pub fn keep(&self) -> Kept {
        let s = self.0.state.lock().unwrap();
        Kept { open: s.open, tree: s.tree.clone(), unread: s.unread.clone() }
    }

    /// Brings back what was kept, with the tasks that belong to it: the
    /// unfinished ones are paused. Comes before anything is heard.
    pub fn restore(&self, kept: Kept, tasks: &[crate::worker::Kept]) {
        let mut s = self.0.state.lock().unwrap();
        (s.open, s.unread, s.tree) = (kept.open, kept.unread, kept.tree);
        // Kept by a Steer that let labels into the words.
        for i in s.tree.items.iter_mut().filter(|i| i.under.is_some() && i.task.is_none() && i.spoken.is_none()) {
            (i.label, i.text) = apart(&i.label, &i.text);
        }
        s.tree.back(tasks);
        self.0.show(&mut s);
    }

    /// The person asked for what is finished to be cleared away, which
    /// acknowledges all of it.
    pub fn tidy(&self) {
        let mut s = self.0.state.lock().unwrap();
        s.tree.tidy();
        self.0.show(&mut s);
    }

    /// The person's words; `fin` is false while they are still being spoken.
    pub fn heard(&self, text: &str, fin: bool) {
        let mut s = self.0.state.lock().unwrap();
        if fin {
            s.partial.clear();
            s.partial_read = 0;
            s.spoke = Some(Instant::now());
            if !text.trim().is_empty() {
                s.unread.push(text.trim().to_string());
                let over = s.unread.len().saturating_sub(KEPT);
                s.unread.drain(..over);
            }
        } else {
            s.partial = text.trim().to_string();
        }
        self.0.wake.notify_all();
    }

    /// The worker's list, after every change.
    pub fn list(&self, tasks: &[Task]) {
        self.0.state.lock().unwrap().tree.told = tasks.iter().map(|t| (t.id, t.instructions.clone())).collect();
        let tasks: Vec<_> = tasks.iter().map(|t| (t.id, t.text.clone(), t.status)).collect();
        self.tasks(&tasks);
    }

    pub fn tasks(&self, tasks: &[(u32, String, Status)]) {
        let mut s = self.0.state.lock().unwrap();
        let before = s.tree.event(s.open);
        s.tree.list(tasks);
        s.tree.trim();
        s.place = !s.tree.unplaced().is_empty();
        self.0.turn(&mut s);
        if s.tree.event(s.open) != before {
            self.0.show(&mut s);
        }
        self.0.wake.notify_all();
    }

    /// Adds a call that is over as a topic, with who agreed to do what, each
    /// linked to its place in the transcript. `read` is none when it could not
    /// be read. It starts nothing: [`Trace::start`] and the user's own requests
    /// are the only ways to a task.
    pub fn call(&self, t: &Transcript, read: Option<&Reading>) {
        let mut s = self.0.state.lock().unwrap();
        s.tree.call(t, read);
        self.0.show(&mut s);
    }

    /// The voices of a call were given names.
    pub fn names(&self, t: &Transcript) {
        let mut s = self.0.state.lock().unwrap();
        s.tree.names(t);
        self.0.show(&mut s);
    }

    /// What a task found out for the person.
    /// Adds to what a task found, or says it alone.
    pub fn found_too(&self, task: u32, text: &str) {
        let had = self.0.state.lock().unwrap().tree.found.get(&task).map(|f| format!("{f}. ")).unwrap_or_default();
        self.found(task, &(had + text));
    }

    pub fn found(&self, task: u32, text: &str) {
        let mut s = self.0.state.lock().unwrap();
        s.tree.found.insert(task, text.trim().trim_end_matches('.').to_string());
        s.tree.place_found();
        self.0.show(&mut s);
    }

    /// The tree in words, for an agent that starts on a task: what was said
    /// about it may stand there and not in its request. Its own topic alone,
    /// with its line marked, once the task has its place; a task often starts
    /// before the reading that places it, and then gets the whole tree.
    pub fn gathered(&self, task: u32) -> Option<String> {
        let s = self.0.state.lock().unwrap();
        let text = s.tree.words(task);
        (!text.is_empty()).then_some(text)
    }

    /// What a task belongs to, what is noted under it, and how many other
    /// pieces of that topic are still open; nothing while it has no place yet.
    pub fn beside(&self, task: u32) -> (String, Vec<String>, usize) {
        self.0.state.lock().unwrap().tree.beside(task)
    }

    /// Which of `tasks` the person has moved on from: their last finished
    /// words were about another topic.
    pub fn left(&self, tasks: &[u32]) -> Vec<u32> {
        let s = self.0.state.lock().unwrap();
        tasks.iter().copied().filter(|t| s.left.contains(t)).collect()
    }

    /// True when every finished word was read and every task has its place.
    pub fn settled(&self) -> bool {
        let s = self.0.state.lock().unwrap();
        s.starts.is_empty() && s.unread.is_empty() && !(s.place && s.partial.is_empty()) && !s.reading
    }

    /// Every topic, idea and request there is, but ideas that are done.
    pub fn spots(&self) -> Vec<Spot> {
        let s = self.0.state.lock().unwrap();
        let t = &s.tree;
        t.items
            .iter()
            .filter(|i| i.idea() && (i.task.is_some() || !t.done(i)))
            .map(|i| {
                let root = t.root(i.id);
                let topic = t.get(root).filter(|r| r.id != i.id).map(|r| r.text.clone()).unwrap_or_default();
                let notes = t.below(i.id).into_iter().filter(|b| !b.idea()).map(|b| format!("{}: {}", b.label, b.text)).collect();
                Spot { item: i.id, task: i.task, topic, text: i.text.clone(), notes }
            })
            .collect()
    }

    /// The whole tree in words, tasks and finished items marked.
    pub fn outline(&self) -> String {
        self.0.state.lock().unwrap().tree.outline()
    }

    pub fn stop(&self) {
        self.0.state.lock().unwrap().stopped = true;
        self.0.wake.notify_all();
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Reads one stretch after another, whether the trace shows or not.
fn read_on(shared: Weak<Shared>, make: MakeAsk) {
    let mut ask: Option<Ask> = None;
    let mut plan: Option<Ask> = None;
    let mut failed = 0;
    loop {
        let Some(sh) = shared.upgrade() else { return };
        let mut s = sh.state.lock().unwrap();
        if s.stopped {
            return;
        }
        if ask.is_none() {
            drop(s);
            ask = Some(make(PROMPT));
            plan = Some(make(START));
            continue;
        }
        // A topic asked for comes first: its items must stand as they were.
        if let Some((topic, said)) = s.starts.first().cloned() {
            // Work in it that a restart paused is asked for too.
            if s.tree.unpause(Some(topic)) {
                sh.turn(&mut s);
                sh.show(&mut s);
            }
            s.reading = true;
            let question = format!("They asked: {said}\nThe topic is item {topic}.\n\nOUTLINE:\n{}", s.tree.list_of(topic));
            drop(s);
            // An answer that cannot be read leaves every item a piece of its own.
            let answer = (0..2).find_map(|_| plan.as_mut().and_then(|a| a(&question)).filter(|a| ops_like(a)));
            let mut s = sh.state.lock().unwrap();
            s.reading = false;
            s.starts.remove(0);
            let answer = answer.unwrap_or_else(|| r#"{"tasks":[],"leave":[]}"#.into());
            if let Some(work) = s.tree.plan(topic, &answer, &said) {
                // The worker only takes the titles here, so the lock may be held,
                // and each task has its item before anything hears of it.
                let ids = if work.is_empty() { vec![] } else { (sh.work.add)(work.iter().map(|(_, t)| t.clone()).collect()) };
                for ((item, title), id) in work.into_iter().zip(ids) {
                    s.tree.tasks.insert(id, (title, false));
                    s.tree.link(item, Some(id));
                }
                // Read once for the list, it counts for what was asked before too.
                if let Some(size) = size::answer(&answer) {
                    (sh.work.whole)(s.tree.below(topic).iter().chain(s.tree.get(topic).iter()).filter_map(|i| i.task).collect(), size);
                }
                let last = s.tree.next;
                if let Some(i) = s.tree.items.iter_mut().find(|i| i.id == topic) {
                    i.started = Some(last);
                }
                s.tree.now = Some(s.tree.root(topic));
                sh.turn(&mut s);
            }
            sh.show(&mut s);
            continue;
        }
        // Finished words are read by themselves, before what is still being said,
        // which is only for the eye and so waits while the trace is closed.
        let grown = !s.paused && s.open && s.unread.is_empty() && s.partial.split_whitespace().count() >= s.partial_read + GROWN;
        // A task that comes in the middle of a sentence may still have a guessed
        // title, so tasks are placed only once the sentence is over.
        let mid = !s.partial.is_empty();
        if s.unread.is_empty() && !grown && (mid || !s.place) {
            // The wait ends now and then, so a trace that was dropped lets go.
            let _ = sh.wake.wait_timeout(s, Duration::from_secs(1));
            continue;
        }
        let words = std::mem::take(&mut s.unread);
        let partial = if grown { s.partial.clone() } else { String::new() };
        if grown {
            s.partial_read = partial.split_whitespace().count();
        }
        s.place &= mid;
        s.reading = true;
        let placing = if mid { vec![] } else { s.tree.unplaced() };
        let mut new = words.join("\n");
        if grown {
            new.push_str(&format!("\n{partial} ... (still talking)"));
        }
        let question = s.tree.question(&placing, &s.earlier, new.trim());
        let then = s.tree.tasks.clone();
        drop(s);

        let answer = ask.as_mut().and_then(|a| a(&question)).as_deref().and_then(|a| Some((ops(a)?, about(a))));
        let mut s = sh.state.lock().unwrap();
        s.reading = false;
        let before = s.tree.event(s.open);
        match answer {
            Some((mut ops, about)) => {
                failed = 0;
                // "Forget the mountains" may go on "photo, I have it here", and
                // stopped work is lost: only a finished utterance drops a thing,
                // or changes what a task carries out.
                if grown {
                    ops.retain(|o| o["op"] != "drop" && !(["set", "link"].iter().any(|k| o["op"] == *k) && s.tree.has_task(&o["id"])));
                }
                // Only a task that was offered can be placed.
                if mid {
                    ops.retain(|o| o["op"] != "link");
                    ops.iter_mut().filter_map(Value::as_object_mut).for_each(|o| drop(o.remove("task")));
                }
                let names = s.tree.apply(&ops);
                // A half-heard sentence may only seem to be about something else,
                // and a reading that only places tasks heard nothing new.
                if !grown && !words.is_empty() {
                    let on = names.get(&about).copied().or_else(|| about.parse().ok()).filter(|i| s.tree.get(*i).is_some());
                    s.talk = on.or(s.talk).map(|i| s.tree.root(i));
                    s.left = s.talk.map(|t| s.tree.elsewhere(t)).unwrap_or_default();
                }
            }
            // Words that could not be read are read once more with what follows.
            None if failed == 0 => {
                failed = 1;
                let later = std::mem::replace(&mut s.unread, words);
                s.unread.extend(later);
                s.place |= !placing.is_empty();
                continue;
            }
            None => failed = 0,
        }
        // A task no item was linked to stands on its own, so none is missing.
        for t in placing {
            if s.tree.unplaced().contains(&t) {
                match s.tree.says(t) {
                    Some(item) => s.tree.link(item, Some(t)),
                    None => {
                        let text = s.tree.tasks[&t].0.trim_end_matches('.').to_string();
                        s.tree.add(None, "", &text, Some(t));
                    }
                }
            }
        }
        s.tree.place_found();
        let stops = s.tree.take_stops(&then);
        sh.turn(&mut s);
        s.place |= !s.tree.unplaced().is_empty();
        s.earlier.extend(words);
        let over = s.earlier.len().saturating_sub(4);
        s.earlier.drain(..over);
        if s.tree.event(s.open) != before {
            sh.show(&mut s);
        }
        // Outside the lock: the worker posts its list, which comes back here.
        drop(s);
        for t in stops {
            (sh.work.stop)(t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn idle() -> Work {
        Work { stop: Box::new(|_| {}), add: Box::new(|_| vec![]), freeze: Box::new(|_, _| {}), whole: Box::new(|_, _| {}), fold: Box::new(|_, _, _| {}) }
    }

    fn camping() -> Tree {
        let mut t = Tree::default();
        t.list(&[(1, "Find a campsite".into(), Status::Working), (2, "Open the slides".into(), Status::Working)]);
        t.apply(&ops(r#"```json
{"ops":[{"op":"add","as":"a","text":"Camping trip"},{"op":"add","under":"a","label":"When","text":"Friday"},
{"op":"add","as":"b","under":"a","text":"Find a campsite","task":1},{"op":"add","under":"b","label":"Needs","text":"Fire pit"},
{"op":"add","as":"s","text":"Workshop slides"},{"op":"add","under":"s","text":"Open the slides","task":2}]}
```"#).unwrap());
        t
    }

    fn project() -> Tree {
        let mut t = Tree::default();
        t.apply(&ops(r#"{"ops":[{"op":"add","as":"a","text":"Notes app"},{"op":"add","under":"a","text":"Add dark mode"},{"op":"add","as":"e","under":"a","text":"Export to PDF"},{"op":"add","under":"e","label":"Needs","text":"Page numbers"},
{"op":"add","as":"d","under":"a","text":"A dark theme"},{"op":"add","under":"d","label":"Note","text":"Like the terminal"},{"op":"add","under":"a","text":"Fix the search"},{"op":"add","text":"Garden"}]}"#).unwrap());
        t
    }

    /// A call where the user agreed to two things and two voices to one each.
    fn call(tag: &str) -> (Transcript, Reading) {
        let dir = std::env::temp_dir().join(format!("steer-trace-call-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let t = Transcript::begin(&dir, 1_700_000_000_000).unwrap();
        for (n, (who, text)) in [(Who::Me, "I'll send you the drawings on Thursday."), (Who::Voice(1), "I'll find a painter."), (Who::Voice(2), "The posts are on me."), (Who::Me, "And I'll ring the timber yard.")].into_iter().enumerate() {
            t.line(1_700_000_000_000 + 60_000 * n as u64, 900, who, text).unwrap();
        }
        let one = |who, what: &str, when: Option<&str>, line| agreed::Agreed { who, what: what.into(), when: when.map(str::to_string), line };
        let agreed = vec![one(Who::Me, "Send Voice 1 the drawings", Some("Thursday"), 1), one(Who::Me, "Ring the timber yard", None, 4), one(Who::Voice(1), "Find a painter", None, 2), one(Who::Voice(2), "Order the posts", None, 3)];
        (t, Reading { about: "the garden fence".into(), agreed })
    }

    #[test]
    fn a_call_becomes_one_topic_of_who_agreed_to_what_each_at_its_line() {
        let (c, read) = call("topic");
        let mut t = project();
        let before = t.items.len();
        t.call(&c, Some(&read));
        assert_eq!(t.children(None).skip(2).map(|i| i.text.as_str()).collect::<Vec<_>>(), ["Call about the garden fence"], "one topic more");
        assert_eq!(t.outline().split_once("8 Garden\n").unwrap().1, "9 Call about the garden fence\n  10 You: Send Voice 1 the drawings\n    11 When: Thursday\n  12 You: Ring the timber yard\n  13 Voice 1: Find a painter\n  14 Voice 2: Order the posts\n");
        let event = t.event(true);
        let items = event["items"].as_array().unwrap();
        let said: Vec<_> = items[before..].iter().map(|i| i["said"]["line"].as_u64()).collect();
        assert_eq!(said, [Some(1), Some(1), None, Some(4), Some(2), Some(3)]);
        assert_eq!(items[before + 3]["said"], json!({ "call": c.path(), "line": 4, "clock": time_of_day(1_700_000_180_000) }));
        assert!(items[before..].iter().all(|i| i["task"] == false && i["working"] == false));

        // A name given to a voice later is written there too.
        c.name(1, "Mara").unwrap();
        t.names(&c);
        c.name(1, "Martina").unwrap();
        t.names(&c);
        let out = t.outline();
        assert!(out.contains("You: Send Martina the drawings") && out.contains("Martina: Find a painter") && out.contains("Voice 2: Order"), "{out}");
        assert_eq!(whole_word("Voice 12 and Voice 1", "Voice 1", "Mara"), "Voice 12 and Mara");
    }

    #[test]
    fn a_call_stays_open_for_what_others_still_owe() {
        let (c, read) = call("owed");
        let mut t = Tree::default();
        t.call(&c, Some(&read));
        // 2 and 4 are the user's own, 5 and 6 the voices'.
        t.plan(1, r#"{"tasks":[{"item":2,"title":"Send the drawings"},{"item":4,"title":"Ring the yard"}],"leave":[]}"#, "Start on the call").unwrap();
        t.items[0].started = Some(t.next);
        t.list(&[(1, "Send the drawings".into(), Status::Done), (2, "Ring the yard".into(), Status::Done)]);
        t.link(2, Some(1));
        t.link(4, Some(2));
        assert_eq!(crossed(&t), [2, 3, 4], "the user's part, and no more");
        assert!(t.question(&[], &[], "hello").contains("OWED (5, 6): "));
        t.tidy();
        assert_eq!(t.outline(), "1 Call about the garden fence\n  5 Voice 1: Find a painter\n  6 Voice 2: Order the posts\n");
        // Work of the user's own below a promise does not keep it.
        t.apply(&ops(r#"{"ops":[{"op":"add","under":"5","text":"Pay the painter"},{"op":"done","id":"7"}]}"#).unwrap());
        assert_eq!(crossed(&t), [7]);
        t.apply(&ops(r#"{"ops":[{"op":"done","id":"5"}]}"#).unwrap());
        assert_eq!(crossed(&t), [5, 7]);
        let kept: Tree = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(crossed(&kept), [5, 7]);
        let mut dropped: Tree = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        dropped.apply(&ops(r#"{"ops":[{"op":"drop","id":"6"}]}"#).unwrap());
        assert_eq!(crossed(&dropped), [1, 5, 7], "taken off, it is owed no longer");
        t.apply(&ops(r#"{"ops":[{"op":"done","id":"6"}]}"#).unwrap());
        assert_eq!(crossed(&t), [1, 5, 6, 7]);
        assert!(!t.question(&[], &[], "hello").contains("OWED"));
        t.tidy();
        assert_eq!(t.outline(), "(empty)\n");
        // "The fence is all sorted" is about everybody's part.
        let mut t = Tree::default();
        t.call(&c, Some(&read));
        t.apply(&ops(r#"{"ops":[{"op":"done","id":"1"}]}"#).unwrap());
        assert_eq!(crossed(&t), [1, 2, 4, 5, 6]);
    }

    #[test]
    fn a_call_with_nothing_agreed_or_not_read_is_a_topic_that_says_so() {
        let (c, _) = call("nothing");
        let mut t = Tree::default();
        t.call(&c, Some(&Reading { about: "the concert".into(), agreed: vec![] }));
        t.call(&c, None);
        assert_eq!(t.outline(), "1 Call about the concert\n  2 Note: Nobody agreed to do anything\n3 Call\n  4 Note: Could not be read for what was agreed\n");
        assert!(t.plan(1, r#"{"tasks":[{"item":1,"title":"Call about the concert"}],"leave":[]}"#, "Start on the call").unwrap().is_empty(), "nothing in it is work");
    }

    #[test]
    fn only_what_the_user_agreed_to_is_started_and_only_when_asked() {
        let (c, read) = call("start");
        let mut t = Tree::default();
        t.call(&c, Some(&read));
        assert_eq!(t.topics(), [json!({ "topic": 1, "name": "Call about the garden fence", "holds": ["Send Voice 1 the drawings", "Ring the timber yard"] })]);
        // An answer that makes work of a voice's promise, and forgets the yard.
        let work = t.plan(1, r#"{"tasks":[{"item":2,"title":"Send Voice 1 the fence drawings"},{"item":5,"title":"Find a painter"}],"leave":[3]}"#, "Start on the call").unwrap();
        assert_eq!(work, [(2, "Send Voice 1 the fence drawings".into()), (4, "Ring the timber yard".into())]);
        t.tasks.insert(1, (work[0].1.clone(), false));
        t.link(2, Some(1));
        assert!(t.outline().contains("2 You: Send Voice 1 the drawings (task 1)"), "it goes on saying who agreed: {}", t.outline());
    }

    #[test]
    fn a_call_added_to_a_running_trace_adds_no_task() {
        let added: Arc<Mutex<Vec<String>>> = Arc::default();
        let events: Arc<Mutex<Vec<Value>>> = Arc::default();
        let trace = {
            let (added, events) = (added.clone(), events.clone());
            let add = move |t: Vec<String>| { added.lock().unwrap().extend(t); vec![] };
            Trace::new(Arc::new(move |e| events.lock().unwrap().push(e)), Work { add: Box::new(add), ..idle() })
        };
        let (c, read) = call("running");
        trace.call(&c, Some(&read));
        thread::sleep(Duration::from_millis(300));
        assert!(added.lock().unwrap().is_empty());
        assert_eq!(events.lock().unwrap().last().unwrap()["items"].as_array().unwrap().len(), 6);
    }

    #[test]
    fn a_started_topic_gives_each_piece_of_work_once_and_ends_with_the_last() {
        let mut t = project();
        assert_eq!(t.topics()[0], json!({ "topic": 1, "name": "Notes app", "holds": ["Add dark mode", "Export to PDF", "A dark theme", "Fix the search"] }));
        // The answer forgets the search, which is work all the same.
        let work = t.plan(1, r#"{"tasks":[{"item":2,"title":"Add a dark mode to the notes app","same":[5]},{"item":"3","title":"Export notes to PDF"}],"leave":[4]}"#, "Work on the notes app").unwrap();
        assert_eq!(work, [(2, "Add a dark mode to the notes app".into()), (3, "Export notes to PDF".into()), (7, "Fix the search".into())]);
        for (n, (item, title)) in work.into_iter().enumerate() {
            t.tasks.insert(n as u32 + 1, (title, false));
            t.link(item, Some(n as u32 + 1));
        }
        t.items[0].started = Some(t.next);
        assert_eq!(t.outline(), "1 Notes app\n  2 Add dark mode (task 1)\n    6 Note: Like the terminal\n  3 Export to PDF (task 2)\n    4 Needs: Page numbers\n  7 Fix the search (task 3)\n8 Garden\n");
        t.list(&[(1, "a".into(), Status::Done), (2, "b".into(), Status::Done), (3, "c".into(), Status::Stuck)]);
        assert!(!t.done(&t.items[0]), "one task is not done yet");
        t.list(&[(3, "c".into(), Status::Done)]);
        assert!(t.done(&t.items[0]));
        t.add(Some(1), "", "Share a note", None);
        assert!(!t.done(&t.items[0]), "a later idea is still open");
        assert!(t.plan(1, r#"{"tasks":[],"leave":[]}"#, "x").unwrap().len() == 1, "started again, only what is new is work");
    }

    #[test]
    fn a_frozen_topic_holds_its_work_and_a_start_leaves_it_alone() {
        let mut t = project();
        t.tasks.insert(1, ("Export to PDF".into(), false));
        t.link(3, Some(1));
        t.freeze(1, true);
        assert_eq!(t.turns(), (vec![1], vec![]));
        assert_eq!(t.turns(), (vec![], vec![]), "said once");
        assert_eq!(t.plan(1, r#"{"tasks":[{"item":2,"title":"x"},{"item":1,"title":"y"}],"leave":[]}"#, "Work on it").unwrap(), [], "started while frozen");
        // What is added below it, and an idea in it that becomes a task, are frozen too.
        t.list(&[(2, "Share a note".into(), Status::Working), (3, "Add dark mode".into(), Status::Working)]);
        t.apply(&ops(r#"{"ops":[{"op":"add","under":"1","text":"Share a note","task":2},{"op":"link","id":"2","task":3}]}"#).unwrap());
        let (mut freeze, resume) = t.turns();
        freeze.sort();
        assert_eq!((freeze, resume), (vec![2, 3], vec![]));
        assert!(t.words(1).contains("- Fix the search (stopped: not to be done now)"));
        t.freeze(3, false);
        assert_eq!(t.turns(), (vec![], vec![1]), "one item alone is resumed");
        t.freeze(1, false);
        assert_eq!(t.turns().1.len(), 2);
        assert!(t.items.iter().all(|i| !i.frozen));
    }

    #[test]
    fn a_topic_started_with_a_frozen_idea_in_it_is_not_finished_without_it() {
        let mut t = project();
        t.freeze(7, true);
        let answer = r#"{"tasks":[{"item":2,"title":"Add a dark mode","same":[5,7]},{"item":3,"title":"Export notes"}],"leave":[]}"#;
        assert_eq!(t.plan(1, answer, "x").unwrap().iter().map(|w| w.0).collect::<Vec<_>>(), [2, 3], "the frozen search is neither work nor folded away");
        assert!(t.get(7).is_some_and(|i| i.frozen) && t.list_of(1).contains("7 Fix the search (stopped)"));
        for (item, task) in [(2, 1), (3, 2)] {
            t.tasks.insert(task, ("x".into(), true));
            t.link(item, Some(task));
        }
        t.items[0].started = Some(t.next);
        assert!(!t.done(&t.items[0]));
        t.freeze(7, false);
        assert!(!t.done(&t.items[0]), "resumed, it is still to be done");
        t.remove(7);
        assert!(t.done(&t.items[0]));
        assert!(t.plan(7, r#"{"tasks":[],"leave":[]}"#, "x").is_none(), "a topic removed while it was read starts nothing");
    }

    #[test]
    fn the_menu_acts_on_an_item_and_everything_under_it() {
        let did: Arc<Mutex<Vec<String>>> = Arc::default();
        let (a, b, shown) = (did.clone(), did.clone(), Arc::new(Mutex::new(Value::Null)));
        let last = shown.clone();
        let trace = Trace::reading_with(
            Arc::new(move |e| *last.lock().unwrap() = e),
            Work { stop: Box::new(move |t| a.lock().unwrap().push(format!("stop {t}"))), freeze: Box::new(move |t, on| b.lock().unwrap().push(format!("{} {t}", if on { "freeze" } else { "resume" }))), ..idle() },
            Box::new(|_| Box::new(|_| None)),
        );
        trace.0.state.lock().unwrap().tree = camping();
        let frozen = || shown.lock().unwrap()["items"].as_array().unwrap().iter().filter(|i| i["frozen"] == true).map(|i| i["id"].as_u64().unwrap()).collect::<Vec<_>>();
        trace.act(1, Act::Stop);
        assert_eq!(frozen(), [1, 2, 3, 4], "the whole group");
        assert!(shown.lock().unwrap()["items"].as_array().unwrap().iter().all(|i| i["id"] != 3 || i["working"] == false));
        trace.act(1, Act::Resume);
        assert_eq!(frozen(), [0u64; 0]);
        trace.act(3, Act::Stop);
        trace.wake(1);
        trace.act(1, Act::Remove);
        assert_eq!(trace.outline(), "5 Workshop slides\n  6 Open the slides (task 2)\n");
        trace.act(1, Act::Stop);
        assert_eq!(*did.lock().unwrap(), ["freeze 1", "resume 1", "freeze 1", "resume 1", "stop 1"]);
    }

    #[test]
    fn a_tree_comes_back_with_its_unfinished_work_paused() {
        use crate::worker::Kept as Task;
        let mut t = Tree::default();
        t.apply(&ops(r#"{"ops":[{"op":"add","as":"a","text":"Camping trip"},{"op":"add","under":"a","label":"When","text":"Friday"},{"op":"add","under":"a","text":"Find a campsite"},
{"op":"add","under":"a","text":"Rent a canoe"},{"op":"add","under":"a","text":"Buy a lantern"},{"op":"add","under":"a","text":"Bring a guitar"}]}"#).unwrap());
        let tasks = [(1, "Find a campsite", Status::Working), (2, "Rent a canoe", Status::Working), (3, "Buy a lantern", Status::Done)];
        t.list(&tasks.map(|(n, w, s)| (n, w.to_string(), s)));
        for (item, task) in [(3, 1), (4, 2), (5, 3)] {
            t.link(item, Some(task));
        }
        t.freeze(4, true);
        t.found.insert(1, "Pine Loop".into());
        t.place_found();
        t.turns();
        let before = t.outline();
        let text = serde_json::to_string(&t).unwrap();
        let mut b: Tree = serde_json::from_str(&text).unwrap();
        let kept = |id, text: &str, status| {
            let mut t = Task::default();
            (t.id, t.text, t.status) = (id, text.into(), status);
            t
        };
        // The last was just asked for and had no place in the tree yet.
        b.back(&[kept(1, "Find a campsite", Status::Working), kept(2, "Rent a canoe", Status::Frozen), kept(3, "Buy a lantern", Status::Done), kept(4, "Water the plants", Status::Waiting)]);
        assert_eq!(b.outline(), before + "8 Water the plants (task 4)\n");
        let paused = |t: &Tree| t.items.iter().filter(|i| i.paused).filter_map(|i| i.task).collect::<Vec<_>>();
        assert_eq!(paused(&b), [1, 4], "not what is done, nor what was frozen");
        assert_eq!(b.turns(), (vec![], vec![]), "it starts nothing by itself");
        assert!(b.event(true)["items"][2]["paused"] == true && b.event(true)["items"][2]["working"] == false);
        // Again, before anything was resumed.
        b.back(&[kept(1, "Find a campsite", Status::Frozen), kept(2, "Rent a canoe", Status::Frozen), kept(3, "Buy a lantern", Status::Done), kept(4, "Water the plants", Status::Frozen)]);
        assert_eq!(paused(&b), [1, 4]);
        assert!(b.unpause(Some(1)));
        assert_eq!(b.turns(), (vec![], vec![1]), "a topic resumes its own");
        assert!(b.unpause(None) && !b.unpause(None));
        assert_eq!(b.turns(), (vec![], vec![4]), "go ahead resumes the rest, and leaves what was frozen");
    }

    #[test]
    fn a_task_with_the_number_of_one_cleared_before_a_restart_is_placed_and_crossed_out() {
        let mut t = Tree::default();
        t.list(&[(1, "Play the jazz record".into(), Status::Working)]);
        t.add(None, "", "Play the jazz record", Some(1));
        t.found.insert(1, "Played side two".into());
        t.remove(1);
        assert!(t.unplaced().is_empty(), "cleared away, it does not come back");
        // Nothing was kept, so the worker counts from one again.
        t.back(&[]);
        t.list(&[(1, "Mute YouTube".into(), Status::Working)]);
        assert_eq!(t.unplaced(), [1]);
        let item = t.add(None, "", "Mute YouTube", Some(1));
        t.place_found();
        assert!(t.children(Some(item)).next().is_none(), "what the old one found is not under it");
        t.list(&[(1, "Mute YouTube".into(), Status::Done)]);
        assert!(t.done(t.get(item).unwrap()));
    }

    /// A trip with a canoe, which has a note, and a tent, both being worked on.
    fn trip() -> Trace {
        let trace = Trace::reading_with(Arc::new(|_| {}), idle(), Box::new(|_| Box::new(|_| None)));
        {
            let mut s = trace.0.state.lock().unwrap();
            s.tree.list(&[(1, "Reserve a canoe".into(), Status::Working), (2, "Buy a tent".into(), Status::Working)]);
            let topic = s.tree.add(None, "", "Camping trip", None); // 1
            let canoe = s.tree.add(Some(topic), "", "Reserve a canoe", Some(1)); // 2
            s.tree.add(Some(canoe), "When", "Friday", None); // 3
            s.tree.add(Some(topic), "", "Buy a tent", Some(2)); // 4
        }
        trace
    }

    fn left(t: &Trace) -> Vec<String> {
        t.0.state.lock().unwrap().tree.items.iter().map(|i| i.text.clone()).collect()
    }

    fn to_review(t: &Trace) -> Vec<u64> {
        let e = t.0.state.lock().unwrap().tree.event(true);
        e["items"].as_array().unwrap().iter().filter(|i| i["review"] == true).map(|i| i["id"].as_u64().unwrap()).collect()
    }

    fn state(t: &Trace, canoe: Status, tent: Status) {
        t.tasks(&[(1, "Reserve a canoe".into(), canoe), (2, "Buy a tent".into(), tent)]);
    }

    #[test]
    fn only_work_and_its_details_are_drawn_and_talk_is_kept() {
        let mut t = Tree::default();
        t.list(&[(1, "Find a playlist".into(), Status::Working)]);
        let visit = t.add(None, "", "Family visit", None); // 1
        t.add(Some(visit), "Note", "Family flying into town", None); // 2
        let music = t.add(None, "", "Spotify", None); // 3
        let find = t.add(Some(music), "", "Find a playlist", Some(1)); // 4
        t.add(Some(find), "Needs", "Binaural beats", None); // 5
        t.add(Some(music), "Note", "It was slow yesterday", None); // 6
        let aside = |t: &Tree| t.event(true)["items"].as_array().unwrap().iter().filter(|i| i["aside"] == true).map(|i| i["id"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!(aside(&t), [1, 2, 6]);
        assert!(t.outline().contains("Family flying into town"), "it is kept");
        // A request that is done stays, to be acknowledged, and work brings its topic back.
        t.list(&[(1, "Find a playlist".into(), Status::Done), (2, "Book a hotel".into(), Status::Waiting)]);
        t.add(Some(visit), "", "Book a hotel", Some(2)); // 7 or later
        assert_eq!(aside(&t), [2, 6]);
    }

    #[test]
    fn a_finished_request_stays_until_it_is_acknowledged() {
        let t = trip();
        assert!(to_review(&t).is_empty());
        state(&t, Status::Done, Status::Working);
        thread::sleep(Duration::from_millis(2300));
        assert_eq!(left(&t).len(), 4, "time takes nothing off");
        assert_eq!(to_review(&t), [2], "only what is done is to be acknowledged");
        t.act(2, Act::Acknowledge);
        assert_eq!(left(&t), ["Camping trip", "Buy a tent"], "it goes with its notes");
        // The worker still lists it, and it does not come back.
        state(&t, Status::Done, Status::Working);
        assert_eq!((left(&t).len(), t.0.state.lock().unwrap().place), (2, false));
        t.act(4, Act::Acknowledge);
        assert_eq!(left(&t).len(), 2, "what is not done cannot be acknowledged");
        state(&t, Status::Done, Status::Done);
        assert_eq!(to_review(&t), [4]);
        t.act(4, Act::Acknowledge);
        assert!(left(&t).is_empty(), "the topic goes with the last thing in it");
    }

    #[test]
    fn a_topic_acknowledges_all_that_is_done_in_it_and_nothing_else() {
        let t = trip();
        state(&t, Status::Done, Status::Working);
        t.act(1, Act::Acknowledge);
        assert_eq!(left(&t), ["Camping trip", "Buy a tent"]);
        let t = trip();
        state(&t, Status::Done, Status::Done);
        t.act(1, Act::Acknowledge);
        assert!(left(&t).is_empty());
    }

    #[test]
    fn dropping_or_removing_a_topic_leaves_what_is_done_in_it_to_be_acknowledged() {
        for by_menu in [true, false] {
            let t = trip();
            state(&t, Status::Done, Status::Working);
            if by_menu {
                t.act(1, Act::Remove);
            } else {
                let mut s = t.0.state.lock().unwrap();
                s.tree.apply(&ops(r#"{"ops":[{"op":"drop","id":"2"},{"op":"drop","id":"1"}]}"#).unwrap());
                assert_eq!(s.tree.stops, [2], "the work still going on is stopped");
            }
            assert_eq!(left(&t), ["Camping trip", "Reserve a canoe", "Friday"]);
            t.act(2, Act::Acknowledge);
            assert!(left(&t).is_empty());
        }
    }

    #[test]
    fn a_finished_request_with_work_below_it_is_done_and_leaves_that_work() {
        let t = trip();
        t.0.state.lock().unwrap().tree.items.iter_mut().filter(|i| i.id == 4).for_each(|i| i.under = Some(2));
        state(&t, Status::Done, Status::Working);
        assert_eq!(to_review(&t), [2]);
        t.act(2, Act::Acknowledge);
        assert_eq!(left(&t), ["Camping trip", "Buy a tent"]);
        assert_eq!(t.0.state.lock().unwrap().tree.get(4).unwrap().under, Some(1));
    }

    #[test]
    fn what_is_not_acknowledged_is_still_there_after_a_restart() {
        let t = trip();
        state(&t, Status::Done, Status::Done);
        t.act(4, Act::Acknowledge);
        let mut tree: Tree = serde_json::from_str(&serde_json::to_string(&t.0.state.lock().unwrap().tree).unwrap()).unwrap();
        let kept = |id: u32, text: &str| serde_json::from_value(json!({ "id": id, "text": text, "status": "done" })).unwrap();
        tree.back(&[kept(1, "Reserve a canoe"), kept(2, "Buy a tent")]);
        assert_eq!(tree.outline(), "1 Camping trip (done)\n  2 Reserve a canoe (task 1) (done)\n    3 When: Friday\n");
        assert!(tree.complete(tree.get(2).unwrap()));
    }

    #[test]
    fn an_item_crosses_itself_out_with_the_last_thing_below_it() {
        let mut t = Tree::default();
        t.apply(&ops(r#"{"ops":[{"op":"add","as":"a","text":"Garden"},{"op":"add","under":"a","label":"When","text":"Spring"},{"op":"add","as":"p","under":"a","text":"Dig a pond"},{"op":"add","under":"p","text":"Buy a liner"},
{"op":"add","under":"p","text":"Borrow a spade"},{"op":"add","text":"Party"},{"op":"add","under":"6","label":"Where","text":"At home"}]}"#).unwrap());
        let done = |t: &Tree| t.items.iter().filter(|i| t.done(i)).map(|i| i.id).collect::<Vec<_>>();
        t.list(&[(1, "Buy a liner".into(), Status::Done), (2, "Borrow a spade".into(), Status::Working)]);
        t.link(4, Some(1));
        t.link(5, Some(2));
        assert_eq!(done(&t), [4]);
        t.list(&[(2, "Borrow a spade".into(), Status::Done)]);
        assert_eq!(done(&t), [1, 3, 4, 5], "all the way up; a topic of details alone stays open");
        // What is said of it now is new, a detail as much as an idea, and opens
        // it up to the topic, until the person says that it is finished.
        t.apply(&ops(r#"{"ops":[{"op":"add","under":"1","label":"Price","text":"Forty dollars"}]}"#).unwrap());
        assert_eq!(done(&t), [3, 4, 5]);
        t.apply(&ops(r#"{"ops":[{"op":"done","id":"1"}]}"#).unwrap());
        assert_eq!(done(&t), [1, 3, 4, 5, 8]);
        t.apply(&ops(r#"{"ops":[{"op":"add","under":"4","text":"Return the old liner"}]}"#).unwrap());
        assert_eq!(done(&t), [5, 8]);
        t.tidy();
        assert_eq!(t.outline(), "1 Garden\n  2 When: Spring\n  3 Dig a pond\n    4 Buy a liner (task 1) (done)\n      9 Return the old liner\n6 Party\n  7 Where: At home\n");
        assert!(!t.working(1) && t.stops.is_empty(), "a finished task is not taken up again");
        // The person says that it is finished, with all that is in it.
        t.apply(&ops(r#"{"ops":[{"op":"done","id":"1"}]}"#).unwrap());
        assert_eq!(done(&t), [1, 3, 4, 9]);
        t.tidy();
        assert_eq!(t.outline(), "6 Party\n  7 Where: At home\n", "it goes with everything below it");
    }

    fn grown(o: &str) -> Tree {
        let mut t = Tree::default();
        t.apply(&ops(o).unwrap());
        t
    }

    fn crossed(t: &Tree) -> Vec<u32> {
        t.items.iter().filter(|i| t.done(i)).map(|i| i.id).collect()
    }

    /// 1 Website: 2 When, 3 Add a photo page (task 1): 4 Size, 5 Photos from
    /// last year (frozen), 6 Add captions (task 2): 7 Font; 8 Ask Sam.
    fn website() -> Tree {
        let mut t = grown(r#"{"ops":[{"op":"add","as":"a","text":"Website"},{"op":"add","under":"a","label":"When","text":"Friday"},{"op":"add","as":"p","under":"a","text":"Add a photo page"},
{"op":"add","under":"p","label":"Size","text":"Large"},{"op":"add","under":"p","text":"Photos from last year"},{"op":"add","as":"c","under":"p","text":"Add captions"},
{"op":"add","under":"c","label":"Font","text":"Small"},{"op":"add","under":"p","text":"Ask Sam about the lake ones"}]}"#);
        t.items[4].frozen = true;
        t.link(3, Some(1));
        t.link(6, Some(2));
        page(&mut t, Status::Working, Status::Waiting);
        t
    }

    fn page(t: &mut Tree, photos: Status, captions: Status) {
        t.list(&[(1, "Add a photo page".into(), photos), (2, "Add captions".into(), captions)]);
    }

    #[test]
    fn a_finished_task_is_crossed_out_with_its_notes_and_what_it_found() {
        let mut t = website();
        assert_eq!(crossed(&t), [0u32; 0]);
        // The task below it is still to be done, so it holds what is above it.
        page(&mut t, Status::Done, Status::Working);
        assert_eq!(crossed(&t), [4, 5, 8]);
        page(&mut t, Status::Done, Status::Stuck);
        t.tidy();
        assert_eq!((crossed(&t), t.items.len()), (vec![4, 5, 8], 8), "notes stay as long as their task does");
        page(&mut t, Status::Done, Status::Done);
        assert_eq!(crossed(&t), [1, 3, 4, 5, 6, 7, 8], "all but a detail of the topic itself");
        // What it found comes after its end.
        t.found.insert(1, "Twelve photos".into());
        t.place_found();
        assert_eq!(crossed(&t), [1, 3, 4, 5, 6, 7, 8, 9]);
        assert!(t.event(true)["items"].as_array().unwrap().iter().all(|i| i["done"] == (i["id"] != 2)));
        assert!(t.outline().contains("3 Add a photo page (task 1) (done)\n    4 Size: Large\n"), "a detail is no less true: {}", t.outline());
        // An idea that comes after the end is something new, and opens it again.
        t.apply(&ops(r#"{"ops":[{"op":"add","under":"3","text":"Print the best one"}]}"#).unwrap());
        assert_eq!(crossed(&t), [4, 5, 6, 7, 8, 9]);
        t.apply(&ops(r#"{"ops":[{"op":"drop","id":"10"}]}"#).unwrap());
        t.tidy();
        assert_eq!(t.outline(), "(empty)\n");
        assert!(t.stops.is_empty());
    }

    #[test]
    fn what_is_said_of_finished_work_is_not_crossed_out() {
        let mut t = website();
        page(&mut t, Status::Done, Status::Done);
        t.apply(&ops(r#"{"ops":[{"op":"add","under":"3","label":"Needs","text":"Dogs in them"},{"op":"add","under":"3","label":"Note","text":"Sam has more"}]}"#).unwrap());
        assert_eq!(crossed(&t), [4, 5, 6, 7, 8], "neither of them, nor what they are in");
        t.tidy();
        assert!(t.outline().contains("Needs: Dogs in them") && t.outline().contains("Note: Sam has more"), "nothing just said is thrown away");
        // Kept and brought back, it is the same.
        let mut b: Tree = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        let kept = [(1, "Add a photo page"), (2, "Add captions")].map(|(id, text)| {
            let mut k = crate::worker::Kept::default();
            (k.id, k.text, k.status) = (id, text.into(), Status::Done);
            k
        });
        let kept: Vec<_> = kept.into_iter().filter(|k| t.items.iter().any(|i| i.task == Some(k.id))).collect();
        b.back(&kept);
        assert_eq!((b.outline(), crossed(&b)), (t.outline(), crossed(&t)));
        // The task is taken up again with it, and ends with all of it.
        page(&mut t, Status::Working, Status::Done);
        page(&mut t, Status::Done, Status::Done);
        assert!(crossed(&t).contains(&9) && crossed(&t).contains(&10) && crossed(&t).contains(&1));
        // A detail that changes is as new as one that is added.
        t.apply(&ops(r#"{"ops":[{"op":"set","id":"9","text":"Cats in them"}]}"#).unwrap());
        assert!(!crossed(&t).contains(&9) && !crossed(&t).contains(&1));
    }

    #[test]
    fn a_task_taken_up_again_opens_its_notes_and_what_is_above_it() {
        let mut t = website();
        t.apply(&ops(r#"{"ops":[{"op":"done","id":"8"}]}"#).unwrap());
        page(&mut t, Status::Done, Status::Done);
        page(&mut t, Status::Working, Status::Done);
        assert_eq!(crossed(&t), [6, 7, 8], "what the person finished, and the other task, stay as they were");
        page(&mut t, Status::Done, Status::Done);
        page(&mut t, Status::Done, Status::Working);
        assert_eq!(crossed(&t), [4, 5, 8]);
        // "The website is finished", and then a task in it goes on after all.
        page(&mut t, Status::Done, Status::Done);
        t.apply(&ops(r#"{"ops":[{"op":"done","id":"1"}]}"#).unwrap());
        page(&mut t, Status::Done, Status::Working);
        assert_eq!(crossed(&t), [4, 5, 8]);
    }

    #[test]
    fn a_task_is_sized_by_what_is_noted_under_it_and_the_open_pieces_beside_it() {
        let mut t = website();
        assert_eq!(t.beside(2), ("Website".into(), vec!["Font: Small".to_string()], 3));
        assert_eq!(t.beside(1).1, ["Size: Large", "Photos from last year", "Font: Small", "Ask Sam about the lake ones"]);
        page(&mut t, Status::Done, Status::Working);
        assert_eq!(t.beside(2).2, 1, "what is crossed out is no longer open");
        assert_eq!(t.beside(9), Default::default());
    }

    #[test]
    fn a_note_that_becomes_a_task_is_open_again() {
        let mut t = website();
        page(&mut t, Status::Done, Status::Done);
        t.list(&[(3, "Ask Sam about the lake ones".into(), Status::Working)]);
        assert_eq!(t.says(3), None, "what is crossed out is not joined by itself");
        t.apply(&ops(r#"{"ops":[{"op":"add","under":"8","label":"Phone","text":"At work"}]}"#).unwrap());
        assert!(!crossed(&t).contains(&9), "it was said after the end");
        t.link(8, Some(3));
        assert_eq!(crossed(&t), [4, 5, 6, 7]);
        t.list(&[(3, "Ask Sam about the lake ones".into(), Status::Done)]);
        assert_eq!(crossed(&t), [1, 3, 4, 5, 6, 7, 8, 9]);
        // A task that ended before it got its place.
        let mut t = grown(r#"{"ops":[{"op":"add","as":"a","text":"Dig a pond"},{"op":"add","under":"a","text":"Two feet deep"}]}"#);
        t.list(&[(1, "Dig a pond".into(), Status::Done)]);
        t.link(1, Some(1));
        assert_eq!(crossed(&t), [1, 2]);
    }

    #[test]
    fn what_crossed_itself_out_is_not_started_again() {
        let mut t = grown(r#"{"ops":[{"op":"add","as":"a","text":"Garden"},{"op":"add","as":"p","under":"a","text":"Dig a pond"},{"op":"add","under":"p","text":"Buy a liner"},{"op":"add","under":"a","text":"Plant roses"}]}"#);
        t.list(&[(1, "Buy a liner".into(), Status::Done)]);
        t.link(3, Some(1));
        assert_eq!(crossed(&t), [2, 3]);
        let work = t.plan(1, r#"{"tasks":[{"item":4,"title":"Plant roses","same":[]}],"leave":[]}"#, "Start on the garden").unwrap();
        assert_eq!(work, [(4, "Plant roses".to_string())]);
        // Finished since it was asked for: the topic is no work of its own.
        let mut t = grown(r#"{"ops":[{"op":"add","as":"a","text":"Garden"},{"op":"add","under":"a","text":"Plant roses"},{"op":"done","id":"2"}]}"#);
        assert_eq!(t.plan(1, r#"{"tasks":[],"leave":[]}"#, "Start on the garden").unwrap(), []);
    }

    #[test]
    fn a_kept_tree_comes_back_with_the_same_things_crossed_out() {
        use crate::worker::Kept as Task;
        let task = |id, text: &str, status| {
            let mut t = Task::default();
            (t.id, t.text, t.status) = (id, text.into(), status);
            t
        };
        let back = |t: &Tree, photos, captions| {
            let mut b: Tree = serde_json::from_str(&serde_json::to_string(t).unwrap()).unwrap();
            b.back(&[task(1, "Add a photo page", photos), task(2, "Add captions", captions)]);
            b
        };
        let mut t = website();
        page(&mut t, Status::Done, Status::Done);
        assert_eq!(crossed(&back(&t, Status::Done, Status::Done)), crossed(&t));
        t.apply(&ops(r#"{"ops":[{"op":"add","under":"3","text":"Print the best one"}]}"#).unwrap());
        assert_eq!(crossed(&t), [4, 5, 6, 7, 8]);
        assert_eq!(crossed(&back(&t, Status::Done, Status::Done)), crossed(&t), "what came later is still open");
        // The list of tasks was kept a moment before the tree, or after it.
        assert_eq!(crossed(&back(&t, Status::Frozen, Status::Done)), [6, 7]);
        let mut t = website();
        assert_eq!(crossed(&back(&t, Status::Done, Status::Done)), [1, 3, 4, 5, 6, 7, 8]);
        // A tree kept before there was such a mark.
        page(&mut t, Status::Done, Status::Done);
        let mut old = serde_json::to_value(&t).unwrap();
        old["items"].as_array_mut().unwrap().iter_mut().for_each(|i| drop(i.as_object_mut().unwrap().remove("covered")));
        let old: Tree = serde_json::from_value(old).unwrap();
        assert_eq!(crossed(&back(&old, Status::Done, Status::Done)), [4, 6, 7], "its ideas may have come later");
    }

    #[test]
    fn a_task_put_below_the_idea_it_came_from_takes_its_place() {
        let mut t = Tree::default();
        t.apply(&ops(r#"{"ops":[{"op":"add","as":"a","text":"Camping trip"},{"op":"add","as":"c","under":"a","text":"Bring a canoe"},{"op":"add","under":"c","label":"Note","text":"Two seats"},{"op":"add","under":"a","text":"Dig a pond"}]}"#).unwrap());
        t.list(&[(1, "Reserve a canoe with two seats".into(), Status::Working), (2, "Buy a pond liner".into(), Status::Working)]);
        t.apply(&ops(r#"{"ops":[{"op":"add","under":"2","text":"Reserve a canoe","task":1},{"op":"add","under":"4","text":"Buy a pond liner","task":2}]}"#).unwrap());
        assert_eq!(t.outline(), "1 Camping trip\n  2 Reserve a canoe (task 1)\n    3 Note: Two seats\n  4 Dig a pond\n    5 Buy a pond liner (task 2)\n", "a part of an idea stays below it");
        // The words may be read before there is a task for them.
        let mut t = Tree::default();
        t.apply(&ops(r#"{"ops":[{"op":"add","as":"a","text":"Camping trip"},{"op":"add","under":"a","text":"Bring a canoe"}]}"#).unwrap());
        t.apply(&ops(r#"{"ops":[{"op":"add","as":"r","under":"2","text":"Reserve a canoe"},{"op":"add","under":"r","label":"Needs","text":"Two seats"}]}"#).unwrap());
        t.list(&[(1, "Reserve a canoe with two seats".into(), Status::Working)]);
        assert_eq!(t.says(1), Some(2));
        assert_eq!(t.outline(), "1 Camping trip\n  2 Reserve a canoe\n    3 Needs: Two seats\n");
    }

    #[test]
    fn a_task_joins_the_item_that_already_says_it() {
        let mut t = Tree::default();
        t.apply(&ops(r#"{"ops":[{"op":"add","as":"a","text":"Notes app"},{"op":"add","under":"a","text":"Add page numbers"}]}"#).unwrap());
        t.list(&[(3, "Add page numbers to the export".into(), Status::Working)]);
        t.apply(&ops(r#"{"ops":[{"op":"add","text":"Add page numbers to the export","task":3}]}"#).unwrap());
        assert_eq!(t.outline(), "1 Notes app\n  2 Add page numbers (task 3)\n");
    }

    #[test]
    fn words_that_ask_to_start_a_topic_add_no_item() {
        let mut t = project();
        t.apply(&ops(r#"{"ops":[{"op":"add","text":"Start working on the notes app"},{"op":"add","under":"1","text":"Work on notes app"}]}"#).unwrap());
        assert_eq!(t.items.len(), 8);
        t.apply(&ops(r#"{"ops":[{"op":"add","under":"1","text":"Work on the icons"}]}"#).unwrap());
        assert_eq!(t.items.len(), 9);
        // A topic that holds nothing to do is the work itself.
        assert_eq!(t.plan(8, r#"{"tasks":[],"leave":[]}"#, "Start on the garden").unwrap(), [(8, "Start on the garden".into())]);
    }

    #[test]
    fn a_request_is_left_when_the_finished_words_are_about_another_topic() {
        let answers = Arc::new(Mutex::new(vec![
            r#"{"ops":[],"about":"9"}"#,
            r#"{"ops":[{"op":"add","as":"s","text":"Workshop slides"}],"about":"s"}"#,
            r#"{"ops":[],"about":""}"#,
            r#"{"ops":[{"op":"add","as":"a","text":"Camping trip"},{"op":"add","as":"b","under":"a","text":"Find a campsite","task":1}],"about":"b"}"#,
        ]));
        let trace = Trace::reading_with(Arc::new(|_| {}), idle(), Box::new(move |_| {
            let answers = answers.clone();
            Box::new(move |_| answers.lock().unwrap().pop().map(str::to_string))
        }));
        let wait = || {
            let t = Instant::now();
            while !trace.settled() && t.elapsed() < Duration::from_secs(5) {
                thread::sleep(Duration::from_millis(5));
            }
        };
        // Mid-sentence, so the task is not placed by a reading of its own.
        trace.heard("find a", false);
        trace.tasks(&[(1, "Find a campsite".into(), Status::Waiting)]);
        trace.heard("find a campsite for the camping trip", true);
        wait();
        assert_eq!(trace.left(&[1]), Vec::<u32>::new(), "still about the trip");
        trace.heard("um yes", true);
        wait();
        assert_eq!(trace.left(&[1]), Vec::<u32>::new(), "words about nothing move on from nothing");
        trace.heard("the workshop slides look good", true);
        wait();
        assert_eq!(trace.left(&[1, 2]), [1]);
        trace.heard("something else", true);
        wait();
        assert_eq!(trace.left(&[1]), [1]);
    }

    #[test]
    fn a_change_of_mind_revises_the_item_that_is_there() {
        let mut t = camping();
        t.apply(&ops(r#"{"ops":[{"op":"set","id":"2","text":"Saturday"},{"op":"add","text":"camping trip"},{"op":"add","under":"99","text":"Lost"}]}"#).unwrap());
        assert_eq!(t.outline(), "1 Camping trip\n  2 When: Saturday\n  3 Find a campsite (task 1)\n    4 Needs: Fire pit\n5 Workshop slides\n  6 Open the slides (task 2)\n".replace("Camping", "camping"));
    }

    #[test]
    fn a_task_that_ends_crosses_out_its_item_and_what_it_found_goes_below() {
        let mut t = camping();
        t.list(&[(1, "Find a campsite".into(), Status::Done), (2, "Open the slides".into(), Status::Done)]);
        t.found.insert(1, "Pine Loop, $32 a night".into());
        t.place_found();
        let done: Vec<&str> = t.items.iter().filter(|i| t.done(i)).map(|i| i.text.as_str()).collect();
        assert_eq!(done, ["Camping trip", "Find a campsite", "Fire pit", "Workshop slides", "Open the slides", "Pine Loop, $32 a night"], "with its notes and their topics, but not a detail of a topic");
        assert!(t.outline().contains("Found: Pine Loop, $32 a night"));
        t.tidy();
        assert_eq!(t.outline(), "(empty)\n");
        assert!(t.unplaced().is_empty(), "a tidied task is not placed again");
        t.list(&[(2, "Open the slides".into(), Status::Working)]);
        assert_eq!(t.unplaced(), [2], "taken up again, it comes back");
    }

    #[test]
    fn a_task_is_shown_as_worked_on_only_while_the_worker_works_on_it() {
        let mut t = Tree::default();
        t.add(None, "", "Camping trip", None);
        let working = |t: &Tree| t.event(true)["items"].as_array().unwrap().iter().filter(|i| i["working"] == true).map(|i| i["id"].as_u64().unwrap()).collect::<Vec<_>>();
        let list = |t: &mut Tree, a, b| t.list(&[(7, "Find a campsite".into(), a), (8, "Reserve a canoe".into(), b)]);
        let (site, canoe) = (t.add(Some(1), "", "Find a campsite", Some(7)), t.add(Some(1), "", "Reserve a canoe", Some(8)));
        list(&mut t, Status::Waiting, Status::Waiting);
        assert_eq!(working(&t), [0u64; 0], "both wait");
        list(&mut t, Status::Working, Status::Waiting);
        assert_eq!(working(&t), [u64::from(site)]);
        list(&mut t, Status::Held, Status::Working);
        assert_eq!(working(&t), [u64::from(canoe)], "one that needs the person waits");
        list(&mut t, Status::Working, Status::Done);
        assert_eq!(working(&t), [u64::from(site)], "one that is done is worked on no more");
    }

    #[test]
    fn a_dropped_idea_goes_with_what_is_below_it_and_its_work_stops() {
        let mut t = camping();
        t.apply(&ops(r#"{"ops":[{"op":"done","id":"3"},{"op":"drop","id":"1"}]}"#).unwrap());
        assert_eq!(t.outline(), "5 Workshop slides\n  6 Open the slides (task 2)\n");
        assert_eq!(t.stops, [1]);
        t.list(&[(2, "Open the slides".into(), Status::Skipped)]);
        assert_eq!((t.outline().as_str(), t.stops.len()), ("5 Workshop slides\n", 1), "a skipped task's item goes too");
    }

    #[test]
    fn a_dropped_topic_stops_each_of_its_tasks_once_and_no_other() {
        let mut t = camping();
        t.list(&[(3, "Rent a canoe".into(), Status::Working), (4, "Buy a tent".into(), Status::Done)]);
        t.apply(&ops(r#"{"ops":[{"op":"add","under":"3","text":"Rent a canoe","task":3},{"op":"add","under":"1","text":"Buy a tent","task":4},{"op":"drop","id":"1"},{"op":"drop","id":"3"}]}"#).unwrap());
        assert_eq!(t.outline(), "1 Camping trip (done)\n  8 Buy a tent (task 4) (done)\n5 Workshop slides\n  6 Open the slides (task 2)\n", "what is done waits to be acknowledged");
        let then = t.tasks.clone();
        let mut stops = t.take_stops(&then);
        stops.sort();
        assert_eq!(stops, [1, 3], "finished work has nothing to stop");
        // The command path skips the same task, and the worker's lists come late.
        t.list(&[(1, "Find a campsite".into(), Status::Working)]);
        t.list(&[(1, "Find a campsite".into(), Status::Skipped)]);
        t.list(&[(1, "Find a campsite".into(), Status::Skipped)]);
        assert!(t.unplaced().is_empty() && t.stops.is_empty());
    }

    #[test]
    fn a_task_asked_for_in_other_words_during_the_reading_goes_on() {
        let mut t = camping();
        let then = t.tasks.clone();
        t.list(&[(1, "Find a cabin".into(), Status::Working)]);
        t.apply(&ops(r#"{"ops":[{"op":"drop","id":"3"}]}"#).unwrap());
        assert!(t.take_stops(&then).is_empty());
        assert_eq!(t.unplaced(), [1], "and is placed again");
    }

    #[test]
    fn skipping_or_tidying_one_task_leaves_the_work_below_it() {
        let mut t = camping();
        t.list(&[(3, "Rent a canoe".into(), Status::Working)]);
        t.apply(&ops(r#"{"ops":[{"op":"add","under":"3","text":"Rent a canoe","task":3}]}"#).unwrap());
        t.list(&[(1, "Find a campsite".into(), Status::Done)]);
        t.tidy();
        assert!(t.outline().contains("3 Find a campsite (task 1)") && t.outline().contains("Rent a canoe (task 3)"));
        t.list(&[(1, "Find a campsite".into(), Status::Skipped)]);
        assert!(t.outline().contains("3 Find a campsite\n") && t.outline().contains("Rent a canoe (task 3)"));
        assert!(t.stops.is_empty());
    }

    #[test]
    fn only_a_finished_utterance_drops_a_thing_and_stops_its_work() {
        let stopped: Arc<Mutex<Vec<u32>>> = Arc::default();
        let s2 = stopped.clone();
        let trace = Trace::reading_with(
            Arc::new(|_| {}),
            Work { stop: Box::new(move |t| s2.lock().unwrap().push(t)), ..idle() },
            Box::new(|_| Box::new(|q| Some(if q.contains("forget the mountains") { r#"{"ops":[{"op":"drop","id":"1"}]}"# } else { r#"{"ops":[]}"# }.into()))),
        );
        let settle = || {
            thread::sleep(Duration::from_millis(100));
            let t0 = Instant::now();
            while !trace.settled() && t0.elapsed() < Duration::from_secs(3) {
                thread::sleep(Duration::from_millis(10));
            }
        };
        trace.open(true);
        trace.tasks(&[(7, "Find a mountain trail".into(), Status::Working)]);
        settle();
        trace.heard("you know what forget the mountains", false);
        settle();
        assert!(stopped.lock().unwrap().is_empty() && trace.outline().contains("trail"));
        trace.heard("you know what forget the mountains", true);
        settle();
        assert_eq!((stopped.lock().unwrap().as_slice(), trace.outline().as_str()), (&[7][..], "(empty)\n"));
    }

    #[test]
    fn an_idea_becomes_a_task_in_its_place() {
        let mut t = Tree::default();
        t.apply(&ops(r#"{"ops":[{"op":"add","as":"a","text":"Camping trip"},{"op":"add","as":"c","under":"a","text":"Bring a canoe"},{"op":"add","under":"c","label":"Needs","text":"Two seats"}]}"#).unwrap());
        assert_eq!(t.event(true)["items"][1]["task"], false);
        t.list(&[(4, "Reserve the canoe".into(), Status::Working)]);
        t.apply(&ops(r#"{"ops":[{"op":"link","id":"2","task":4,"text":"Reserve a canoe"}]}"#).unwrap());
        assert_eq!(t.outline(), "1 Camping trip\n  2 Reserve a canoe (task 4)\n    3 Needs: Two seats\n");
        assert_eq!(t.words(4), "- Camping trip\n  - Reserve a canoe (this request)\n    - Needs: Two seats");
    }

    #[test]
    fn a_reading_sees_the_whole_title_of_a_task_that_runs() {
        let mut t = camping();
        t.list(&[(1, "Find a campsite in the mountains.".into(), Status::Working)]);
        t.set(3, "Find a campsite");
        assert!(t.question(&[], &[], "forget the mountains").contains("Find a campsite (task 1: Find a campsite in the mountains)"));
        assert!(t.outline().contains("Find a campsite (task 1)\n"));
    }

    #[test]
    fn a_task_with_no_place_yet_is_given_the_whole_tree_unmarked() {
        let mut t = camping();
        t.list(&[(9, "Reserve the canoe".into(), Status::Working)]);
        let all = t.words(9);
        assert!(all.contains("- Camping trip") && all.contains("- Workshop slides") && !all.contains("this request"), "{all}");
        assert!(!t.words(1).contains("Workshop slides"));
    }

    #[test]
    fn a_part_of_an_idea_stands_below_it_and_the_idea_keeps_its_words() {
        let mut t = Tree::default();
        t.apply(&ops(r#"{"ops":[{"op":"add","as":"a","text":"Book club"},{"op":"add","as":"b","under":"a","text":"Quiz night"},{"op":"add","under":"b","label":"Needs","text":"Teams of four"}]}"#).unwrap());
        t.list(&[(5, "Write the quiz night invitation".into(), Status::Working)]);
        t.apply(&ops(r#"{"ops":[{"op":"add","under":"2","text":"Write the invitation","task":5}]}"#).unwrap());
        assert_eq!(t.outline(), "1 Book club\n  2 Quiz night\n    3 Needs: Teams of four\n    4 Write the invitation (task 5)\n");
    }

    #[test]
    fn a_topic_never_becomes_a_task_and_a_wrong_topic_is_put_right() {
        let mut t = camping();
        t.list(&[(7, "Pack the lantern".into(), Status::Working), (8, "Print the workshop handouts".into(), Status::Waiting), (9, "Compare campsites by price".into(), Status::Waiting)]);
        let before = t.outline();
        let line = |t: &Tree, n: u32| t.outline().lines().find(|l| l.contains(&format!("(task {n})"))).unwrap().to_string();
        let topic = |t: &Tree, n: u32| t.items.iter().find(|i| i.task == Some(n)).map(|i| t.get(t.root(i.id)).unwrap().text.clone()).unwrap();
        // Linked to a topic, the work goes below it and the topic keeps its name.
        t.apply(&ops(r#"{"ops":[{"op":"link","id":"1","task":7,"text":"Pack the lantern"}]}"#).unwrap());
        assert!(line(&t, 7).starts_with("  "), "{}", t.outline());
        assert_eq!(topic(&t, 7), "Camping trip");
        // Linked into the camping trip, work for the workshop goes to the workshop.
        t.apply(&ops(r#"{"ops":[{"op":"link","id":"3","task":8,"text":"Print handouts"}]}"#).unwrap());
        assert_eq!(topic(&t, 8), "Workshop slides");
        t.apply(&ops(r#"{"ops":[{"op":"link","id":"1","task":9}]}"#).unwrap());
        assert_eq!(topic(&t, 9), "Camping trip");
        for l in before.lines() {
            assert!(t.outline().contains(l), "{l} is as it was in\n{}", t.outline());
        }
    }

    #[test]
    fn a_task_linked_to_an_idea_it_has_nothing_to_do_with_stands_on_its_own() {
        let mut t = Tree::default();
        t.apply(&ops(r#"{"ops":[{"op":"add","as":"a","text":"Book club"},{"op":"add","under":"a","text":"Film night"}]}"#).unwrap());
        t.list(&[(5, "Open the music player".into(), Status::Working)]);
        t.apply(&ops(r#"{"ops":[{"op":"link","id":"2","task":5,"text":"Open music player"}]}"#).unwrap());
        assert_eq!(t.outline(), "1 Book club\n  2 Film night\n3 Open music player (task 5)\n");
    }

    #[test]
    fn an_item_that_reads_as_its_tasks_title_follows_it() {
        let mut t = Tree::default();
        t.list(&[(1, "Find a hotel for two nights.".into(), Status::Working), (2, "Rent two bikes".into(), Status::Working)]);
        t.add(None, "", "Find a hotel for two nights", Some(1));
        t.add(None, "", "Bikes", Some(2));
        t.list(&[(1, "Find a hotel for three nights.".into(), Status::Working), (2, "Rent three bikes".into(), Status::Working)]);
        assert_eq!(t.outline(), "1 Find a hotel for three nights (task 1)\n2 Bikes (task 2)\n", "words of its own stay");
    }

    #[test]
    fn a_subject_is_known_whatever_the_ending_of_its_words() {
        assert_eq!(subject("Put up shelves for the camping canoes"), ["shelf", "camp", "canoe"]);
        assert_eq!(subject("Find a shelf for Friday"), ["shelf"]);
    }

    #[test]
    fn a_second_task_for_a_taken_item_goes_beside_it() {
        let mut t = camping();
        t.apply(&ops(r#"{"ops":[{"op":"done","id":"1"}]}"#).unwrap());
        t.list(&[(1, "Find a campsite".into(), Status::Done), (3, "Book the Pine Loop campsite.".into(), Status::Working)]);
        t.apply(&ops(r#"{"ops":[{"op":"link","id":"3","task":3}]}"#).unwrap());
        assert!(t.outline().starts_with("1 Camping trip\n  2 When: Friday\n  3 Find a campsite (task 1) (done)\n    4 Needs: Fire pit\n  7 Book the Pine Loop campsite (task 3)\n"), "{}", t.outline());
    }

    #[test]
    fn a_task_that_comes_mid_sentence_is_offered_only_with_the_final_words() {
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let a2 = asked.clone();
        let trace = Trace::reading_with(
            Arc::new(|_| {}),
            idle(),
            Box::new(move |_| {
                let a = a2.clone();
                Box::new(move |q| {
                    a.lock().unwrap().push(q.to_string());
                    // Every reading would rename the first item.
                    Some(r#"{"ops":[{"op":"set","id":"1","text":"Reserve a campsite"}]}"#.into())
                })
            }),
        );
        let settle = || {
            let t0 = Instant::now();
            while !trace.settled() && t0.elapsed() < Duration::from_secs(3) {
                thread::sleep(Duration::from_millis(5));
            }
        };
        let questions = || asked.lock().unwrap().clone();
        let text = || trace.0.state.lock().unwrap().tree.items[0].text.clone();
        trace.open(true);
        trace.tasks(&[(1, "Find a campsite".into(), Status::Working)]);
        settle();
        assert_eq!(text(), "Find a campsite");
        let n = questions().len();

        trace.heard("go ahead and", false);
        trace.tasks(&[(1, "Find a campsite".into(), Status::Working), (2, "Reserve a campsite".into(), Status::Working)]);
        thread::sleep(Duration::from_millis(80));
        assert_eq!(questions().len(), n, "a task alone wakes no reading mid-sentence");
        trace.heard("go ahead and reserve that lovely old canoe", false);
        thread::sleep(Duration::from_millis(80));
        assert_eq!(questions().len(), n + 1);
        assert!(questions()[n].contains("(none unplaced)"), "{}", questions()[n]);
        assert_eq!(text(), "Find a campsite", "half a sentence renames no task's item");
        assert_eq!(trace.0.state.lock().unwrap().tree.unplaced(), [2]);

        trace.tasks(&[(1, "Find a campsite".into(), Status::Working), (2, "Reserve a canoe".into(), Status::Working)]);
        trace.heard("go ahead and reserve that lovely old canoe", true);
        settle();
        assert!(questions()[n + 1].contains("2 unplaced: Reserve a canoe"), "{}", questions()[n + 1]);
        assert!(trace.0.state.lock().unwrap().tree.unplaced().is_empty());
    }

    #[test]
    fn words_are_read_while_it_is_closed_and_a_pause_holds_only_unfinished_ones() {
        let shown: Arc<Mutex<Vec<Value>>> = Arc::default();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let (s2, a2) = (shown.clone(), asked.clone());
        let trace = Trace::reading_with(
            Arc::new(move |e| s2.lock().unwrap().push(e)),
            idle(),
            Box::new(move |_| {
                let a = a2.clone();
                Box::new(move |q| {
                    a.lock().unwrap().push(q.to_string());
                    Some(r#"{"ops":[]}"#.into())
                })
            }),
        );
        let settle = || {
            let t0 = Instant::now();
            while !trace.settled() && t0.elapsed() < Duration::from_secs(3) {
                thread::sleep(Duration::from_millis(5));
            }
        };
        trace.heard("we could plan a trip some day soon", false);
        thread::sleep(Duration::from_millis(80));
        assert!(asked.lock().unwrap().is_empty(), "unfinished words wait while it is closed");
        trace.heard("plan a trip", true);
        settle();
        assert!(asked.lock().unwrap()[0].contains("plan a trip"));

        trace.open(true);
        trace.heard("and book the train", true);
        trace.pause(true);
        trace.tasks(&[(7, "Plan the trip.".into(), Status::Working)]);
        settle();
        let read = asked.lock().unwrap()[1..].join("\n");
        assert!(read.contains("and book the train") && read.contains("7 unplaced: Plan the trip."), "said before the pause, it is read and placed during it: {read}");
        let n = asked.lock().unwrap().len();
        trace.heard("a sentence of quite a few words", false);
        thread::sleep(Duration::from_millis(80));
        assert_eq!(asked.lock().unwrap().len(), n, "nothing still being spoken is read while paused");
        trace.pause(false);
        let last = || shown.lock().unwrap().last().cloned().unwrap();
        assert_eq!((&last()["items"][0]["text"], &last()["items"][0]["task"]), (&json!("Plan the trip"), &json!(true)), "a task no reading linked stands on its own");
        trace.tasks(&[(7, "Plan the trip.".into(), Status::Done)]);
        assert_eq!(last()["items"][0]["done"], true);
    }

    #[test]
    fn ideas_show_while_the_words_are_still_being_spoken() {
        let shown: Arc<Mutex<Vec<Value>>> = Arc::default();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let (s2, a2) = (shown.clone(), asked.clone());
        let trace = Trace::reading_with(
            Arc::new(move |e| s2.lock().unwrap().push(e)),
            Work { stop: Box::new(|t| panic!("a brainstorm stopped task {t}")), add: Box::new(|t| panic!("a brainstorm started {t:?}")), ..idle() },
            Box::new(move |_| {
                let a = a2.clone();
                Box::new(move |q| {
                    a.lock().unwrap().push(q.to_string());
                    Some(r#"{"ops":[{"op":"add","as":"a","text":"Camping trip"},{"op":"add","under":"a","label":"Where","text":"By the lake"},{"op":"add","under":"a","label":"Where","text":"In the mountains"},{"op":"add","under":"a","text":"Bring a canoe"}]}"#.into())
                })
            }),
        );
        trace.open(true);
        trace.heard("maybe a camping trip by the lake or in the mountains with a canoe", false);
        let t0 = Instant::now();
        while !trace.outline().contains("canoe") && t0.elapsed() < Duration::from_secs(3) {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(asked.lock().unwrap()[0].contains("(still talking)"));
        let last = shown.lock().unwrap().last().cloned().unwrap();
        assert_eq!(trace.outline(), "1 Camping trip\n  2 Where: By the lake\n  3 Where: In the mountains\n  4 Bring a canoe\n");
        assert!(last["items"].as_array().unwrap().iter().all(|i| i["task"] == false), "an idea is not a task");
        // The finished utterance says the same again; nothing is written twice.
        trace.heard("maybe a camping trip by the lake or in the mountains with a canoe", true);
        thread::sleep(Duration::from_millis(80));
        while !trace.settled() && t0.elapsed() < Duration::from_secs(6) {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(asked.lock().unwrap().len(), 2);
        assert_eq!(trace.outline().lines().count(), 4);
    }
}
