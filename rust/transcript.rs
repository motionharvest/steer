//! What was said on a call: the user's words, heard by the microphone, and the
//! others', heard from the desktop's sound, each with its speaker.
//!
//! A call is one file of JSON records, one to a line, in `calls` under Steer's
//! state folder. A record is only ever added, so a call survives a crash, and
//! opening the file again plays the records back:
//!
//! ```text
//! { "call": <ms>, "me": "Name" }                 the call began
//! { "line": 1, "at": <ms>, "ms": 900, "who": "me", "text": "…" }
//! { "line": 2, "at": <ms>, "ms": 700, "who": 1, "text": "…" }   voice 1
//! { "voice": 1, "name": "…" }                    the user named a voice
//! { "same": [[3, 1]] }                           voice 3 was voice 1 all along
//! { "ended": <ms> }
//! ```
//!
//! Beside it is the same call to read, as Markdown, written again with each
//! record. A line's number never changes, so it is what to link to.
//!
//! The folder and its files are readable by the user alone, and the folder
//! tells Git to ignore all of it, wherever the state folder is.

use crate::voice::{near, words};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Who {
    Me,
    Voice(u32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub id: u32,
    /// When it was said, in milliseconds since the epoch, and for how long.
    pub at: u64,
    pub ms: u64,
    pub who: Who,
    pub text: String,
}

#[derive(Default)]
struct State {
    began: u64,
    ended: Option<u64>,
    me: String,
    lines: Vec<Line>,
    names: BTreeMap<u32, String>,
    same: BTreeMap<u32, u32>,
}

impl State {
    fn apply(&mut self, r: &Value) {
        let num = |v: &Value| v.as_u64().map(|n| n as u32);
        if let Some(at) = r["call"].as_u64() {
            self.began = at;
            self.me = r["me"].as_str().unwrap_or("Me").to_string();
        } else if let Some(id) = num(&r["line"]) {
            let who = num(&r["who"]).map_or(Who::Me, |v| Who::Voice(self.voice(v)));
            let text = r["text"].as_str().unwrap_or("").to_string();
            self.lines.push(Line { id, at: r["at"].as_u64().unwrap_or(0), ms: r["ms"].as_u64().unwrap_or(0), who, text });
        } else if let (Some(v), Some(name)) = (num(&r["voice"]), r["name"].as_str()) {
            self.names.insert(self.voice(v), name.to_string());
        } else if let Some(map) = r["same"].as_array() {
            for (from, to) in map.iter().filter_map(|p| Some((num(&p[0])?, num(&p[1])?))) {
                let to = self.voice(to);
                if from == to {
                    continue;
                }
                self.same.insert(from, to);
                for l in &mut self.lines {
                    if l.who == Who::Voice(from) {
                        l.who = Who::Voice(to);
                    }
                }
                if let Some(name) = self.names.remove(&from) {
                    self.names.entry(to).or_insert(name);
                }
            }
        } else if let Some(at) = r["ended"].as_u64() {
            self.ended = Some(at);
        }
    }

    /// The voice a number stands for, once two were found to be one.
    fn voice(&self, v: u32) -> u32 {
        let mut v = v;
        // A map never holds more steps than entries, even if it were a ring.
        for _ in 0..=self.same.len() {
            match self.same.get(&v) {
                Some(to) => v = *to,
                None => break,
            }
        }
        v
    }

    fn label(&self, who: Who) -> String {
        match who {
            Who::Me => self.me.clone(),
            Who::Voice(v) => self.names.get(&v).cloned().unwrap_or_else(|| format!("Voice {v}")),
        }
    }

    fn in_order(&self) -> Vec<Line> {
        let mut lines = self.lines.clone();
        lines.sort_by_key(|l| (l.at, l.id));
        lines
    }

    fn page(&self) -> String {
        let d = local(self.began);
        let mut out = format!("# Call on {} {} {}, {}\n", d.tm_mday, MONTHS[d.tm_mon as usize % 12], d.tm_year + 1900, clock(&d, false));
        for l in self.in_order() {
            out.push_str(&format!("\n{} **{}:** {}\n", clock(&local(l.at), true), self.label(l.who), l.text));
        }
        if let Some(at) = self.ended {
            out.push_str(&format!("\n{} The call ended.\n", clock(&local(at), true)));
        }
        out
    }
}

/// One call's transcript, open for adding to.
pub struct Transcript {
    path: PathBuf,
    state: Mutex<State>,
}

/// Where calls are kept, under Steer's state folder.
pub fn folder(state_dir: &Path) -> PathBuf {
    state_dir.join("calls")
}

impl Transcript {
    /// A new call's file, in the folder for calls.
    pub fn begin(folder: &Path, at: u64) -> io::Result<Transcript> {
        private_folder(folder)?;
        let d = local(at);
        let name = format!("{:04}-{:02}-{:02}-{:02}{:02}{:02}", d.tm_year + 1900, d.tm_mon + 1, d.tm_mday, d.tm_hour, d.tm_min, d.tm_sec);
        let mut n = 1;
        let path = loop {
            let path = folder.join(if n == 1 { format!("{name}.jsonl") } else { format!("{name}-{n}.jsonl") });
            match private_file().create_new(true).open(&path) {
                Ok(_) => break path,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 100 => n += 1,
                Err(e) => return Err(e),
            }
        };
        let t = Transcript { path, state: Mutex::default() };
        t.add(json!({ "call": at, "me": my_name() }))?;
        Ok(t)
    }

    /// A call kept earlier.
    pub fn open(path: &Path) -> io::Result<Transcript> {
        let mut state = State::default();
        for line in fs::read_to_string(path)?.lines() {
            // A record cut short by a crash is passed over.
            if let Ok(r) = serde_json::from_str(line) {
                state.apply(&r);
            }
        }
        Ok(Transcript { path: path.to_path_buf(), state: Mutex::new(state) })
    }

    /// The last call kept in the folder. The names are dates, so they sort.
    pub fn latest(folder: &Path) -> Option<Transcript> {
        let paths = fs::read_dir(folder).ok()?.flatten().map(|e| e.path());
        let last = paths.filter(|p| p.extension().is_some_and(|x| x == "jsonl")).max_by_key(|p| p.file_stem().map(|s| s.to_owned()))?;
        Transcript::open(&last).ok()
    }

    /// Adds one record: to the file, to what is held, and to the page.
    fn add(&self, r: Value) -> io::Result<()> {
        let mut s = self.state.lock().unwrap();
        self.add_to(&mut s, r)
    }

    fn add_to(&self, s: &mut State, r: Value) -> io::Result<()> {
        let mut f = private_file().append(true).open(&self.path)?;
        f.write_all(format!("{r}\n").as_bytes())?;
        s.apply(&r);
        let part = self.path.with_extension("part");
        let mut page = private_file().write(true).truncate(true).open(&part)?;
        page.write_all(s.page().as_bytes())?;
        fs::rename(&part, self.page())
    }

    /// Adds what someone said, and gives its line's number.
    pub fn line(&self, at: u64, ms: u64, who: Who, text: &str) -> io::Result<u32> {
        let mut s = self.state.lock().unwrap();
        let id = s.lines.len() as u32 + 1;
        let who = match who {
            Who::Me => json!("me"),
            Who::Voice(v) => json!(v),
        };
        self.add_to(&mut s, json!({ "line": id, "at": at, "ms": ms, "who": who, "text": text }))?;
        Ok(id)
    }

    /// Gives a voice its name, on every line it said and will say. False when
    /// no such voice was heard.
    pub fn name(&self, voice: u32, name: &str) -> io::Result<bool> {
        let mut s = self.state.lock().unwrap();
        let v = s.voice(voice);
        if !s.lines.iter().any(|l| l.who == Who::Voice(v)) {
            return Ok(false);
        }
        self.add_to(&mut s, json!({ "voice": v, "name": name }))?;
        Ok(true)
    }

    /// Voices found to be earlier ones: each first number is the second.
    pub fn same(&self, map: &[(u32, u32)]) -> io::Result<()> {
        self.add(json!({ "same": map }))
    }

    pub fn end(&self, at: u64) -> io::Result<()> {
        self.add(json!({ "ended": at }))
    }

    /// Deletes the call, records and page both.
    pub fn delete(&self) -> io::Result<()> {
        let _s = self.state.lock().unwrap();
        for p in [self.path.clone(), self.page(), self.path.with_extension("part")] {
            match fs::remove_file(p) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }

    /// The records' file, and the page to read beside it.
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn page(&self) -> PathBuf {
        self.path.with_extension("md")
    }

    /// Every line, in the order it was said.
    pub fn lines(&self) -> Vec<Line> {
        self.state.lock().unwrap().in_order()
    }

    /// Who said it, as the transcript writes it: the user's name, the name
    /// given to a voice, or its number.
    pub fn label(&self, who: Who) -> String {
        self.state.lock().unwrap().label(who)
    }

    /// When the call began and ended.
    pub fn times(&self) -> (u64, Option<u64>) {
        let s = self.state.lock().unwrap();
        (s.began, s.ended)
    }
}

fn private_file() -> OpenOptions {
    let mut o = File::options();
    o.write(true).create(true).mode(0o600);
    o
}

fn private_folder(folder: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    fs::set_permissions(folder, Permissions::from_mode(0o700))?;
    let ignore = folder.join(".gitignore");
    if !ignore.exists() {
        private_file().open(ignore)?.write_all(b"*\n")?;
    }
    Ok(())
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn local(ms: u64) -> libc::tm {
    let t = (ms / 1000) as libc::time_t;
    // SAFETY: localtime_r only writes the struct it is given.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    }
}

/// The time of day at `ms`, as the page writes it.
pub fn time_of_day(ms: u64) -> String {
    clock(&local(ms), false)
}

/// The same with the day of the week.
pub fn day_and_time(ms: u64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let d = local(ms);
    format!("{} {}", DAYS[d.tm_wday as usize % 7], clock(&d, false))
}

fn clock(d: &libc::tm, seconds: bool) -> String {
    let hour = if d.tm_hour % 12 == 0 { 12 } else { d.tm_hour % 12 };
    let half = if d.tm_hour < 12 { "AM" } else { "PM" };
    if seconds {
        format!("{hour}:{:02}:{:02} {half}", d.tm_min, d.tm_sec)
    } else {
        format!("{hour}:{:02} {half}", d.tm_min)
    }
}

/// The user's first name, as the computer has it.
fn my_name() -> String {
    // SAFETY: getpwuid gives a record that stays put until the next call, and
    // the name is copied out of it at once.
    let full = unsafe {
        let p = libc::getpwuid(libc::getuid());
        if p.is_null() || (*p).pw_gecos.is_null() {
            String::new()
        } else {
            std::ffi::CStr::from_ptr((*p).pw_gecos).to_string_lossy().into_owned()
        }
    };
    let first = full.split([',', ' ']).next().unwrap_or("").to_string();
    let mut c = first.chars();
    c.next().map_or("Me".to_string(), |f| f.to_uppercase().chain(c).collect())
}

/// Words somebody said, and when.
#[derive(Debug, Clone, PartialEq)]
pub struct Said {
    pub at: u64,
    pub ms: u64,
    pub text: String,
}

/// How far apart the same word may be on the two streams. A word's moment is
/// worked out from its place in its utterance, so it is only near.
const APART_MS: u64 = 3000;
/// An echo is heard while it is said, so no word of it was said before the
/// microphone's utterance began or after it ended, but for this much, which the
/// service's times may be out by.
const OUT_MS: u64 = 500;
/// For one or two words alone, which people do say at the same time.
const APART_SHORT_MS: u64 = 1000;
/// So many words in a row, the same and at the same time, are an echo.
const RUN: usize = 3;

const ANSWERS: &[&str] = &["yes", "yeah", "yep", "no", "nope", "okay", "ok", "right", "sure", "exactly", "agreed", "thanks", "sorry", "wait", "great", "perfect", "hello", "hi", "goodbye", "bye"];

/// What the user said, out of what the microphone heard: with the speakers on
/// it also hears the others. Their words are taken out where the same words,
/// in the same order, come from the desktop's sound at the same time. The user
/// repeating what someone just said is kept, since it comes after. `None` when
/// nothing of it was the user's; otherwise their words, from when they began.
pub fn mine(heard: &Said, others: &[Said]) -> Option<Said> {
    // Each word of the microphone's, with the written word it is part of.
    let written: Vec<&str> = heard.text.split_whitespace().collect();
    let a: Vec<(usize, String)> = written.iter().enumerate().flat_map(|(i, w)| words(w).into_iter().map(move |w| (i, w))).collect();
    let moment = |s: &Said, i: usize, n: usize| s.at + s.ms * (2 * i as u64 + 1) / (2 * n as u64);
    let mut b: Vec<(u64, String)> = vec![];
    for o in others {
        let w = words(&o.text);
        let n = w.len();
        b.extend(w.into_iter().enumerate().map(|(i, w)| (moment(o, i, n), w)));
    }
    b.retain(|(at, _)| (heard.at.saturating_sub(OUT_MS)..=heard.at + heard.ms + OUT_MS).contains(at));
    b.sort_by_key(|(at, _)| *at);
    if a.is_empty() || b.is_empty() {
        return Some(heard.clone()).filter(|h| !h.text.trim().is_empty());
    }
    let apart = if a.len() < RUN { APART_SHORT_MS } else { APART_MS };
    // How much alike two words are: the same one counts more than a near one.
    let like = |i: usize, j: usize| match moment(heard, i, a.len()).abs_diff(b[j].0) <= apart {
        true if a[i].1 == b[j].1 => 3,
        true if near(&a[i].1, &b[j].1) => 2,
        _ => 0,
    };
    // The most the two have in common, in order.
    let mut best = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            let skip = best[i + 1][j].max(best[i][j + 1]);
            best[i][j] = skip.max(if like(i, j) > 0 { best[i + 1][j + 1] + like(i, j) } else { 0 });
        }
    }
    let mut echo = vec![false; a.len()];
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if like(i, j) > 0 && best[i][j] == best[i + 1][j + 1] + like(i, j) {
            echo[i] = true;
            i += 1;
            j += 1;
        } else if best[i + 1][j] >= best[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    // An echo is several shared words in a row, with a word misheard here and
    // there among them. A few shared words on their own are none.
    let shared = echo.clone();
    let answer = |i: usize| ANSWERS.contains(&a[i].1.as_str());
    let mut at = 0;
    while at < a.len() {
        let mut to = at;
        while to < a.len() && (shared[to] || to > at && !answer(to) && shared[to - 1] && shared.get(to + 1) == Some(&true)) {
            to += 1;
        }
        let run = shared[at..to].iter().filter(|e| **e).count();
        echo[at..to].fill(run >= RUN || run == a.len());
        at = to.max(at + 1);
    }
    // A word or two left beside an echo are the echo misheard, unless they are
    // the kind of answer people give while another talks.
    if echo.contains(&true) {
        let mut at = 0;
        while at < a.len() {
            let left = echo[at..].iter().take_while(|e| !**e).count();
            if left < RUN && !(at..at + left).any(answer) {
                echo[at..at + left].fill(true);
            }
            at += left.max(1);
        }
    }
    let (first, last) = (echo.iter().position(|e| !*e)?, echo.iter().rposition(|e| !*e)?);
    let keep: Vec<&str> = written.iter().enumerate().filter(|(w, _)| !a.iter().zip(&echo).any(|((of, _), e)| of == w && *e)).map(|(_, w)| *w).collect();
    let edge = |i: usize| heard.at + heard.ms * i as u64 / a.len() as u64;
    Some(Said { at: edge(first), ms: edge(last + 1) - edge(first), text: keep.join(" ") })
}

/// The voice and the name in "Voice 2 is Martina", said on a call or after it.
/// The listener writes a name with a capital, so "voice 2 is too loud" is none.
pub fn naming(text: &str) -> Option<(u32, String)> {
    static NAMING: OnceLock<Regex> = OnceLock::new();
    let re = NAMING.get_or_init(|| {
        Regex::new(r"^(?i:(?:(?:okay|ok|so|and|steer|hey|please)[,.]? )*(?:(?:name|call) )?(?:voice|speaker)(?: number)? (\w+),? (?:(?:is|was) )?(?:called |named )?)(\p{Lu}[\p{L}'’-]*\.?(?: \p{Lu}[\p{L}'’-]*){0,2})[.!]?$").unwrap()
    });
    let c = re.captures(text.trim())?;
    Some((number(&c[1])?, c[2].trim_end_matches('.').to_string()))
}

/// Whether words still being spoken may yet name a voice.
pub fn may_name(text: &str) -> bool {
    let w = words(text);
    let w: Vec<&str> = w.iter().map(String::as_str).filter(|w| !["okay", "ok", "so", "and", "steer", "hey", "please", "name", "call"].contains(w)).collect();
    matches!(w.first(), Some(&"voice" | &"speaker")) && w.get(1).is_none_or(|n| *n == "number" || number(n).is_some())
}

/// A spoken number, with the words the listener writes for a short one.
fn number(word: &str) -> Option<u32> {
    let w = word.to_lowercase();
    if let Ok(n) = w.parse() {
        return Some(n);
    }
    let n = match w.as_str() {
        "won" => 1,
        "to" | "too" => 2,
        "for" => 4,
        w => (1..=20).find(|n| words(&n.to_string()) == [w])?,
    };
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("steer-transcript-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        folder(&d)
    }

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_call_is_kept_private_and_comes_back_whole() {
        let dir = temp("kept");
        let t = Transcript::begin(&dir, 1_700_000_000_000).unwrap();
        assert_eq!(t.line(1_700_000_002_000, 900, Who::Voice(1), "Good morning.").unwrap(), 1);
        assert_eq!(t.line(1_700_000_001_000, 500, Who::Me, "Hello there.").unwrap(), 2);
        t.line(1_700_000_004_000, 800, Who::Voice(2), "Shall we start?").unwrap();
        t.line(1_700_000_005_000, 800, Who::Voice(3), "Yes, let's.").unwrap();
        assert!(!t.name(7, "Nobody").unwrap(), "a voice not heard has no name");
        assert!(t.name(2, "Martina").unwrap());
        t.same(&[(3, 1)]).unwrap();
        t.end(1_700_000_009_000).unwrap();
        for (p, m) in [(dir.clone(), 0o700), (t.path().into(), 0o600), (t.page(), 0o600), (dir.join(".gitignore"), 0o600)] {
            assert_eq!(mode(&p), m, "{}", p.display());
        }
        assert_eq!(fs::read_to_string(dir.join(".gitignore")).unwrap(), "*\n");

        let again = Transcript::latest(&dir).unwrap();
        assert_eq!(again.lines(), t.lines());
        assert_eq!(again.times(), (1_700_000_000_000, Some(1_700_000_009_000)));
        let who: Vec<String> = again.lines().iter().map(|l| again.label(l.who)).collect();
        assert_eq!(who[1..], ["Voice 1", "Martina", "Voice 1"]);
        assert_eq!(again.lines()[0].id, 2, "in the order said, each with its own number");
        let page = fs::read_to_string(t.page()).unwrap();
        assert!(page.contains("**Martina:** Shall we start?") && page.contains("The call ended."), "{page}");
        // A second call in the same second has its own file.
        assert_ne!(Transcript::begin(&dir, 1_700_000_000_000).unwrap().path(), t.path());
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    fn said(at: u64, ms: u64, text: &str) -> Said {
        Said { at, ms, text: text.into() }
    }

    fn left(heard: &Said, others: &[Said]) -> String {
        mine(heard, others).map_or(String::new(), |s| s.text)
    }

    #[test]
    fn the_others_words_are_taken_out_of_the_users() {
        let other = said(10_000, 4000, "I will send the drawings over on Thursday afternoon.");
        // Heard again through the speakers, a word misheard.
        assert_eq!(left(&said(10_150, 4000, "I will send the drawing over on Thursday after noon."), &[other.clone()]), "");
        // The user speaks after the echo, in the same utterance.
        let both = said(10_150, 6500, "I will send the drawings over on Thursday afternoon. Perfect, that gives me the weekend.");
        assert_eq!(left(&both, &[other.clone()]), "Perfect, that gives me the weekend.");
        let own = mine(&both, &[other.clone()]).unwrap();
        assert!((14_000..15_000).contains(&own.at) && own.at + own.ms == 16_650, "they have their own time: {own:?}");
        // The user in the middle of a long stretch of the others.
        let long = said(10_100, 13_000, "I will send the drawings over on Thursday afternoon. Yes. Then we will ring the supplier about a discount for the whole order. Ask them about delivery too. They offered one last spring.");
        let theirs = [other.clone(), said(14_800, 4200, "Then we will ring the supplier about a discount for the whole order."), said(21_000, 2000, "They offered one last spring.")];
        assert_eq!(left(&long, &theirs), "Yes. Ask them about delivery too.");
        // Cut into two on one side only.
        let halves = [said(10_000, 1900, "I will send the drawings"), said(11_950, 2000, "over on Thursday afternoon.")];
        assert_eq!(left(&said(10_100, 4000, "I will send the drawings over on Thursday afternoon."), &halves), "");
    }

    #[test]
    fn the_users_own_words_stay() {
        let other = said(10_000, 4000, "I will send the drawings over on Thursday afternoon.");
        // Said back once the other is done.
        let back = said(15_500, 2500, "You will send the drawings over on Thursday. Great.");
        assert_eq!(left(&back, &[other.clone()]), back.text);
        // Said back so soon that the two nearly touch.
        let ask = said(10_000, 3000, "Can you send the new drawings by Thursday afternoon?");
        let soon = said(13_400, 2300, "By Thursday afternoon, yes, I can do that.");
        assert_eq!(left(&soon, &[ask]), soon.text);
        // Said over the other, sharing small words.
        let over = said(11_000, 2000, "Could you send me the paint list too?");
        assert_eq!(left(&over, &[other.clone()]), over.text);
        assert_eq!(left(&said(12_000, 400, "Yes."), &[other]), "Yes.");
        assert_eq!(left(&said(1, 1, "Alone."), &[]), "Alone.");
    }

    #[test]
    fn a_voice_is_named_by_saying_so() {
        for (text, v, name) in [
            ("Voice 2 is Martina.", 2, "Martina"),
            ("Okay, voice two is Martina.", 2, "Martina"),
            ("Speaker one is Jean-Paul O'Neil.", 1, "Jean-Paul O'Neil"),
            ("Name voice three Bill.", 3, "Bill"),
            ("Voice to is Bill", 2, "Bill"),
        ] {
            assert_eq!(naming(text), Some((v, name.to_string())), "{text}");
            assert!(may_name(text.split(" is").next().unwrap()), "{text}");
        }
        for text in ["Voice 2 is too loud.", "Voice mail is full.", "Her voice is Martina's.", "Two is Martina.", "Voice 2."] {
            assert_eq!(naming(text), None, "{text}");
        }
        assert!(!may_name("voice mail") && !may_name("open the voice"));
    }
}
