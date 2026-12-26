//! What is left over when the person falls quiet: words no reading took for a
//! request. They get one answer: a short spoken reply, something wanted that
//! Steer starts, or nothing.
//!
//! The reply is how Steer talks along (`chat.txt`). Haiku is asked for it a
//! second after the person stops, it is only words, and it starts no work: a
//! request is still found in what the person says, by the readings, and never
//! in what Steer answers. What was said and answered stays in view as earlier
//! talk, so a later question is read with it. Where nothing is said back, the
//! words wait on, for the second question:
//!
//! "I need a game to play" asks nothing of Steer, so its first reading (see
//! `read.rs`) takes it for talk. Once the person has been quiet for [`WAIT`],
//! Haiku looks at what was said since the last such silence and says whether
//! it holds something they want that the computer can get them, and that is
//! then a task like any other.
//!
//! The answer is fetched while they are quiet and used only when the wait is
//! over. Every new word makes it worthless and starts the wait again, with the
//! words so far still in hand, so "I need a game... oh, I found one" is seen
//! whole. "Never mind", "stop listening" and a call drop the words. What a
//! reading made into a task or another change is shown as handled, and when
//! nothing else was said Haiku is not asked.

use crate::haiku::{first, Haiku};
use crate::voice::words;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long the person must be quiet before something they want is started.
pub const WAIT: Duration = Duration::from_secs(10);
/// After this long Haiku is asked, so that its answer is there in time.
const ASK: Duration = Duration::from_secs(6);
/// After this long Haiku is asked what to say back.
const TALK: Duration = Duration::from_secs(1);
/// A flagged stretch whose reading never comes back is waited for this long.
const READING: Duration = Duration::from_secs(12);
/// How long Haiku may take, and how many times it is asked.
const LIMIT: Duration = Duration::from_secs(8);
const TRIES: usize = 2;
/// Words of earlier talk shown with the question.
const BEFORE: usize = 120;

const PROMPT: &str = include_str!("wants.txt");
const CHAT: &str = include_str!("chat.txt");

/// Answers one question; `None` when it could not.
pub type Ask = Box<dyn FnMut(&str) -> Option<String> + Send>;

/// Asks the real Haiku.
pub fn haiku() -> Ask {
    let mut haiku = Haiku::new(PROMPT);
    Box::new(move |q| first(&haiku.ask_first(q), LIMIT).ok().flatten())
}

/// Asks the real Haiku what to say back.
pub fn talker() -> Ask {
    let mut haiku = Haiku::new(CHAT);
    Box::new(move |q| first(&haiku.ask_first(q), LIMIT).ok().flatten())
}

/// What Haiku would have Steer say back, empty for nothing, or `None` when
/// its answer cannot be read.
pub fn parse_reply(reply: &str) -> Option<String> {
    let v: Value = serde_json::from_str(reply.get(reply.find('{')?..=reply.rfind('}')?)?).ok()?;
    Some(v["reply"].as_str()?.trim().to_string())
}

/// What Haiku is asked for a reply.
pub fn chat_question(said: &str, handled: &[String], before: &str, tasks: &[(String, String)], outline: &str) -> String {
    let mut q: Value = serde_json::from_str(&question(said, handled, before, tasks)).unwrap();
    q["outline"] = outline.into();
    q.to_string()
}

/// What cannot be undone is done only when it is asked for, whatever Haiku
/// makes of a wish for it. A title starts with its verb.
const ASKED_FOR: &[&str] = &["buy", "order", "purchase", "pay", "book", "reserve", "subscribe", "donate", "send", "email", "text", "message", "reply", "call", "post", "publish", "share", "submit", "delete", "remove", "erase", "cancel", "uninstall"];

/// The titles in Haiku's reply that may start unasked, or `None` when it
/// cannot be read.
pub fn parse(reply: &str) -> Option<Vec<String>> {
    let v: Value = serde_json::from_str(reply.get(reply.find('{')?..=reply.rfind('}')?)?).ok()?;
    Some(v["wants"].as_array()?.iter().filter_map(|t| t.as_str()).map(|t| t.trim().to_string()).filter(|t| !t.is_empty() && !words(t).first().is_some_and(|w| ASKED_FOR.contains(&w.as_str()))).collect())
}

/// What Haiku is asked. `tasks` are titles with their states.
pub fn question(said: &str, handled: &[String], before: &str, tasks: &[(String, String)]) -> String {
    json!({
        "words": said,
        "handled": handled,
        "before": before,
        "tasks": tasks.iter().map(|(title, state)| json!({ "title": title, "state": state })).collect::<Vec<_>>(),
    })
    .to_string()
}

/// One sentence, by its words' places in the flagger's transcript.
struct Sentence {
    start: usize,
    end: usize,
    text: String,
    handled: bool,
}

#[derive(Default)]
struct State {
    said: Vec<Sentence>,
    before: String,
    /// Counts what changes the question; an answer holds for one count.
    version: u64,
    answer: Option<(u64, Vec<String>)>,
    /// What to say back to the words of that count; empty for nothing.
    reply: Option<(u64, String)>,
    /// Flagged stretches whose reading is still out.
    out: HashMap<u32, Instant>,
}

impl State {
    /// The words in hand are dealt with, and only make sense of later ones.
    fn settle(&mut self) {
        self.version += 1;
        self.answer = None;
        let said: Vec<String> = std::mem::take(&mut self.said).into_iter().map(|s| s.text).collect();
        let all = format!("{} {}", self.before, said.join(" "));
        let all: Vec<&str> = all.split_whitespace().collect();
        self.before = all[all.len().saturating_sub(BEFORE)..].join(" ");
    }
}

/// What to do now.
#[derive(Debug, PartialEq)]
pub enum Next {
    Nothing,
    /// Ask Haiku about these words, and hand its answer in with the version.
    Ask { version: u64, said: String, handled: Vec<String>, before: String },
    /// The person has been quiet long enough: these are tasks.
    Start(Vec<String>),
    /// Ask Haiku what to say back to these words.
    AskReply { version: u64, said: String, handled: Vec<String>, before: String },
    /// Say this back. It starts nothing.
    Say(String),
}

#[derive(Default)]
pub struct Wants(Mutex<State>);

impl Wants {
    /// A finished utterance whose first word is word `start` of the transcript.
    pub fn heard(&self, start: usize, text: &str) {
        let mut s = self.0.lock().unwrap();
        s.version += 1;
        if taken_back(text) {
            s.settle();
            // Not even as earlier talk: what is taken back is wanted no more.
            s.before.clear();
            return;
        }
        let (mut at, mut from) = (start, start);
        let mut sentence: Vec<&str> = vec![];
        let mut all = text.split_whitespace().peekable();
        while let Some(w) = all.next() {
            sentence.push(w);
            at += 1;
            if w.ends_with(['.', '!', '?']) || all.peek().is_none() {
                s.said.push(Sentence { start: from, end: at, text: sentence.join(" "), handled: false });
                sentence.clear();
                from = at;
            }
        }
    }

    /// Words are being spoken: an answer fetched before them is worthless.
    pub fn stir(&self) {
        self.0.lock().unwrap().version += 1;
    }

    /// A stretch was flagged as a request, and its reading is under way.
    pub fn flagged(&self, id: u32) {
        self.0.lock().unwrap().out.insert(id, Instant::now());
    }

    /// The reading of a flagged stretch is back.
    pub fn read(&self, id: u32) {
        self.0.lock().unwrap().out.remove(&id);
    }

    /// Whether the reading of a flagged stretch is still out.
    pub fn reading(&self) -> bool {
        self.0.lock().unwrap().out.values().any(|since| since.elapsed() < READING)
    }

    /// Words `start..end` became a task or another change, or, without a
    /// range, all that was said so far.
    pub fn handled(&self, range: Option<(usize, usize)>) {
        let mut s = self.0.lock().unwrap();
        s.version += 1;
        for piece in &mut s.said {
            piece.handled |= range.is_none_or(|(start, end)| piece.start < end && start < piece.end);
        }
    }

    /// Drops the words in hand: a call began, or Steer stops listening.
    pub fn clear(&self) {
        self.0.lock().unwrap().settle();
    }

    /// What there is to do after the person has been `quiet` for so long.
    pub fn next(&self, quiet: Duration) -> Next {
        let mut s = self.0.lock().unwrap();
        s.out.retain(|_, since| since.elapsed() < READING);
        if s.said.is_empty() || !s.out.is_empty() || quiet < TALK {
            return Next::Nothing;
        }
        if s.said.iter().all(|p| p.handled) {
            if quiet >= WAIT {
                s.settle();
            }
            return Next::Nothing;
        }
        let texts = |s: &State, handled: bool| s.said.iter().filter(|p| p.handled == handled).map(|p| p.text.clone()).collect::<Vec<_>>();
        // First, whether to say something back.
        match s.reply.clone().filter(|(version, _)| *version == s.version) {
            None => return Next::AskReply { version: s.version, said: texts(&s, false).join(" "), handled: texts(&s, true), before: s.before.clone() },
            Some((_, reply)) if !reply.is_empty() => {
                // Answered, the words are dealt with, and stay in view with the answer.
                s.settle();
                s.before = format!("{} (Steer said back: {reply})", s.before);
                return Next::Say(reply);
            }
            Some(_) => {}
        }
        if quiet < ASK {
            return Next::Nothing;
        }
        match &s.answer {
            Some((version, titles)) if *version == s.version => {
                if quiet < WAIT {
                    return Next::Nothing;
                }
                let titles = titles.clone();
                s.settle();
                if titles.is_empty() { Next::Nothing } else { Next::Start(titles) }
            }
            _ => Next::Ask { version: s.version, said: texts(&s, false).join(" "), handled: texts(&s, true), before: s.before.clone() },
        }
    }

    /// What Haiku would say back to the words of this version.
    pub fn reply(&self, version: u64, reply: String) {
        self.0.lock().unwrap().reply = Some((version, reply));
    }

    /// Haiku's answer to the question of this version.
    pub fn answered(&self, version: u64, titles: Vec<String>) {
        self.0.lock().unwrap().answer = Some((version, titles));
    }
}

/// Asks what to say back until an answer can be read; `None` when none could.
pub fn replied(ask: &mut Ask, question: &str) -> Option<String> {
    (0..TRIES).find_map(|_| parse_reply(&ask(question)?))
}

/// Asks until an answer can be read; `None` when none could.
pub fn asked(ask: &mut Ask, question: &str) -> Option<Vec<String>> {
    (0..TRIES).find_map(|_| parse(&ask(question)?))
}

/// Whether the whole utterance takes back what was said before it.
fn taken_back(text: &str) -> bool {
    const AROUND: &[&str] = &["no", "oh", "um", "uh", "ok", "okay", "well", "actually", "wait", "steer", "then", "please", "just", "so", "about", "it", "that", "now"];
    let said: Vec<String> = words(text).into_iter().filter(|w| !AROUND.contains(&w.as_str())).collect();
    matches!(said.join(" ").as_str(), "never mind" | "nevermind" | "forget" | "scrap" | "cancel" | "dont bother")
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: &str = "I need a game to play. Do we have like checkers or minesweeper?";

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    /// Asks as the session does, with `titles` for Haiku's answer.
    fn answer(w: &Wants, titles: &[&str]) -> String {
        // Nothing is said back to these words.
        if let Next::AskReply { version, .. } = w.next(ASK) {
            w.reply(version, String::new());
        }
        let Next::Ask { version, said, .. } = w.next(ASK) else { panic!("nothing is asked") };
        w.answered(version, titles.iter().map(|t| t.to_string()).collect());
        said
    }

    #[test]
    fn a_want_starts_after_ten_quiet_seconds_and_once() {
        let w = Wants::default();
        w.heard(0, GAME);
        assert_eq!(w.next(Duration::from_millis(500)), Next::Nothing);
        assert_eq!(answer(&w, &["Open a game"]), GAME);
        assert_eq!(w.next(Duration::from_millis(9900)), Next::Nothing);
        assert_eq!(w.next(secs(10)), Next::Start(vec!["Open a game".into()]));
        assert_eq!(w.next(secs(11)), Next::Nothing);
    }

    #[test]
    fn more_words_ask_again_with_all_that_was_said() {
        let w = Wants::default();
        w.heard(0, GAME);
        answer(&w, &["Open a game"]);
        w.stir();
        assert!(matches!(w.next(secs(10)), Next::AskReply { .. }), "the first answer is worthless");
        w.heard(13, "Oh, I found one.");
        assert_eq!(answer(&w, &[]), format!("{GAME} Oh, I found one."));
        assert_eq!(w.next(secs(10)), Next::Nothing);
        assert_eq!(w.next(secs(60)), Next::Nothing, "and it is not asked again");
    }

    #[test]
    fn never_mind_stopping_and_a_call_drop_it() {
        for back in ["Never mind.", "Oh, never mind.", "No, forget it.", "Okay, scrap that."] {
            let w = Wants::default();
            w.heard(0, GAME);
            answer(&w, &["Open a game"]);
            w.heard(13, back);
            assert_eq!(w.next(secs(20)), Next::Nothing, "{back}");
        }
        let w = Wants::default();
        w.heard(0, GAME);
        answer(&w, &["Open a game"]);
        w.clear();
        assert_eq!(w.next(secs(20)), Next::Nothing);
        for s in ["Never mind the noise.", "I can't forget it was you.", "That."] {
            assert!(!taken_back(s), "{s}");
        }
    }

    #[test]
    fn what_a_reading_took_up_is_not_asked_about() {
        let w = Wants::default();
        w.heard(0, "Open the calculator. I need a game.");
        w.flagged(1);
        assert_eq!(w.next(secs(10)), Next::Nothing, "its reading is still out");
        w.read(1);
        w.handled(Some((0, 3)));
        let Next::AskReply { version, .. } = w.next(secs(10)) else { panic!() };
        w.reply(version, String::new());
        let Next::Ask { said, handled, .. } = w.next(secs(10)) else { panic!() };
        assert_eq!((said.as_str(), handled), ("I need a game.", vec!["Open the calculator.".to_string()]));
        w.handled(None);
        assert_eq!(w.next(secs(10)), Next::Nothing);
    }

    #[test]
    fn talk_is_answered_once_and_stays_in_view() {
        let w = Wants::default();
        w.heard(0, "The shed needs paint this summer. Maybe blue.");
        let Next::AskReply { version, .. } = w.next(TALK) else { panic!() };
        w.reply(version, parse_reply(r#"{"reply":"Blue would suit it. Is it wood or metal?"}"#).unwrap());
        assert_eq!(w.next(TALK), Next::Say("Blue would suit it. Is it wood or metal?".into()), "said as soon as it is there");
        assert_eq!(w.next(secs(20)), Next::Nothing, "and once, with no want asked about");
        w.heard(9, "Wood, and it is peeling.");
        let Next::AskReply { version, said, before, .. } = w.next(TALK) else { panic!() };
        assert_eq!(said, "Wood, and it is peeling.");
        assert!(before.contains("Maybe blue.") && before.contains("Steer said back: Blue would suit it."), "{before}");
        // New words make an answer worthless before it is said.
        w.stir();
        w.reply(version, "Then scrape it first.".into());
        assert!(matches!(w.next(TALK), Next::AskReply { .. }));
        assert_eq!(parse_reply("no"), None);
    }

    #[test]
    fn reads_the_reply() {
        assert_eq!(parse("```json\n{\"wants\":[\"Open a game\", \" \"]}\n```"), Some(vec!["Open a game".into()]));
        assert_eq!(parse("{\"wants\":[]}"), Some(vec![]));
        assert_eq!(parse("I think"), None);
        assert_eq!(parse(r#"{"wants":["Order new running shoes", "Send the email to Sam", "Open the order page"]}"#), Some(vec!["Open the order page".into()]), "what cannot be undone is not started unasked");
    }
}
