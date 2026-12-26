//! The new requests, read once more as a whole before they start.
//!
//! The list is made while the person talks, so each reading (see `read.rs`)
//! sees a piece of what they say, and often words that are heard differently a
//! moment later. Once they have been quiet for [`ASK`] and no reading is out,
//! Haiku sees all the finished sentences beside the new tasks, and gives each
//! task its whole request. Two that are one request become one.
//!
//! It is asked within the quiet time that a request waits for anyway (see
//! `ready.rs`). A request whose answer is still out when that is over waits up
//! to [`HOLD`] more. "Go ahead" waits for nothing. Only tasks that no agent has
//! begun are touched, and none is made here.

use crate::haiku::{first, Haiku};
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::Duration;

/// How long the person must be quiet before it is asked.
pub const ASK: Duration = Duration::from_millis(900);
/// How much longer than the quiet time a request waits for the answer.
pub const HOLD: Duration = Duration::from_secs(3);
/// How long Haiku may take.
const LIMIT: Duration = Duration::from_secs(5);
/// Sentences kept of what was said, and of what was said before that.
const SAID: usize = 40;
const BEFORE: usize = 6;

const PROMPT: &str = include_str!("whole.txt");

/// Answers one question; `None` when it could not.
pub type Ask = Box<dyn FnMut(&str) -> Option<String> + Send>;

/// Asks the real Haiku.
pub fn haiku() -> Ask {
    let mut haiku = Haiku::new(PROMPT);
    Box::new(move |q| first(&haiku.ask_first(q), LIMIT).ok().flatten())
}

/// A task that no agent has begun: its number, request and added words.
pub type New = (u32, String, Vec<String>);

/// What a new task is to be: its number, its whole request, and the later
/// tasks that are part of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Whole {
    pub id: u32,
    pub title: String,
    pub joined: Vec<u32>,
}

pub fn question(said: &[String], before: &[String], new: &[New], others: &[String]) -> String {
    let notes = new.iter().enumerate().map(|(i, (_, title, added))| {
        let mut n = json!({ "number": i + 1, "title": title });
        if !added.is_empty() {
            n["added"] = json!(added);
        }
        n
    });
    json!({ "words": said.join(" "), "before": before.join(" "), "notes": notes.collect::<Vec<_>>(), "others": others }).to_string()
}

/// Haiku's reply as the tasks that change. `None` when it cannot be read or
/// does not say which job each task is: then all stay as they are.
pub fn parse(reply: &str, new: &[New]) -> Option<Vec<Whole>> {
    let v: Value = serde_json::from_str(reply.get(reply.find('{')?..=reply.rfind('}')?)?).ok()?;
    let jobs: Vec<&str> = v["jobs"].as_array()?.iter().map(|t| t.as_str().map(|t| t.trim().trim_end_matches('.'))).collect::<Option<_>>()?;
    let of: Vec<usize> = (1..=new.len()).map(|n| v["notes"][n.to_string()].as_u64().map(|n| n as usize).filter(|n| (1..=jobs.len()).contains(n))).collect::<Option<_>>()?;
    if jobs.iter().any(|j| j.is_empty()) {
        return None;
    }
    // A job that no task is about is left alone: none is made here.
    let all = jobs.iter().zip(1..).filter_map(|(title, job)| {
        let mut mine = new.iter().zip(&of).filter(|(_, n)| **n == job).map(|(t, _)| t);
        let (id, old, added) = mine.next()?;
        let joined: Vec<u32> = mine.map(|t| t.0).collect();
        (!joined.is_empty() || !added.is_empty() || old.trim_end_matches('.') != *title).then(|| Whole { id: *id, title: title.to_string(), joined })
    });
    Some(all.collect())
}

#[derive(Default)]
struct State {
    said: Vec<String>,
    before: Vec<String>,
    /// Counts the utterances, so an answer holds only for what it was about.
    version: u64,
    /// The words and tasks that were last found right, or put right.
    right: Option<(u64, Vec<New>)>,
}

/// What was said since the last requests started, and whether the new ones
/// were read against it.
#[derive(Default)]
pub struct Said(Mutex<State>);

impl Said {
    /// A finished utterance.
    pub fn heard(&self, text: &str) {
        let mut s = self.0.lock().unwrap();
        s.version += 1;
        s.said.push(text.trim().to_string());
        let over = s.said.len().saturating_sub(SAID);
        s.said.drain(..over);
    }

    /// What was said is dealt with, and only makes sense of later words.
    pub fn over(&self) {
        let mut s = self.0.lock().unwrap();
        let said = std::mem::take(&mut s.said);
        s.before.extend(said);
        let over = s.before.len().saturating_sub(BEFORE);
        s.before.drain(..over);
    }

    /// The question about these tasks and its version, unless they are right.
    pub fn ask(&self, new: &[New], others: &[String]) -> Option<(u64, String)> {
        let s = self.0.lock().unwrap();
        (!s.said.is_empty() && !s.right(new)).then(|| (s.version, question(&s.said, &s.before, new, others)))
    }

    /// Whether nothing was said since the question of this version.
    pub fn still(&self, version: u64) -> bool {
        self.0.lock().unwrap().version == version
    }

    /// These tasks are what was said up to this version.
    pub fn found(&self, version: u64, new: Vec<New>) {
        self.0.lock().unwrap().right = Some((version, new));
    }

    /// Whether these may start: they were read against all that was said, or
    /// nothing was said that they could be read against.
    pub fn right(&self, new: &[New]) -> bool {
        self.0.lock().unwrap().right(new)
    }
}

impl State {
    fn right(&self, new: &[New]) -> bool {
        self.said.is_empty() || new.is_empty() || self.right.as_ref().is_some_and(|(v, n)| *v == self.version && n == new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new(titles: &[&str]) -> Vec<New> {
        titles.iter().zip(1..).map(|(t, id)| (id * 10, t.to_string(), vec![])).collect()
    }

    #[test]
    fn a_reply_rewords_joins_and_leaves_what_is_right() {
        let n = new(&["Set a timer for 4", "Play some jazz", "timer"]);
        let got = parse(r#"{"jobs":["Set a timer for 45 minutes.","Play some jazz","Open the map"],"notes":{"1":1,"2":2,"3":1}}"#, &n).unwrap();
        assert_eq!(got, [Whole { id: 10, title: "Set a timer for 45 minutes".into(), joined: vec![30] }], "and none is made");
        let added = vec![(5, "Play some jazz".to_string(), vec!["quietly".to_string()])];
        assert_eq!(parse(r#"{"jobs":["Play some jazz"],"notes":{"1":1}}"#, &added).unwrap().len(), 1, "its added words no longer hold");
    }

    #[test]
    fn a_reply_that_loses_a_task_changes_nothing() {
        let n = new(&["Set a timer", "Play some jazz"]);
        for r in [r#"{"jobs":["A"],"notes":{"1":1}}"#, r#"{"jobs":["A"],"notes":{"1":1,"2":2}}"#, r#"{"jobs":["A"],"notes":{"1":0,"2":1}}"#, r#"{"jobs":["A",""],"notes":{"1":1,"2":2}}"#, r#"{"jobs":["A"],"notes":[1,1]}"#, r#"{"jobs":[],"notes":{}}"#, "Sorry"] {
            assert_eq!(parse(r, &n), None, "{r}");
        }
    }

    #[test]
    fn tasks_are_right_only_for_the_words_they_were_read_against() {
        let (s, n) = (Said::default(), new(&["Set a timer"]));
        assert!(s.right(&n), "nothing was said that it could be read against");
        s.heard("Set a timer.");
        let (version, q) = s.ask(&n, &[]).unwrap();
        assert!(q.contains("Set a timer.") && !s.right(&n));
        s.found(version, n.clone());
        assert!(s.right(&n) && s.ask(&n, &[]).is_none());
        assert!(!s.right(&new(&["Set a clock"])), "another reading changed it");
        s.heard("For ten minutes.");
        assert!(!s.right(&n) && !s.still(version));
        s.over();
        assert!(s.right(&n));
        s.heard("Louder.");
        let q: Value = serde_json::from_str(&s.ask(&n, &[]).unwrap().1).unwrap();
        assert_eq!((&q["before"], &q["words"]), (&json!("Set a timer. For ten minutes."), &json!("Louder.")));
    }
}
