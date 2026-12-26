//! Flags command-like stretches in the running transcript.
//!
//! The transcript is every word heard so far: the words of finished
//! utterances, then the words of the current partial, numbered from 0 in the
//! order spoken. Utterance boundaries are not marked, so a sentence Velma cuts
//! in two reads as one run of words.
//!
//! Each time the transcript changes, Jev reads its last [`WINDOW`] words and
//! answers three questions in one request: whether they hold a request for the
//! computer, the word where the most recent request starts, and the word where
//! it ends (or that it is still being spoken). When Jev is sure enough of all
//! three, the stretch is flagged with its first and last word.
//!
//! A flag can grow. When a later reading starts inside the last flag and ends
//! after it, and Jev also says yes to a separate question, whether the words
//! heard after the flag carry on its request, the speaker was still adding to
//! it, so the last flag is sent again under the same id with its new end. A reading that ends inside
//! the last flag is the same request seen again and changes nothing.
//!
//! At most [`IN_FLIGHT`] requests run at once. An update that arrives while
//! they are all out marks the transcript as changed, and the next answer to
//! come back sends one request for the newest words.

use serde_json::{json, Map, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const JEV_URL: &str = "https://api.typesafe.ai/v1/systemone";
const JEV_MODEL: &str = "jev-latest";

/// How many of the most recent words Jev reads each time.
pub const WINDOW: usize = 24;
/// How long after the agent asks something the words heard may be its answer.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(45);
/// Requests to Jev that may be out at once.
pub const IN_FLIGHT: usize = 3;
/// Below this probability that the window holds a request, nothing is flagged.
pub const MIN_REQUEST: f64 = 0.5;
/// Below this confidence in where the request ends, nothing is flagged.
pub const MIN_END: f64 = 0.5;
/// Below this confidence in where it starts, nothing is flagged. It is lower
/// than [`MIN_END`] because Jev often splits its confidence between two
/// neighbouring words, such as "only" and "archive", and either will do.
pub const MIN_START: f64 = 0.3;
/// From this probability of a request on, a finished utterance is flagged from
/// its first word when where the request starts is unsure. A request said in two
/// short sentences, "Go back to the campsite. It should allow dogs too.", has
/// two words it may start with, and must not be lost between them.
pub const SURE: f64 = 0.9;
/// Below this probability that the words after the last flag carry on its
/// request, the flag does not grow.
pub const MIN_CONTINUES: f64 = 0.5;

/// One command-like stretch: words `start..=end` of the transcript.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Flag {
    pub id: u32,
    pub start: usize,
    pub end: usize,
    pub text: String,
    /// True when this resends an earlier flag with a later end.
    pub grew: bool,
    /// How many words the transcript held when the reading was asked.
    pub seen: usize,
}

/// The words heard so far.
#[derive(Debug, Clone, Default)]
pub struct Transcript {
    done: Vec<String>,
    partial: Vec<String>,
    /// The first word of the last finished utterance.
    last: usize,
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

impl Transcript {
    pub fn partial(&mut self, text: &str) {
        self.partial = words(text);
    }
    pub fn utterance(&mut self, text: &str) {
        let from = self.done.len();
        self.done.extend(words(text));
        self.partial.clear();
        if self.done.len() > from {
            self.last = from;
        }
    }
    /// Where the last utterance began, when `seen` words end with it.
    pub fn uttered(&self, seen: usize) -> Option<usize> {
        (seen == self.done.len() && self.last < seen).then_some(self.last)
    }
    pub fn len(&self) -> usize {
        self.done.len() + self.partial.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn word(&self, i: usize) -> Option<&str> {
        self.done.get(i).or_else(|| self.partial.get(i - self.done.len().min(i))).map(String::as_str)
    }
    pub fn slice(&self, from: usize, to: usize) -> Vec<String> {
        (from..to.min(self.len())).filter_map(|i| self.word(i).map(str::to_string)).collect()
    }
}

/// What Jev is shown: a stretch of words starting at word `first`, which
/// words are already flagged, and a little of what came before.
#[derive(Debug, Clone)]
pub struct Reading {
    pub first: usize,
    pub words: Vec<String>,
    pub flagged: Vec<bool>,
    pub before: String,
    /// What the agent just asked the person, whose answer may not sound like a request.
    pub asked: Option<String>,
    /// The last flag's words and the words heard after it, when both are in view.
    pub after_flag: Option<(String, String)>,
}

impl Reading {
    pub fn of(t: &Transcript, flags: &[Flag]) -> Reading {
        let len = t.len();
        let first = len.saturating_sub(WINDOW);
        let words = t.slice(first, len);
        let flagged = (first..len).map(|i| flags.iter().any(|f| f.start <= i && i <= f.end)).collect();
        let before = t.slice(first.saturating_sub(12), first).join(" ");
        let after_flag = flags.last().filter(|f| f.end + 1 < len && f.end + 1 >= first).map(|f| (t.slice(f.start, f.end + 1).join(" "), t.slice(f.end + 1, len).join(" ")));
        Reading { first, words, flagged, before, asked: None, after_flag }
    }

    fn excerpt(&self, from: usize, to: usize) -> String {
        self.words[from..to.min(self.words.len())].join(" ")
    }

    pub fn state(&self) -> Value {
        let mut state = json!({
            "what_this_is": "Live speech from a person sitting at a computer while a computer-use agent works for them. Words arrive as they are spoken, the newest last, and the last few may still change. Most of it is ordinary talk.",
            "said_earlier": self.before,
            "recent_words": self.words.iter().enumerate().map(|(i, w)| {
                let mut o = json!({ "n": self.first + i, "word": w });
                if self.flagged[i] { o["already_flagged"] = true.into(); }
                o
            }).collect::<Vec<_>>(),
            "recent_speech": self.words.join(" "),
        });
        if let Some(asked) = &self.asked {
            state["agent_just_asked"] = asked.clone().into();
        }
        state
    }

    pub fn questions(&self) -> Value {
        let mut q = self.places();
        if let Some((request, after)) = &self.after_flag {
            q["continues"] = json!({
                "type": "noul",
                "instructions": {
                    "question": "The person made the request below and then kept talking. Are the words after it still part of that same request, adding its details, such as \"for Saturday\" after \"check the weather\" or \"by date\" after \"rename the photos\", finishing its sentence, or correcting it, such as \"no, the twenty fifth\"? Answer no when they are ordinary talk, a comment, a new sentence, or a different request.",
                    "request": request,
                    "words_after_it": after,
                },
            });
        }
        q
    }

    fn places(&self) -> Value {
        let n = self.words.len();
        let mut start = Map::new();
        let mut end = Map::new();
        for i in 0..n {
            let at = self.first + i;
            start.insert(format!("w{at}"), format!("Word {at}, \"{}\". The request begins: \"{}\"", self.words[i], self.excerpt(i, i + 6)).into());
            end.insert(format!("w{at}"), format!("Word {at}, \"{}\". The request ends: \"{}\"", self.words[i], self.excerpt(i.saturating_sub(5), i + 1)).into());
        }
        start.insert("none".into(), "There is no request for the computer in the recent words.".into());
        end.insert("unfinished".into(), "The person is still in the middle of saying the request: its last word so far leaves it incomplete, such as \"set an alarm for\".".into());
        end.insert("none".into(), "There is no request for the computer in the recent words.".into());
        json!({
            "request": {
                "type": "noul",
                "instructions": "Do the recent words contain something the person wants the computer or its agent to do or to keep doing, or a change to the work it is doing? Count commands, requests, and instructions such as \"open the projects folder\", \"can you check the weather\", \"skip that one\", \"do the photos next\", \"only the ones from this week\", \"always open the calculator in advanced mode\", \"my notes are in Obsidian now\", \"what do you know about my notes\". When \"agent_just_asked\" is given, an answer to it counts too, such as \"six in the evening\". So does the rest of an earlier request, or a correction of it, such as \"no, the twenty fifth\", and a wish for finished work to come out different, such as \"go back to the flight, it should have an aisle seat\" or \"the poster needs to be bigger\". Do not count chatting, words said to another person even when they correct that person, thinking aloud, reactions, remarks that ask for no change such as \"that flight was cheap\", stories about the past, questions about how things are going, or words said to someone else in the room.",
            },
            "start": {
                "type": "choice",
                "instructions": "The person may give several requests between stretches of ordinary talk. Find the most recent request for the computer in the recent words. At which word does it begin? Leave out filler before it such as \"okay\", \"so\", \"oh\" and \"and\", but keep polite openings such as \"can you\" or \"please\". A request can run across a pause. A request about how things should be done from now on begins where that rule begins, such as at \"whenever\" in \"by the way whenever you open the calculator always switch it to advanced mode\", or at \"my\" in \"oh and my notes are in Obsidian now\".",
                "criteria": Value::Object(start),
            },
            "end": {
                "type": "choice",
                "instructions": "For that same most recent request, at which word does it end? It ends at its last word that belongs to the request, before any ordinary talk that follows. A request about how things should be done from now on ends with that rule, such as at \"now\" in \"my notes are in Obsidian now\". If the speech stops in the middle of the request, answer unfinished.",
                "criteria": Value::Object(end),
            },
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answers {
    pub request: f64,
    pub start: Option<(String, f64)>,
    pub end: Option<(String, f64)>,
    /// Whether the words after the last flag carry on its request, when asked.
    pub continues: Option<f64>,
}

pub fn read_answers(v: &Value) -> Answers {
    let choice = |k: &str| {
        let a = &v[k];
        a["choice"].as_str().map(|c| (c.to_string(), a["confidence"].as_f64().unwrap_or(0.0)))
    };
    Answers { request: v["request"]["noul"].as_f64().unwrap_or(0.0), start: choice("start"), end: choice("end"), continues: v["continues"]["noul"].as_f64() }
}

fn word_at(choice: &Option<(String, f64)>, min: f64) -> Option<usize> {
    let (c, conf) = choice.as_ref()?;
    if *conf < min {
        return None;
    }
    c.strip_prefix('w')?.parse().ok()
}

/// The stretch an answer names, when Jev is sure of it and it is finished.
///
/// Jev names the start and the end apart, and can be sure that a new request
/// has begun while its end still points at the old one, whose end is `flagged`.
/// The start is then right, and the request runs to the last word heard, of `seen`.
/// `uttered` is where the utterance began that the words end with, once it is over.
pub fn stretch(a: &Answers, seen: usize, flagged: Option<usize>, uttered: Option<usize>) -> Option<(usize, usize)> {
    if a.request < MIN_REQUEST {
        return None;
    }
    let e = word_at(&a.end, MIN_END)?;
    let unsure = || uttered.filter(|u| a.request >= SURE && *u <= e && flagged.is_none_or(|f| f < *u) && word_at(&a.start, 0.0).is_some());
    let s = word_at(&a.start, MIN_START).or_else(unsure)?;
    if s > e {
        return (flagged.is_some_and(|f| s > f) && s < seen).then(|| (s, seen - 1));
    }
    Some((s, e))
}

/// The word where a request starts that Jev hears still being spoken: it is
/// sure of a request and its start, and says its end is unfinished.
pub fn still_going(a: &Answers) -> Option<usize> {
    let unfinished = a.end.as_ref().is_some_and(|(c, conf)| c == "unfinished" && *conf >= MIN_END);
    (a.request >= MIN_REQUEST && unfinished).then(|| word_at(&a.start, MIN_START)).flatten()
}

/// What a stretch does to the flags: a new flag, the last flag grown, or nothing.
/// The last flag grows only when `grows` says the words after it carry on its request.
pub fn place(flags: &mut Vec<Flag>, t: &Transcript, (s, e): (usize, usize), seen: usize, grows: bool) -> Option<Flag> {
    if e >= t.len() {
        return None; // the words it named were revised away
    }
    let text = |s: usize, e: usize| t.slice(s, e + 1).join(" ");
    match flags.last_mut() {
        Some(last) if e <= last.end && s >= last.start.saturating_sub(2) => None,
        Some(last) if grows && s <= last.end + 1 && e > last.end => {
            last.end = e;
            last.text = text(last.start, e);
            last.grew = true;
            last.seen = seen;
            Some(last.clone())
        }
        // Jev heard a request that runs past the last one, yet is not more of
        // it: it took the old request for the new one's beginning. The new
        // words are a request of their own.
        Some(last) if s <= last.end && e < last.end + 2 => None,
        last => {
            let s = last.map_or(s, |l| s.max(l.end + 1));
            if flags.iter().any(|f| s <= f.end && f.start <= e) {
                return None;
            }
            let f = Flag { id: flags.len() as u32 + 1, start: s, end: e, text: text(s, e), grew: false, seen };
            flags.push(f.clone());
            Some(f)
        }
    }
}

fn ask(http: &ureq::Agent, key: &str, r: &Reading) -> Result<Answers, String> {
    let body = json!({ "model": JEV_MODEL, "state": r.state(), "questions": r.questions() });
    match http.post(JEV_URL).set("content-type", "application/json").set("authorization", &format!("Bearer {key}")).send_json(body) {
        Ok(res) => {
            let v: Value = res.into_json().map_err(|e| format!("Jev's answer could not be read: {e}"))?;
            Ok(read_answers(&v["answers"]))
        }
        Err(ureq::Error::Status(code, res)) => {
            let text: String = res.into_string().unwrap_or_default().chars().take(200).collect();
            Err(format!("Jev answered {code}: {text}"))
        }
        Err(e) => Err(format!("Jev could not be reached: {e}")),
    }
}

/// Answers a reading, as Jev does.
type Ask = dyn Fn(&Reading) -> Result<Answers, String> + Send + Sync;

/// What the flagger reports.
#[derive(Debug, Clone)]
pub enum Out {
    Flag(Flag),
    /// One reading, for logs and tests: words seen, answers, milliseconds.
    Read { seen: usize, answers: Answers, ms: u128 },
    Error(String),
}

struct State {
    transcript: Transcript,
    flags: Vec<Flag>,
    /// From the newest reading: the word where a request starts that Jev
    /// hears still being spoken, and how many words that reading saw.
    going: (Option<usize>, usize),
    out: usize,
    changed: bool,
    /// What the agent last asked the person, and when.
    asked: Option<(String, Instant)>,
}

/// Reads the transcript as it arrives and reports each flagged stretch.
#[derive(Clone)]
pub struct Flagger {
    ask: Arc<Ask>,
    state: Arc<Mutex<State>>,
    report: Arc<Mutex<Box<dyn FnMut(Out) + Send>>>,
}

impl Flagger {
    pub fn new(key: String, report: impl FnMut(Out) + Send + 'static) -> Result<Self, String> {
        if key.is_empty() {
            return Err("No Jev key. Add one in Steer's settings.".into());
        }
        let http = ureq::AgentBuilder::new().max_idle_connections_per_host(IN_FLIGHT + 1).build();
        Ok(Flagger::reading_with(move |r| ask(&http, &key, r), report))
    }

    /// A flagger whose readings are answered by `ask`.
    pub fn reading_with(ask: impl Fn(&Reading) -> Result<Answers, String> + Send + Sync + 'static, report: impl FnMut(Out) + Send + 'static) -> Self {
        Flagger {
            ask: Arc::new(ask),
            state: Arc::new(Mutex::new(State { transcript: Transcript::default(), flags: vec![], going: (None, 0), out: 0, changed: false, asked: None })),
            report: Arc::new(Mutex::new(Box::new(report))),
        }
    }

    /// The agent asked the person something, or `None` when the question is settled.
    pub fn asked(&self, what: Option<&str>) {
        self.state.lock().unwrap().asked = what.map(|w| (w.to_string(), Instant::now()));
    }

    pub fn partial(&self, text: &str) {
        self.state.lock().unwrap().transcript.partial(text);
        self.changed();
    }

    pub fn utterance(&self, text: &str) {
        self.state.lock().unwrap().transcript.utterance(text);
        self.changed();
    }

    /// Words `from..to` of the transcript, joined by spaces.
    pub fn words(&self, from: usize, to: usize) -> String {
        self.state.lock().unwrap().transcript.slice(from, to).join(" ")
    }

    /// How many words the transcript holds.
    pub fn len(&self) -> usize {
        self.state.lock().unwrap().transcript.len()
    }

    /// Where a request starts that Jev, in its newest reading, hears still
    /// being spoken.
    pub fn going(&self) -> Option<usize> {
        self.state.lock().unwrap().going.0
    }

    pub fn flags(&self) -> Vec<Flag> {
        self.state.lock().unwrap().flags.clone()
    }

    /// Requests still out.
    pub fn busy(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.out > 0 || s.changed
    }

    fn changed(&self) {
        let reading = {
            let mut s = self.state.lock().unwrap();
            if s.transcript.is_empty() {
                return;
            }
            if s.out >= IN_FLIGHT {
                s.changed = true;
                return;
            }
            s.out += 1;
            s.changed = false;
            let mut r = Reading::of(&s.transcript, &s.flags);
            r.asked = s.asked.as_ref().filter(|(_, at)| at.elapsed() < ANSWER_WITHIN).map(|(w, _)| w.clone());
            (r, s.transcript.len())
        };
        let me = self.clone();
        std::thread::spawn(move || me.read(reading.0, reading.1));
    }

    fn read(&self, reading: Reading, seen: usize) {
        let t0 = Instant::now();
        let result = (self.ask)(&reading);
        let ms = t0.elapsed().as_millis();
        let mut outs = vec![];
        let again = {
            let mut s = self.state.lock().unwrap();
            s.out -= 1;
            match result {
                Ok(a) => {
                    if seen >= s.going.1 {
                        s.going = (still_going(&a), seen);
                    }
                    if let Some(st) = stretch(&a, seen, s.flags.last().map(|f| f.end), s.transcript.uttered(seen)) {
                        let State { flags, transcript, .. } = &mut *s;
                        if let Some(f) = place(flags, transcript, st, seen, a.continues.is_some_and(|c| c >= MIN_CONTINUES)) {
                            outs.push(Out::Flag(f));
                        }
                    }
                    outs.insert(0, Out::Read { seen, answers: a, ms });
                }
                Err(e) => outs.push(Out::Error(e)),
            }
            s.changed
        };
        {
            let mut report = self.report.lock().unwrap();
            for o in outs {
                report(o);
            }
        }
        if again {
            self.changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(utterances: &[&str]) -> Transcript {
        let mut t = Transcript::default();
        for u in utterances {
            t.utterance(u);
        }
        t
    }

    #[test]
    fn transcript_joins_utterances_and_the_partial() {
        let mut t = heard(&["could you set an alarm"]);
        t.partial("for seven");
        assert_eq!(t.len(), 7);
        assert_eq!(t.slice(4, 7).join(" "), "alarm for seven");
        t.utterance("for seven tomorrow");
        assert_eq!(t.len(), 8);
    }

    #[test]
    fn reading_keeps_the_last_window_and_marks_flags() {
        let t = heard(&[&"word ".repeat(30), "open the folder"]);
        let flags = vec![Flag { id: 1, start: 30, end: 32, text: String::new(), grew: false, seen: 33 }];
        let r = Reading::of(&t, &flags);
        assert_eq!(r.first, 33 - WINDOW);
        assert_eq!(r.words.len(), WINDOW);
        assert!(r.flagged[WINDOW - 1] && !r.flagged[0]);
        assert!(r.questions()["start"]["criteria"]["w30"].as_str().unwrap().contains("open the folder"));
    }

    fn ans(req: f64, s: &str, e: &str) -> Answers {
        Answers { request: req, start: Some((s.into(), 0.9)), end: Some((e.into(), 0.9)), continues: None }
    }

    #[test]
    fn unsure_or_unfinished_readings_flag_nothing() {
        assert_eq!(stretch(&ans(0.2, "w1", "w3"), 9, None, None), None);
        assert_eq!(stretch(&ans(0.9, "w1", "unfinished"), 9, None, None), None);
        assert_eq!(stretch(&ans(0.9, "none", "w3"), 9, None, None), None);
        assert_eq!(stretch(&ans(0.9, "w4", "w3"), 9, None, None), None);
        assert_eq!(stretch(&ans(0.9, "w1", "w3"), 9, None, None), Some((1, 3)));
        // A new request whose end still points at the old one's runs to the last word.
        assert_eq!(stretch(&ans(0.9, "w5", "w3"), 9, Some(3), None), Some((5, 8)));
        assert_eq!(stretch(&ans(0.9, "w3", "w2"), 9, Some(3), None), None);
        // A finished utterance sure to hold a request begins it, when Jev cannot
        // say which of its two sentences does.
        let split = Answers { start: Some(("w7".into(), 0.28)), ..ans(0.99, "w7", "w8") };
        assert_eq!(stretch(&split, 9, Some(3), Some(4)), Some((4, 8)));
        assert_eq!(stretch(&split, 9, Some(3), None), None, "it may still go on");
        assert_eq!(stretch(&Answers { request: 0.7, ..split }, 9, Some(3), Some(4)), None);
    }

    #[test]
    fn flags_are_new_grown_or_repeats() {
        let t = heard(&["okay could you set an alarm for seven tomorrow then open the folder"]);
        let mut flags = vec![];
        let f = place(&mut flags, &t, (1, 7), 8, false).unwrap();
        assert_eq!((f.id, f.text.as_str(), f.grew), (1, "could you set an alarm for seven", false));
        assert_eq!(place(&mut flags, &t, (1, 7), 9, true), None);
        assert_eq!(place(&mut flags, &t, (1, 8), 9, false), None);
        let g = place(&mut flags, &t, (1, 8), 9, true).unwrap();
        assert_eq!((g.id, g.end, g.grew), (1, 8, true));
        let h = place(&mut flags, &t, (10, 12), 13, false).unwrap();
        assert_eq!((h.id, h.text.as_str()), (2, "open the folder"));
        assert_eq!(place(&mut flags, &t, (1, 8), 13, true), None);
    }
}
