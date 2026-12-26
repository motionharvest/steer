//! How large a request is, and so which model does it and how hard that thinks.
//!
//! A click needs no thought and a project needs much of it. So each task is a
//! quick action, a change or a large piece of work, and [`WORK`] says what
//! runs for each: a level is changed there and nowhere else.
//!
//! The size is found while the task waits for the person to finish talking
//! (see `ready.rs`), and never holds up its start. Haiku is asked as the task
//! is added, and again when its words or what is noted under it change. When
//! no answer is there as it starts, [`guess`] goes by its words. What the
//! person says about it, "think hard about this" or "keep it quick", decides
//! above both.
//!
//! A topic started by its name is sized once as a whole, by the reading that
//! makes its tasks (`START` in `trace.rs`). Each piece then takes the larger of
//! its own size and the whole's, except a quick action, which stays quick.

use crate::haiku::{first, Haiku};
use crate::voice::words;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Size {
    Quick,
    Change,
    Large,
}

/// The model of each size, smallest first, and how hard it thinks. A model of
/// Claude's runs as `claude`, any other as `codex` (see `agent_command` in
/// `worker.rs`).
pub const WORK: [(Size, &str, &str); 3] = [
    (Size::Quick, "claude-sonnet-5-6", "low"),
    (Size::Change, "claude-sonnet-5-6", "medium"),
    (Size::Large, "claude-sonnet-5-6", "high"),
];

/// Whether a model is one of Claude's.
pub fn claude(model: &str) -> bool {
    model.starts_with("claude")
}

/// Whether any size's work goes to Codex.
pub fn uses_codex() -> bool {
    WORK.iter().any(|(size, ..)| !claude(&size.model()))
}

impl Size {
    /// The next size up; the largest stays as it is.
    pub fn up(self) -> Size {
        WORK[(self as usize + 1).min(WORK.len() - 1)].0
    }

    pub fn down(self) -> Option<Size> {
        (self as usize).checked_sub(1).map(|i| WORK[i].0)
    }

    /// The size of a piece of a topic that is started as a whole: what takes
    /// thought takes as much as the whole does, and a quick action stays one.
    pub fn within(self, whole: Option<Size>) -> Size {
        if self == Size::Quick { self } else { self.max(whole.unwrap_or(self)) }
    }

    /// Its model, or `STEER_MODEL` for every size.
    pub fn model(self) -> String {
        std::env::var("STEER_MODEL").ok().filter(|m| !m.is_empty()).unwrap_or_else(|| WORK[self as usize].1.into())
    }

    pub fn effort(self) -> &'static str {
        WORK[self as usize].2
    }
}

/// Whether a turn failed because the plan does not have the model, or
/// has no more of that one: "The 'gpt-…' model is not supported when using
/// Codex with a ChatGPT account." A limit on the whole account names no model.
pub fn refused(error: &str) -> bool {
    let e = error.to_lowercase();
    (e.contains("model") && ["is not supported", "does not exist", "do not have access", "requires a newer version"].iter().any(|r| e.contains(r))) || e.contains("hit your usage limit for ")
}

const LARGE: &[&str] = &[
    "think hard", "think harder", "think really hard", "think very hard", "think deeply", "think carefully", "think it through", "think this through", "think that through", "take your time", "take all the time",
    "take as much time", "take as long as",
];
const QUICK: &[&str] = &["keep it quick", "keep this quick", "make it quick", "be quick", "do it quickly", "do this quickly", "dont overthink", "dont think too hard", "dont think too much"];
/// Words that may stand before one of those without changing it.
const OPENERS: &[&str] = &["steer", "hey", "please", "just", "ok", "okay", "yes", "so", "well", "also", "now", "then", "um", "uh", "really", "you", "can", "could", "should", "and", "but"];
const ASKED: &[&str] = &["i want you to ", "i need you to ", "id like you to "];
/// Words after it that only say what it is about.
const ABOUT: &[&str] = &["this", "that", "it", "one", "on", "about", "with", "for", "me", "please", "steer", "though", "them", "these", "those", "the", "task", "request", "you", "need"];

/// Reads one clause as what the person says about the size, and whether it
/// says no more than that. "I have to think hard about this" is about them.
fn clause(text: &str) -> Option<(Size, bool)> {
    let said = words(text).join(" ");
    let said = ASKED.iter().find_map(|a| said.strip_prefix(a)).unwrap_or(&said);
    let rest = said.split(' ').skip_while(|w| OPENERS.contains(w)).collect::<Vec<_>>().join(" ");
    let sizes = LARGE.iter().map(|p| (p, Size::Large)).chain(QUICK.iter().map(|p| (p, Size::Quick)));
    sizes.filter_map(|(p, size)| Some((size, rest.strip_prefix(p)?))).find(|(_, more)| more.is_empty() || more.starts_with(' ')).map(|(size, more)| (size, more.split_whitespace().all(|w| ABOUT.contains(&w))))
}

/// Where each clause of `text` begins and ends.
fn clauses(text: &str) -> Vec<(usize, usize)> {
    let mut out = vec![];
    let (mut from, mut at) = (0, 0);
    while let Some(c) = text[at..].chars().next() {
        let joint = [" and ", " but "].iter().find(|j| text[at..].starts_with(*j)).map(|j| j.len());
        if joint.is_some() || [',', '.', ';', '!', '?', '\u{2014}'].contains(&c) {
            out.push((from, at));
            at += joint.unwrap_or(c.len_utf8());
            from = at;
        } else {
            at += c.len_utf8();
        }
    }
    out.push((from, text.len()));
    out.retain(|(a, b)| !words(&text[*a..*b]).is_empty());
    out
}

/// The size the person asks for in `text`, the last one when they say two.
pub fn wish(text: &str) -> Option<Size> {
    clauses(text).iter().rev().find_map(|(a, b)| clause(&text[*a..*b])).map(|(size, _)| size)
}

/// A request without the clauses at its ends that only say how hard to think
/// about it; empty when it says nothing else.
pub fn plain(text: &str) -> String {
    let mut parts = clauses(text);
    let only = |p: Option<&(usize, usize)>| p.is_some_and(|(a, b)| clause(&text[*a..*b]).is_some_and(|c| c.1));
    if !parts.iter().any(|p| only(Some(p))) {
        return text.trim().to_string();
    }
    while only(parts.last()) {
        parts.pop();
    }
    while only(parts.first()) {
        parts.remove(0);
    }
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else { return String::new() };
    text[first.0..last.1].trim().to_string()
}

/// Things that are worked on, and not only opened or clicked.
const THINGS: &[&str] = &[
    "code", "project", "repo", "repository", "app", "website", "site", "page", "pages", "document", "documents", "doc", "docs", "report", "letter", "essay", "article", "slides", "deck", "presentation",
    "spreadsheet", "script", "function", "bug", "bugs", "readme", "branch", "proposal", "application", "budget", "database", "tests",
];
const MAKING: &[&str] = &["write", "rewrite", "fix", "build", "make", "add", "change", "edit", "draft", "create", "design", "redesign", "update", "refactor", "finish"];
const SHOWING: &[&str] = &["open", "show", "play", "pause", "close", "stop", "scroll", "switch", "launch", "go", "bring", "minimize", "maximize", "mute", "turn", "print", "save"];

/// The size by the words alone, for a task that starts before Haiku answers.
pub fn guess(text: &str) -> Size {
    let said = words(text);
    let has = |list: &[&str]| said.iter().any(|w| list.contains(&w.as_str()));
    let shows = said.iter().find(|w| !OPENERS.contains(&w.as_str())).is_some_and(|w| SHOWING.contains(&w.as_str()));
    match has(THINGS) && (!shows || has(MAKING)) {
        true => Size::Change,
        false => Size::Quick,
    }
}

/// The size of a piece of a whole by its words alone. "Plan the meals" names
/// nothing [`guess`] knows, but in a larger whole it is work all the same.
pub fn guess_within(text: &str, whole: Option<Size>) -> Size {
    const LOOKING: &[&str] = &["look", "check", "read", "send", "copy", "move"];
    let said = words(text);
    let short = said.iter().find(|w| !OPENERS.contains(&w.as_str())).is_none_or(|w| SHOWING.contains(&w.as_str()) || LOOKING.contains(&w.as_str()));
    match guess(text) {
        Size::Quick if !short => Size::Change.min(whole.unwrap_or(Size::Quick)).within(whole),
        size => size.within(whole),
    }
}

/// What kind of quick action on the screen a task is, by its first word: one
/// agent does several of one kind together.
pub fn kind(text: &str) -> Option<&'static str> {
    let said = words(text);
    let first = said.iter().find(|w| !OPENERS.contains(&w.as_str()))?;
    Some(match first.as_str() {
        "close" | "quit" | "exit" => "close",
        "open" | "launch" => "open",
        "minimize" | "minimise" | "hide" => "minimize",
        "maximize" | "maximise" => "maximize",
        "show" => "show",
        "move" => "move",
        _ => return None,
    })
}

const LIMIT: Duration = Duration::from_secs(8);

const PROMPT: &str = r#"A person talks to an assistant that works on their computer. You get one request of theirs and say how much work it is, so that the right worker takes it. Each larger worker thinks better and is slower to begin.

quick: something is there at once by a click or a short look. Open, show, play, close, move, copy, print or send something; look up one fact; answer a question; change one setting; write a line or two of plain text somewhere.
change: something is made or changed with care, in one place. Fix a bug, change a page or a part of an app, write a letter, an email that needs thought or a page of text, fill in a form, tidy up a file, compare a few things. Or a problem of theirs is worked out: help them figure out what to do, or how to go about something.
large: many parts, or hard thinking. Build an app, a site or a whole feature, change how a project works throughout, write a report or a set of slides, plan something with many sides, research a question in many places, find a fault nobody has understood.

"added" is what they said about it later. "topic" is what it belongs to, "noted" is what is known about it, and "related" counts the other open pieces of that topic. They tell you what the request means and how much it holds. A topic that is large does not make a small piece of it large: "Open the slides" is quick in any topic. A request for a whole topic is as large as what the topic holds.

Judge the work and not how long the request is. Between two sizes, take the smaller one.

Answer with one JSON object and nothing else: {"size": "quick"} or {"size": "change"} or {"size": "large"}"#;

/// What a size is found from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Asked {
    pub request: String,
    pub added: Vec<String>,
    pub topic: String,
    pub noted: Vec<String>,
    pub related: usize,
}

impl Asked {
    fn question(&self) -> String {
        json!({ "request": self.request, "added": self.added, "topic": self.topic, "noted": self.noted, "related": self.related }).to_string()
    }
}

pub(crate) fn answer(text: &str) -> Option<Size> {
    let v: Value = serde_json::from_str(text.get(text.find('{')?..=text.rfind('}')?)?).ok()?;
    serde_json::from_value(v["size"].clone()).ok()
}

/// Asks for a request's size; the answer goes to `then`, on a thread of its own.
pub type Ask = Box<dyn FnMut(&Asked, Box<dyn FnOnce(Size) + Send>) + Send>;

/// Asks Haiku.
pub fn haiku() -> Ask {
    let mut haiku = Haiku::new(PROMPT);
    Box::new(move |asked, then| {
        let job = haiku.ask(&asked.question());
        std::thread::spawn(move || {
            if let Some(size) = first(&[job], LIMIT).ok().flatten().and_then(|a| answer(&a)) {
                then(size);
            }
        });
    })
}

/// Finds the size of each task that waits, as they and the tree change.
pub struct Sizes(Mutex<Sender<()>>);

impl Sizes {
    /// `look` gives what is known of the tasks that wait, or `None` once the
    /// session is over; `tell` is given each size that is still about that.
    pub fn new(mut ask: Ask, look: impl Fn() -> Option<Vec<(u32, Asked)>> + Send + 'static, tell: impl Fn(u32, Size) + Send + Sync + 'static) -> Sizes {
        let (tx, rx) = channel();
        let tell = Arc::new(tell);
        std::thread::spawn(move || {
            let asked: Arc<Mutex<HashMap<u32, Asked>>> = Arc::default();
            loop {
                if let Err(RecvTimeoutError::Disconnected) = rx.recv_timeout(Duration::from_secs(1)) {
                    return;
                }
                while rx.try_recv().is_ok() {}
                let Some(waiting) = look() else { return };
                for (id, now) in waiting {
                    if asked.lock().unwrap().get(&id) == Some(&now) {
                        continue;
                    }
                    asked.lock().unwrap().insert(id, now.clone());
                    let (asked, tell, about) = (asked.clone(), tell.clone(), now.clone());
                    ask(&now, Box::new(move |size| {
                        // Its words changed since: the newer question counts.
                        let newest = asked.lock().unwrap().get(&id) == Some(&about);
                        if newest {
                            tell(id, size);
                        }
                    }));
                }
            }
        });
        Sizes(Mutex::new(tx))
    }

    /// The tasks, or what is noted about them, may have changed.
    pub fn changed(&self) {
        let _ = self.0.lock().unwrap().send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_words_say_the_size_and_leave_the_title() {
        for (said, size, title) in [
            ("Write the grant letter, and think hard about this.", Some(Size::Large), "Write the grant letter"),
            ("Take your time. Write the grant letter", Some(Size::Large), "Write the grant letter"),
            ("Look up the opening hours and keep it quick", Some(Size::Quick), "Look up the opening hours"),
            ("Please think hard about how the letter ends", Some(Size::Large), "Please think hard about how the letter ends"),
            ("I want you to think really hard about it", Some(Size::Large), ""),
            ("Don't overthink it", Some(Size::Quick), ""),
            ("I have to think hard about this", None, "I have to think hard about this"),
            ("Tell her to take your time", None, "Tell her to take your time"),
            ("Open salt, pepper and lime", None, "Open salt, pepper and lime"),
            ("Be quicker at the start", None, "Be quicker at the start"),
        ] {
            assert_eq!((wish(said), plain(said).as_str()), (size, title), "{said}");
        }
    }

    #[test]
    fn a_task_with_no_answer_goes_by_its_words() {
        for said in ["Open the project folder", "Turn down the music", "Show the budget", "Look up the weather", "Fix the wifi"] {
            assert_eq!(guess(said), Size::Quick, "{said}");
        }
        for said in ["Fix the bug in the login code", "Write the grant letter", "Open the website and change the title"] {
            assert_eq!(guess(said), Size::Change, "{said}");
        }
    }

    #[test]
    fn a_piece_takes_the_larger_of_its_own_size_and_the_wholes() {
        let large = Some(Size::Large);
        assert_eq!([Size::Quick, Size::Change, Size::Large].map(|s| s.within(large)), [Size::Quick, Size::Large, Size::Large]);
        assert_eq!([Size::Quick, Size::Change, Size::Large].map(|s| s.within(Some(Size::Quick))), [Size::Quick, Size::Change, Size::Large]);
        for (said, whole, size) in [("Plan the meals", large, Size::Large), ("Open the home page", large, Size::Quick), ("Look up the ferry times", large, Size::Quick), ("Plan the meals", Some(Size::Quick), Size::Quick), ("Plan the meals", None, Size::Quick), ("Fix the bug", None, Size::Change)] {
            assert_eq!(guess_within(said, whole), size, "{said}");
        }
    }

    #[test]
    fn a_refused_model_is_told_from_a_failed_turn() {
        assert!(refused("The 'gpt-6.3-astra' model is not supported when using Codex with a ChatGPT account."));
        assert!(refused("You've hit your usage limit for GPT-6.3-Astra. Switch to another model now, or try again at 5pm."));
        for other in ["You've hit your usage limit. Visit https://chatgpt.com/settings/usage", "stream disconnected before completion", "the turn failed"] {
            assert!(!refused(other), "{other}");
        }
    }

    #[test]
    fn it_is_asked_again_only_when_what_is_known_changes() {
        type Then = Box<dyn FnOnce(Size) + Send>;
        let (asks, told): (Arc<Mutex<Vec<(Asked, Then)>>>, Arc<Mutex<Vec<(u32, Size)>>>) = Default::default();
        let known = Arc::new(Mutex::new(Asked { request: "Write the letter".into(), ..Asked::default() }));
        let s = {
            let (asks, told, known) = (asks.clone(), told.clone(), known.clone());
            Sizes::new(Box::new(move |a, then| asks.lock().unwrap().push((a.clone(), then))), move || Some(vec![(1, known.lock().unwrap().clone())]), move |id, size| told.lock().unwrap().push((id, size)))
        };
        let wait = |n: usize| {
            for _ in 0..200 {
                if asks.lock().unwrap().len() == n {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("not asked");
        };
        s.changed();
        wait(1);
        s.changed();
        std::thread::sleep(Duration::from_millis(50));
        known.lock().unwrap().noted.push("Ten pages".into());
        s.changed();
        wait(2);
        let mut all = std::mem::take(&mut *asks.lock().unwrap());
        all.pop().unwrap().1(Size::Large);
        all.pop().unwrap().1(Size::Quick);
        assert_eq!(*told.lock().unwrap(), [(1, Size::Large)], "the answer to the older question is let go");
    }

    #[test]
    fn an_answer_is_read_from_its_json() {
        assert_eq!(answer("```json\n{\"size\": \"change\"}\n```"), Some(Size::Change));
        assert_eq!(answer("large"), None);
        assert_eq!((Size::Quick.up(), Size::Large.up(), Size::Quick.down()), (Size::Change, Size::Large, None));
    }
}
