//! When a request may start.
//!
//! A request goes on the list, and in the trace, as soon as it is understood,
//! but its agent does not start while the person may still be talking about it.
//! It is ready when one of three things happens:
//!
//! - they move on to another topic, which the trace hears (see
//!   [`crate::trace::Trace::left`]);
//! - they have been quiet for a third of the quiet time, two seconds at least;
//! - they say "go ahead" ([`go_ahead`]), which makes ready at once what they
//!   were just talking about, and what those words themselves ask for.
//!
//! The quiet time then follows the person. Each pause between two utterances
//! is measured from the listener's own times. The quiet time moves, a little
//! with each pause, toward the pause that is longer than four in five of their
//! last [`KEPT`], plus [`SHOWS`]: the listener sends the first words of an
//! utterance about that long after it begins, so a shorter wait would run out
//! on someone who has already gone on talking. A silence longer than
//! [`LONGEST`] is no pause: they had finished. The pauses are kept on disk, as
//! lengths alone, so the quiet time carries over to the next session.

use crate::voice::words;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The quiet time before any pause was measured, and the least and most it can be.
pub const START: Duration = Duration::from_secs(5);
pub const LEAST: Duration = Duration::from_secs(3);
pub const MOST: Duration = Duration::from_secs(9);
/// A request waits a third of the quiet time after the last word, and at least
/// this long, which is longer than the first of more words takes to arrive.
const SOONEST: Duration = Duration::from_secs(2);
/// Quiet for this long, they may well be done: the agents of what waits read
/// what they are to do, and are held there until it is ready.
pub const PREPARE: Duration = Duration::from_millis(1200);
/// How long after speech begins its first words arrive.
pub const SHOWS: Duration = Duration::from_millis(1500);
/// A gap this short is a breath, and one longer than the other is no pause.
const SHORTEST: Duration = Duration::from_millis(300);
const LONGEST: Duration = Duration::from_secs(10);
/// How many of the last pauses count.
const KEPT: usize = 50;
/// The part of the way the quiet time moves with each pause.
const STEP: u32 = 10;

/// The person's usual pauses, and the quiet time they give.
#[derive(Debug, Clone, PartialEq)]
struct Pauses {
    quiet: Duration,
    last: VecDeque<Duration>,
}

impl Default for Pauses {
    fn default() -> Self {
        Pauses { quiet: START, last: VecDeque::new() }
    }
}

impl Pauses {
    /// Takes in a pause; false when it was none.
    fn learn(&mut self, pause: Duration) -> bool {
        if !(SHORTEST..=LONGEST).contains(&pause) {
            return false;
        }
        self.last.push_back(pause);
        if self.last.len() > KEPT {
            self.last.pop_front();
        }
        let mut sorted: Vec<_> = self.last.iter().copied().collect();
        sorted.sort();
        let toward = (sorted[(sorted.len() * 4 / 5).min(sorted.len() - 1)] + SHOWS).clamp(LEAST, MOST);
        self.quiet = (self.quiet * (STEP - 1) + toward) / STEP;
        true
    }

    fn read(file: &Path) -> Option<Pauses> {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
        let quiet = Duration::from_millis(v["quiet_ms"].as_u64()?).clamp(LEAST, MOST);
        let last = v["pauses_ms"].as_array()?.iter().filter_map(Value::as_u64).map(Duration::from_millis).collect();
        Some(Pauses { quiet, last })
    }

    fn write(&self, file: &Path) {
        let last: Vec<_> = self.last.iter().map(|p| p.as_millis() as u64).collect();
        let _ = std::fs::write(file, json!({ "quiet_ms": self.quiet.as_millis() as u64, "pauses_ms": last }).to_string());
    }
}

#[derive(Default)]
struct State {
    /// When words were last heard.
    spoke: Option<Instant>,
    /// "Go ahead" was the last thing said.
    go: bool,
    /// The last utterance's end in the listener's own time, and when it came.
    ended: Option<(u64, Instant)>,
    pauses: Pauses,
}

/// Whether the person is still talking a thing through.
pub struct Floor {
    state: Mutex<State>,
    file: Option<PathBuf>,
}

impl Floor {
    /// The pauses are read from `file`, and kept there.
    pub fn new(file: Option<PathBuf>) -> Floor {
        let pauses = file.as_deref().and_then(Pauses::read).unwrap_or_default();
        Floor { state: Mutex::new(State { pauses, ..State::default() }), file }
    }

    /// Words of the person's, as they come: a listener's partial or utterance.
    pub fn heard(&self, e: &Value) {
        self.heard_at(e, Instant::now());
    }

    fn heard_at(&self, e: &Value, now: Instant) {
        let text = e["text"].as_str().unwrap_or("").trim();
        if text.is_empty() {
            return;
        }
        let mut s = self.state.lock().unwrap();
        s.spoke = Some(now);
        s.go = false;
        if e["type"] != "utterance" {
            return;
        }
        s.go = go_ahead(text);
        let times = e["start_ms"].as_u64().zip(e["duration_ms"].as_u64());
        let before = std::mem::replace(&mut s.ended, times.map(|(start, long)| (start + long, now)));
        let (Some((start, _)), Some((end, came))) = (times, before) else { return };
        // The listener's time starts over with each connection, so a pause
        // longer than the time between the two utterances is none.
        let pause = Duration::from_millis(start.saturating_sub(end));
        if pause <= now.duration_since(came) && s.pauses.learn(pause) {
            if let Some(file) = &self.file {
                s.pauses.write(file);
            }
        }
    }

    /// Steer stops listening for a while: the time until it is back is no pause.
    pub fn away(&self) {
        self.state.lock().unwrap().ended = None;
    }

    /// The quiet time as it is now.
    pub fn quiet(&self) -> Duration {
        self.state.lock().unwrap().pauses.quiet
    }

    /// How long after the last word a request starts.
    pub fn wait(&self) -> Duration {
        wait(self.quiet())
    }

    /// How long the person has been quiet, once they have said anything.
    pub fn still(&self) -> Option<Duration> {
        self.state.lock().unwrap().spoke.map(|spoke| spoke.elapsed())
    }

    /// Why requests may start now, or `None` while the person may go on.
    pub fn over(&self) -> Option<&'static str> {
        self.over_at(Instant::now())
    }

    fn over_at(&self, now: Instant) -> Option<&'static str> {
        let s = self.state.lock().unwrap();
        match s.spoke {
            _ if s.go => Some("go ahead"),
            Some(spoke) if now.duration_since(spoke) < wait(s.pauses.quiet) => None,
            _ => Some("quiet"),
        }
    }
}

fn wait(quiet: Duration) -> Duration {
    (quiet / 3).max(SOONEST)
}

/// Words that may open a sentence before "go ahead" without changing it.
const OPENERS: &[&str] = &[
    "steer", "steers", "stir", "hey", "yes", "yeah", "yep", "ok", "okay", "alright", "right", "sure", "great", "good", "perfect", "cool", "fine", "um", "uh", "so", "well", "and", "then", "now", "please", "just", "lets", "you", "can", "know",
    "what",
];

/// The whole sentence, when it is said without "go ahead".
const GO: &[&str] = &["go for it", "do it", "do that", "do it now", "start it", "start now", "start that", "start on it", "start on that", "start working on it", "start working on that", "get started", "get going", "get on it"];

/// Whether a finished utterance tells Steer to start: one of its sentences
/// opens with "go ahead", or is a phrase such as "go for it". "I'll go ahead
/// and shower" and "don't go ahead yet" do not.
pub fn go_ahead(text: &str) -> bool {
    text.split(['.', '!', '?', ';', ',']).any(|sentence| {
        let said = words(sentence);
        let rest: Vec<&str> = said.iter().map(String::as_str).skip_while(|w| OPENERS.contains(w)).collect();
        match rest.as_slice() {
            ["go", "ahead", "of", ..] => false,
            ["go", "ahead", ..] => true,
            rest => {
                let whole: Vec<&str> = rest.iter().copied().filter(|w| !["please", "steer"].contains(w)).collect();
                GO.contains(&whole.join(" ").as_str())
            }
        }
    })
}

/// Whether "go ahead" is all that was said, so that what to start is in the
/// words before it.
pub fn only_go_ahead(text: &str) -> bool {
    let rest: Vec<String> = words(text).into_iter().filter(|w| !OPENERS.contains(&w.as_str())).collect();
    go_ahead(text) && (GO.contains(&rest.join(" ").as_str()) || matches!(rest.iter().map(String::as_str).collect::<Vec<_>>().as_slice(), ["go", "ahead"] | ["go", "ahead", "do" | "start", "it" | "that"]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    fn said(text: &str, start: u64, long: u64) -> Value {
        json!({ "type": "utterance", "text": text, "start_ms": start, "duration_ms": long })
    }

    #[test]
    fn quiet_is_over_after_two_seconds_at_first_and_words_start_it_again() {
        let (f, t) = (Floor::new(None), Instant::now());
        f.heard_at(&said("Find me a campsite.", 0, 2000), t);
        assert_eq!(f.over_at(t + secs(1.9)), None);
        assert_eq!(f.over_at(t + secs(2.0)), Some("quiet"));
        f.heard_at(&json!({ "type": "partial", "text": "with a" }), t + secs(1.5));
        assert_eq!(f.over_at(t + secs(3.4)), None, "words still being spoken count");
        assert_eq!(f.over_at(t + secs(3.5)), Some("quiet"));
    }

    #[test]
    fn go_ahead_ends_the_wait_until_the_next_words() {
        let (f, t) = (Floor::new(None), Instant::now());
        f.heard_at(&said("Okay, go ahead.", 0, 1000), t);
        assert_eq!(f.over_at(t), Some("go ahead"));
        f.heard_at(&json!({ "type": "partial", "text": "And the slides" }), t + secs(1.0));
        assert_eq!(f.over_at(t + secs(1.0)), None);
    }

    /// Speaks for a second at a time with `pause` between, `n` times.
    fn talk(f: &Floor, from: Instant, pause: f32, n: u32) {
        for i in 0..n {
            let at = (1.0 + pause) * i as f32;
            f.heard_at(&said("and then", (at * 1000.0) as u64, 1000), from + secs(at + 1.0));
        }
    }

    #[test]
    fn the_quiet_time_follows_the_pauses_the_person_makes() {
        let f = Floor::new(None);
        talk(&f, Instant::now(), 0.8, 2);
        assert!(f.quiet() > secs(4.7), "one short pause moves it only a little: {:?}", f.quiet());
        talk(&f, Instant::now(), 0.8, 40);
        assert!(f.quiet() < secs(3.1), "a quick talker waits less: {:?}", f.quiet());
        talk(&f, Instant::now(), 5.0, 60);
        assert!((secs(6.3)..secs(6.6)).contains(&f.quiet()), "one who pauses for long waits more: {:?}", f.quiet());
        assert_eq!(f.wait(), f.quiet() / 3);
        let before = f.quiet();
        talk(&f, Instant::now(), 40.0, 20);
        assert_eq!(f.quiet(), before, "a long silence is no pause");
    }

    #[test]
    fn a_new_connection_or_a_break_from_listening_gives_no_pause() {
        let (f, t) = (Floor::new(None), Instant::now());
        f.heard_at(&said("One.", 1000, 1000), t);
        f.heard_at(&said("Two.", 9000, 1000), t + secs(2.0));
        f.heard_at(&said("Three.", 100, 1000), t + secs(4.0));
        f.away();
        f.heard_at(&said("Four.", 5000, 1000), t + secs(20.0));
        assert_eq!(f.quiet(), START);
    }

    #[test]
    fn the_quiet_time_is_kept_for_the_next_session() {
        let file = std::env::temp_dir().join(format!("steer-quiet-{}.json", std::process::id()));
        let f = Floor::new(Some(file.clone()));
        talk(&f, Instant::now(), 0.8, 30);
        let next = Floor::new(Some(file.clone()));
        assert_eq!(next.quiet().as_millis(), f.quiet().as_millis());
        assert!(next.quiet() < START);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn go_ahead_is_heard_only_when_it_is_said_to_steer() {
        for t in ["Go ahead.", "Okay, go ahead.", "Yeah go ahead and do that", "You know what, go ahead and reserve that canoe.", "I like it. Go for it!", "Do it.", "Please start on that, Steer.", "Can you go ahead and book it?"] {
            assert!(go_ahead(t), "{t}");
        }
        for t in ["Don't go ahead yet.", "I'll go ahead and take a shower.", "Before you go ahead, one more thing.", "Should I go ahead?", "She went ahead.", "Go ahead of me.", "I could do it.", "Go to the lake.", ""] {
            assert!(!go_ahead(t), "{t}");
        }
        for t in ["Go ahead.", "Okay, go ahead!", "Go ahead and do that.", "Yes, go for it.", "Go ahead, do it."] {
            assert!(only_go_ahead(t), "{t}");
        }
        for t in ["Go ahead and reserve that canoe.", "Rent bikes. Go ahead.", "Pause."] {
            assert!(!only_go_ahead(t), "{t}");
        }
    }
}
