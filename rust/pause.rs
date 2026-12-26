//! The words Steer itself acts on: pausing, and the trace.
//!
//! "Pause" or "stop listening" makes Steer stop acting on speech: what it
//! hears then reaches neither the intent layer nor the worker's agents, is
//! not drawn and is not kept in the journal. Only the words that resume it
//! are acted on: "come back", "start listening again", "resume" and the like.
//! Tasks already on the list keep working, and their messages are still said.
//!
//! Both are heard here, by their words, before Jev or Haiku sees them, so a
//! pause never depends on a model reading it right. A whole utterance must be
//! the phrase, give or take a few filler words such as "okay" or "Steer", so
//! side talk that only contains "pause" or "come back" changes nothing.
//!
//! "Stop listening" is also heard at the end of a longer utterance, since the
//! listener joins it to whatever was said, or played in the room, just before.
//! The words right before it tell whether it is said to Steer: "don't stop
//! listening" and "I told it to stop listening" are not (see `ending`).
//! While Steer is paused, the words that resume it are heard the same way (see
//! `resumes`), a little more strictly, as people also come back and wake up.
//!
//! "Show trace", "hide trace" and "tidy up" (or "compact") work on the trace beside the
//! circle (see `trace.rs`) and are heard the same way, so none starts a task.

use crate::voice::words;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Pause,
    Resume,
    ShowTrace,
    HideTrace,
    Tidy,
}

/// Words that may come around a control phrase without changing it. The
/// recogniser hears "Steer" as "stir" or "steer's" at times.
const FILLER: &[&str] = &[
    "steer", "steers", "stir", "hey", "ok", "okay", "please", "now", "um", "uh", "alright", "so", "and", "just", "can", "you", "go", "ahead", "for", "a", "bit", "while", "minute", "second", "then", "also",
];

const PAUSE: &[&str] = &["pause", "paws", "pause again", "pause listening", "stop listening", "stop listening again", "take a break", "pause there", "go to sleep", "goes to sleep", "go back to sleep", "end the call", "end call"];

const RESUME: &[&str] = &[
    "come back",
    "come back online",
    "come online",
    "back online",
    "you can listen",
    "you can listen again",
    "unmute",
    "un mute",
    "microphone on",
    "mic on",
    "turn the microphone on",
    "turn the microphone back on",
    "start listening",
    "start listening again",
    "listen again",
    "listening again",
    "keep listening",
    "resume",
    "resume listening",
    "unpause",
    "un pause",
    "wake up",
    "im back",
    "were back",
    "back to work",
];

/// The listener writes a short "show trace" as "Joe Trace", and "hide" as "high".
const SHOW: &[&str] = &["joe trace", "joes trace", "shoe trace", "show tracy", "show trays", "show trace", "show the trace", "show my trace", "show me the trace", "show traces", "open trace", "open the trace"];

const HIDE: &[&str] = &["hide trace", "hide the trace", "hide my trace", "hide traces", "high trace", "close trace", "close the trace"];

const TIDY: &[&str] = &["compact", "compact it", "compact the list", "compact the trace", "compact list", "clear the done items", "clear done items", "clear the finished items", "clear finished items", "clear what is done", "clear whats done", "tidy up the list", "tidy up", "tidy it up", "tidy up trace", "tidy up the trace", "tidy trace", "tidy the trace", "clean up the trace", "clean up the list"];


const CONTROLS: [(&[&str], Control); 5] =
    [(PAUSE, Control::Pause), (RESUME, Control::Resume), (SHOW, Control::ShowTrace), (HIDE, Control::HideTrace), (TIDY, Control::Tidy)];

/// The utterance's words without filler.
fn core(text: &str) -> Vec<String> {
    words(text).into_iter().filter(|w| !FILLER.contains(&w.as_str())).collect()
}

/// The phrases, each as words; filler inside a phrase ("take a break") is kept
/// out of both sides alike.
fn phrases(list: &[&str]) -> Vec<Vec<String>> {
    list.iter().map(|p| core(p)).collect()
}

/// The control a finished utterance is, if its words are one of the phrases.
fn whole(text: &str) -> Option<Control> {
    let c = core(text);
    if c.is_empty() {
        return None;
    }
    CONTROLS.iter().find(|(list, _)| phrases(list).contains(&c)).map(|(_, control)| *control)
}

/// The control a finished utterance is or, for "stop listening", ends with,
/// and what was said before it, which is empty when it is the whole utterance.
/// "Go ahead" is filler before a phrase, but a sentence of its own is an answer.
pub fn control(text: &str) -> Option<(Control, &str)> {
    let answer = ending(text, false).filter(|b| b.ends_with(['.', '!']) && crate::ready::only_go_ahead(b));
    whole(text).map(|c| (c, answer.unwrap_or(""))).or_else(|| ending(text, false).map(|before| (Control::Pause, before)))
}

/// What was said before the words that resume Steer, when `text` is or ends
/// with them. Only for while it is paused: a request may end so otherwise.
pub fn resumes(text: &str) -> Option<&str> {
    let mut ways: Vec<Vec<&str>> = RESUME.iter().map(|p| p.split(' ').collect()).collect();
    // "Start listening again" before the "listening again" it holds.
    ways.sort_by_key(|p| std::cmp::Reverse(p.len()));
    let all = spoken(text);
    let before = ways.iter().find(|p| ends_with(&all, p)).and_then(|p| told(text, &all, all.len() - p.len(), true));
    before.or_else(|| (whole(text) == Some(Control::Resume)).then_some(""))
}

/// One part of an utterance: words Steer itself acts on, with the words that
/// say so, or words for the reading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Part<'a> {
    Said(&'a str),
    Control(Control, &'a str),
}

/// Words that join one part of an utterance to the next.
const JOIN: &[&str] = &["and", "then", "also"];

/// An utterance as its parts, in the order they were said. A part begins
/// where a sentence or a clause does, or at "and" or "then". A part whose
/// words are one of the phrases, and are said to Steer (see `told`), is a
/// control; all between two controls is one part for the reading. So "compact
/// and then stop listening" is two controls, and "book the ferry, then stop
/// listening" a request and a control. "Pause" and the words that resume are
/// also said of other things, so after other words they must begin a clause
/// or name who is told.
pub fn parts(text: &str) -> Vec<Part<'_>> {
    let text = text.trim();
    let all = said(text);
    if all.is_empty() {
        return Vec::new();
    }
    let old = |text| match control(text) {
        Some((c, before)) => {
            let mut out = vec![Part::Control(c, text[before.len()..].trim())];
            if !before.is_empty() {
                out.insert(0, Part::Said(before));
            }
            out
        }
        None => vec![Part::Said(text)],
    };
    if whole(text).is_some() {
        return old(text);
    }
    let join = |i: usize| JOIN.contains(&all[i].word.as_str());
    let mut starts: Vec<usize> = (0..all.len()).filter(|&i| i == 0 || all[i].gap != Gap::Space || (join(i) && !join(i - 1))).collect();
    starts.push(all.len());
    let at = |i: usize| all.get(i).map_or(text.len(), |s| s.at);
    // What was said from `cursor` up to `end`, without the words that join it on.
    let between = |cursor: usize, end: usize| {
        let from = all.iter().position(|s| s.at >= cursor && !JOIN.contains(&s.word.as_str())).map_or(end, |i| all[i].at);
        (from < end).then(|| text[from..end].trim()).filter(|t| !t.is_empty())
    };
    let (mut out, mut cursor, mut found) = (Vec::new(), 0, false);
    for pair in starts.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let piece = &text[at(a)..at(b)];
        let Some(c) = whole(piece) else { continue };
        let Some(first) = (a..b).find(|&i| !FILLER.contains(&all[i].word.as_str())) else { continue };
        let strict = c == Control::Resume || (c == Control::Pause && core(piece).len() == 1);
        let Some(before) = told(text, &all, first, strict) else { continue };
        let start = (text.len() - text[before.len()..].trim_start().len()).max(cursor).min(at(a));
        if let Some(t) = between(cursor, start) {
            out.push(Part::Said(t));
        }
        out.push(Part::Control(c, text[start..at(b)].trim()));
        (cursor, found) = (at(b), true);
    }
    if !found {
        return old(text);
    }
    if let Some(t) = between(cursor, text.len()) {
        out.push(Part::Said(t));
    }
    out
}

/// How the listener writes Steer's name.
const NAMES: &[&str] = &["steer", "steers", "stir", "steere"];

/// What was said after a "hey Steer" that begins a sentence or a clause of
/// `text`, which may be nothing. Only for while Steer does not listen: it
/// wakes Steer, and what follows is said to it. What came before is dropped.
pub fn wakes(text: &str) -> Option<&str> {
    let all = said(text);
    let at = (0..all.len().saturating_sub(1)).find(|&i| {
        let begins = all[i].gap != Gap::Space || text[all[i].at..].starts_with(char::is_uppercase);
        begins && matches!(all[i].word.as_str(), "hey" | "hay") && NAMES.contains(&all[i + 1].word.as_str()) && all[i + 1].gap != Gap::Sentence
    })?;
    Some(all.get(at + 2).map_or("", |next| text[next.at..].trim()))
}

/// Words still being spoken without a "stop" or "stop listening" at their end,
/// which may yet be said to Steer and so waits for the utterance.
pub fn settled(text: &str) -> &str {
    ending(text, true).unwrap_or(text)
}

/// Words that may lead into a command as part of saying it to Steer.
const LEAD: &[&str] = &[
    "steer", "steers", "stir", "hey", "ok", "okay", "please", "now", "um", "uh", "oh", "hmm", "well", "alright", "so", "and", "then", "just", "can", "could", "will", "would", "you",
];

/// Those that show it is Steer, or someone, who is told.
const TOLD: &[&str] = &["steer", "steers", "stir", "hey", "ok", "okay", "please", "alright", "you"];

/// Words that may follow it.
const TRAIL: &[&str] = &["steer", "steers", "stir", "please", "now", "ok", "okay", "for", "a", "bit", "while", "minute", "second"];

/// Right before it, these make it words that are talked about, not said to Steer.
const QUOTES: &[&str] = &["say", "says", "said", "saying", "tell", "tells", "told", "hear", "hears", "heard", "hearing", "phrase", "word", "words", "call", "called", "reads", "reading"];

/// In the same clause right before it, these make it a refusal, a question, or
/// about someone who stops.
const ABOUT: &[&str] = &[
    "dont", "do", "does", "doesnt", "did", "didnt", "not", "never", "ever", "cant", "cannot", "couldnt", "wont", "wouldnt", "shouldnt", "without", "why", "when", "how", "if", "whether", "unless", "until", "i", "it", "he", "she", "they", "we",
    "me", "him", "her", "them", "us", "people", "to", "should", "must", "might", "may", "make", "makes", "made", "let", "lets", "have", "has", "had", "or", "start", "starts",
];

/// What stands between a word and the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd)]
enum Gap {
    Space,
    /// A comma or the like, or a capital: the listener begins a sentence with
    /// one even where it leaves out the full stop.
    Clause,
    Sentence,
}

struct Said {
    word: String,
    at: usize,
    gap: Gap,
}

fn said(text: &str) -> Vec<Said> {
    let mut out: Vec<Said> = Vec::new();
    let (mut gap, mut inside) = (Gap::Sentence, false);
    for (at, c) in text.char_indices() {
        if c.is_alphanumeric() {
            if !inside {
                out.push(Said { word: String::new(), at, gap });
                (gap, inside) = (Gap::Space, true);
            }
            out.last_mut().unwrap().word.extend(c.to_lowercase());
        } else if !(inside && matches!(c, '\'' | '’')) {
            inside = false;
            let mark = match c {
                '.' | '!' | '?' | '…' => Gap::Sentence,
                c if c.is_whitespace() => Gap::Space,
                _ => Gap::Clause,
            };
            if mark > gap {
                gap = mark;
            }
        }
    }
    out
}

/// The words of `text` without those that may follow a command.
fn spoken(text: &str) -> Vec<Said> {
    let mut all = said(text);
    while all.last().is_some_and(|s| TRAIL.contains(&s.word.as_str())) {
        all.pop();
    }
    all
}

/// Whether `all` ends with the words of `phrase`, said in one sentence.
fn ends_with(all: &[Said], phrase: &[&str]) -> bool {
    all.len() >= phrase.len() && all[all.len() - phrase.len()..].iter().zip(phrase).enumerate().all(|(n, (s, w))| s.word == *w && (n == 0 || s.gap != Gap::Sentence))
}

/// What was said before a "stop listening" that ends `text` and is said to
/// Steer, or `None` when it does not end so. While `partial`, a "stop" alone
/// may be the start of one.
fn ending(text: &str, partial: bool) -> Option<&str> {
    let all = spoken(text);
    let ways: &[&[&str]] = if partial { &[&["stop", "listening"], &["stop"]] } else { &[&["stop", "listening"]] };
    let phrase = ways.iter().find(|p| ends_with(&all, p))?;
    told(text, &all, all.len() - phrase.len(), false)
}

/// What was said before the command whose first word is `all[at]`, or `None`
/// when the words right before it show it is not said to Steer. A `strict` one
/// must begin a clause or name who is told, for in "when do the kids come
/// back" and "a cover letter and resume" any word may stand before it.
fn told<'a>(text: &'a str, all: &[Said], at: usize, strict: bool) -> Option<&'a str> {
    let word = |i: usize| all[i].word.as_str();
    // Whether the words that end just before `i`, in its sentence, are these.
    let after = |i: usize, these: &[&str]| i >= these.len() && these.iter().enumerate().all(|(n, w)| word(i - these.len() + n) == *w && all[i - these.len() + n + 1].gap != Gap::Sentence);

    // A capital begins a sentence even where the full stop is left out, but
    // "I'm" always has one. "Were back" is "we're back" only as written so.
    let raw = &text[all[at].at..];
    let gap = |i: usize| if i == at && all[i].gap == Gap::Space && word(i) != "im" && raw.starts_with(char::is_uppercase) { Gap::Clause } else { all[i].gap };
    if word(at) == "were" && !matches!(raw.chars().nth(2), Some('\'' | '’')) {
        return None;
    }

    let mut from = at;
    // "I want you to stop listening."
    for asks in [&["i", "want", "you", "to"][..], &["i", "need", "you", "to"], &["id", "like", "you", "to"], &["i", "would", "like", "you", "to"]] {
        if after(at, asks) {
            from = at - asks.len();
        }
    }
    let asked = from < at;
    // Where the lead passes a comma, as in "that is all for now, come back",
    // it begins there unless it reaches back to where a clause begins.
    let mut comma = None;
    while from > 0 && gap(from) != Gap::Sentence && LEAD.contains(&word(from - 1)) {
        if comma.is_none() && gap(from) == Gap::Clause && !matches!(word(from - 1), "can" | "could" | "will" | "would" | "you") {
            comma = Some(from);
        }
        from -= 1;
    }
    if let Some(c) = comma.filter(|_| from > 0 && gap(from) == Gap::Space) {
        from = c;
    }
    let before = |i: usize| (i > from).then(|| word(i - 1));
    let alone = from == 0 || gap(from) != Gap::Space;
    for i in from..if asked { from } else { at } {
        let fits = match word(i) {
            // "Can you stop listening", "you can stop listening", but not "the app will stop listening".
            "can" | "could" => word(i + 1) == "you" || before(i) == Some("you"),
            "will" | "would" => word(i + 1) == "you",
            // "You stop listening" is an order only at the start of what is said.
            "you" => alone || matches!(word(i + 1), "can" | "could") || matches!(before(i), Some("can" | "could" | "will" | "would")),
            _ => true,
        };
        if !fits {
            return None;
        }
    }
    if from > 0 && gap(from) != Gap::Sentence {
        let w = word(from - 1);
        if QUOTES.contains(&w) || (gap(from) == Gap::Space && ABOUT.contains(&w)) {
            return None;
        }
        let lead = |these: &[&str]| (from..at).any(|i| these.contains(&word(i)));
        let begins = gap(from) == Gap::Clause && !lead(&["and", "then", "so"]);
        if strict && !asked && !begins && !lead(TOLD) {
            return None;
        }
    }
    Some(text[..all[from].at].trim_end())
}

/// Whether words still being spoken may yet end as a control phrase: such a
/// partial is held back from the flagger, so Jev never flags "pause" on its
/// own and hands it to Haiku as a request to pause a task.
pub fn may_become(text: &str) -> bool {
    let c = core(text);
    if c.is_empty() {
        return false;
    }
    CONTROLS.iter().any(|(list, _)| phrases(list).iter().any(|p| p.starts_with(&c)))
}

/// Whether Steer is paused, shared by the listener's thread and the session.
#[derive(Debug, Default)]
pub struct Paused(AtomicBool, Mutex<Value>);

impl Paused {
    pub fn get(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// Sets it, and says whether that changed anything.
    pub fn set(&self, paused: bool) -> bool {
        self.0.swap(paused, Ordering::SeqCst) != paused
    }

    /// Words of the utterance `id` came while paused.
    pub fn miss(&self, id: &Value) {
        *self.1.lock().unwrap() = id.clone();
    }

    /// Whether the utterance `id` was partly said while paused. Resume in the
    /// menu can come in the middle of one, and what it holds stays unheard.
    pub fn missed(&self, id: &Value) -> bool {
        !id.is_null() && *self.1.lock().unwrap() == *id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_utterance_is_its_parts_in_the_order_said() {
        use Control::*;
        let kinds = |t: &str| parts(t).into_iter().map(|p| match p { Part::Said(s) => s.to_string(), Part::Control(c, _) => format!("{c:?}") }).collect::<Vec<_>>();
        assert_eq!(kinds("Compact and then stop listening."), ["Tidy", "Pause"]);
        assert_eq!(kinds("Compact, and then go to sleep."), ["Tidy", "Pause"]);
        assert_eq!(kinds("Hey Steer, compact, and then go to sleep."), ["Tidy", "Pause"]);
        assert_eq!(kinds("Come back online, book the ferry for Saturday, and then stop listening again."), ["Resume", "book the ferry for Saturday,", "Pause"]);
        assert_eq!(kinds("Show the trace, book the ferry and a hotel, then tidy up."), ["ShowTrace", "book the ferry and a hotel,", "Tidy"]);
        assert_eq!(kinds("Compact and then open the calculator."), ["Tidy", "open the calculator."]);
        assert_eq!(kinds("Lunch was late today. Okay, stop listening."), ["Lunch was late today.", "Pause"]);
        assert_eq!(kinds("Stop listening."), ["Pause"]);
        assert_eq!(parts("Okay, come back."), [Part::Control(Resume, "Okay, come back.")]);
        for text in ["Book the ferry and a hotel.", "Play the song and then pause.", "I had to pause the video.", "Why did it stop listening?", "I told it to stop listening.", "When do the kids come back?", "Write a cover letter and resume."] {
            assert_eq!(parts(text), [Part::Said(text)], "{text}");
        }
    }

    #[test]
    fn hey_steer_wakes_it_and_what_follows_is_said_to_it() {
        assert_eq!(wakes("Hey Steer, open the calculator."), Some("open the calculator."));
        assert_eq!(wakes("Hey, Steer."), Some(""));
        assert_eq!(wakes("hey stir can you find my keys"), Some("can you find my keys"));
        assert_eq!(wakes("That was a long day. Hey Steer, book the ferry for Saturday."), Some("book the ferry for Saturday."));
        for text in ["Steer the boat left.", "I said hey to the neighbour.", "They say hey steer clear of that road, maybe.", "Hey. Steer left here."] {
            assert_eq!(wakes(text), None, "{text}");
        }
    }

    #[test]
    fn the_words_that_bring_steer_back_unmute_it_too() {
        for text in ["Come back.", "Start listening.", "Okay Steer, unmute.", "Microphone on.", "You can listen again.", "Turn the microphone back on."] {
            assert_eq!(resumes(text), Some(""), "{text}");
        }
        for text in ["Did you listen to the record?", "The microphone on my desk is new."] {
            assert_eq!(resumes(text), None, "{text}");
        }
    }

    #[test]
    fn hears_the_phrases_with_filler_and_punctuation() {
        for p in ["Pause.", "Okay, pause.", "Steer, pause.", "Stop listening.", "Pause listening please.", "Take a break."] {
            assert_eq!(whole(p), Some(Control::Pause), "{p}");
        }
        for r in ["Come back.", "Steer, come back.", "Start listening again.", "Okay, you can start listening again.", "Resume.", "I'm back.", "Wake up, Steer."] {
            assert_eq!(whole(r), Some(Control::Resume), "{r}");
        }
    }

    #[test]
    fn side_talk_that_holds_the_words_changes_nothing() {
        for s in [
            "I had to pause the video.",
            "Tell him to come back tomorrow.",
            "Pause the music.",
            "Can you skip that one?",
            "Stop.",
            "",
            "Okay.",
            "When do you come back from lunch?",
        ] {
            assert_eq!(whole(s), None, "{s}");
        }
    }

    #[test]
    fn stop_listening_pauses_at_the_end_of_whatever_was_heard() {
        // As the listener wrote them on 2026-12-22, each with what came before.
        for (s, before) in [
            ("Hmm. Okay, stop listening.", "Hmm."),
            (
                "The soldiers and the gloved hands are in, and it is ahead of schedule. Remaining, one last check on the pistol. Oh, you can stop listening.",
                "The soldiers and the gloved hands are in, and it is ahead of schedule. Remaining, one last check on the pistol.",
            ),
            ("Then a 20 player load test on the server. Version one stays up until then. Stop listening.", "Then a 20 player load test on the server. Version one stays up until then."),
            ("So nothing starts moving on your screen until you say go ahead or resume it. Stop listening.", "So nothing starts moving on your screen until you say go ahead or resume it."),
            ("So installing the new one would clear Stop listening.", "So installing the new one would clear"),
        ] {
            assert_eq!(control(s), Some((Control::Pause, before)), "{s}");
        }
        for (s, before) in [
            ("Stop listening.", ""),
            ("Okay, you can stop listening.", ""),
            ("Go ahead. Stop listening.", "Go ahead."),
            ("Go ahead and stop listening.", ""),
            ("Open the calculator and stop listening.", "Open the calculator"),
            ("That's it, stop listening please.", "That's it,"),
            ("I will do it now, stop listening.", "I will do it now,"),
            ("Why did it do that? Stop listening for a minute.", "Why did it do that?"),
            ("I think that is all, could you stop listening now?", "I think that is all,"),
            ("Lunch is ready. I want you to stop listening.", "Lunch is ready."),
            ("Don’t worry about it. Steer, stop listening.", "Don’t worry about it."),
        ] {
            assert_eq!(control(s), Some((Control::Pause, before)), "{s}");
        }
    }

    #[test]
    fn stop_listening_that_is_not_said_to_steer_changes_nothing() {
        for s in [
            "Don't stop listening.",
            "Okay, don’t stop listening.",
            "Please do not stop listening.",
            "Don't you stop listening.",
            "Why did it stop listening?",
            "That was odd. Why did it stop listening?",
            "Why did Steer stop listening?",
            "Why would you stop listening?",
            "Did you stop listening?",
            "I told it to stop listening.",
            "It was late, so I told it to stop listening.",
            "I don't want you to stop listening.",
            "I saw you stop listening.",
            "If you can stop listening.",
            "The app will stop listening.",
            "It pauses when I say, \"Stop listening.\"",
            "You can say pause or stop listening.",
            "I can't stop listening.",
            "Stop listening. Already pauses steer when you say it on its own.",
            "Stop listening to the radio.",
            "Open the calculator. Stop.",
        ] {
            assert_eq!(control(s), None, "{s}");
        }
    }

    #[test]
    fn what_ends_with_a_word_to_come_back_resumes() {
        for (s, before) in [
            ("Hmm, okay, come back.", ""),
            ("That is all for now. Come back.", "That is all for now."),
            ("Oh, you can start listening again.", ""),
            ("Hmm. Okay, resume.", "Hmm."),
            ("Come back.", ""),
            ("Send me your resume. Resume.", "Send me your resume."),
            ("Dinner is at six, okay come back now please.", "Dinner is at six,"),
            ("So that was the whole film Come back.", "So that was the whole film"),
            ("They left. I want you to start listening again.", "They left."),
        ] {
            assert_eq!(resumes(s), Some(before), "{s}");
        }
        for p in RESUME {
            let p = p.replace("im ", "I'm ").replace("were ", "we're ");
            for s in [format!("That is all for now. Okay, {p}."), format!("That is all for now, {p}."), format!("That is all for now, Steer, {p} please.")] {
                assert!(resumes(&s).is_some_and(|b| b.starts_with("That is all for now")), "{s}");
            }
            for s in [format!("I like it when they {p}."), format!("You can say {p}."), format!("That is all for now. Okay, {p} is what I said.")] {
                assert_eq!(resumes(&s), None, "{s}");
            }
        }
    }

    #[test]
    fn coming_back_that_is_not_said_to_steer_changes_nothing() {
        for s in [
            "When does she come back?",
            "I will come back.",
            "Do not come back.",
            "Send me your resume.",
            "Dinner is late. When does she come back?",
            "Okay, I will come back.",
            "Please do not come back.",
            "She wants a cover letter and resume.",
            "When do the kids come back?",
            "It still paused, suppose they come back.",
            "While Steer is paused, I have that same row reading resume.",
            "I have to get back to work.",
            "The kids were back.",
            "Call me when I'm back.",
            "When will you come back?",
            "Don't start listening again.",
            "He said, \"Come back.\"",
            "Come back tomorrow.",
            "Stop listening.",
        ] {
            assert_eq!(resumes(s), None, "{s}");
        }
        assert_eq!(control("Open the door. Come back."), None, "while Steer listens, it is part of what is said");
    }

    #[test]
    fn a_stop_still_being_said_waits_for_the_rest() {
        for (s, now) in [
            ("Open the calculator. Stop", "Open the calculator."),
            ("Open the calculator. Okay, stop listening", "Open the calculator."),
            ("Open the calculator. Stop the music", "Open the calculator. Stop the music"),
            ("Why did it stop", "Why did it stop"),
            ("Open the calculator", "Open the calculator"),
            ("", ""),
        ] {
            assert_eq!(settled(s), now, "{s}");
        }
    }

    #[test]
    fn hears_the_trace_phrases_and_leaves_requests_that_hold_them() {
        for (p, c) in [
            ("Show trace.", Control::ShowTrace),
            ("Steer, show me the trace, please.", Control::ShowTrace),
            ("Joe Trace", Control::ShowTrace),
            ("Hide trace.", Control::HideTrace),
            ("Okay, hide the trace now.", Control::HideTrace),
            ("Tidy up.", Control::Tidy),
            ("Compact.", Control::Tidy),
            ("Compact the list.", Control::Tidy),
            ("Clear the done items, please.", Control::Tidy),
        ] {
            assert_eq!(whole(p), Some(c), "{p}");
            assert!(may_become(p.trim_end_matches('.')), "{p}");
        }
        for s in ["Tidy up my desktop.", "I want a compact car.", "Then clear the done items from the spreadsheet.", "Show me the trace of that error.", "Hide the window.", "Clean up."] {
            assert_eq!(whole(s), None, "{s}");
        }
    }

    #[test]
    fn partials_that_may_become_a_phrase_are_held_back() {
        assert!(may_become("Pause"));
        assert!(may_become("Okay, come"));
        assert!(may_become("start listening"));
        assert!(!may_become("Pause the music"));
        assert!(!may_become("open the calculator"));
        assert!(!may_become(""));
    }
}
