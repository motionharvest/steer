//! The user's words in the panel below the pill, and the requests made of them.
//!
//! While the user talks nothing here moves. The words appear dim as they are heard,
//! below the trace, and those a request was made of turn bright. Once a sentence
//! is over and the user is quiet, all the bright words travel at the same moment,
//! each in a straight line to its place in the request's own line above, and each
//! leaves a ghost of itself behind. If the user goes on talking, words already on
//! their way arrive, and nothing new sets off until the user is quiet again; then
//! all that waited goes together. One line under all the requests runs down until
//! they start. Then their rings turn, and the words that were not used fade away.
//!
//! The request stays where it landed. When the trace has found a place for it,
//! which takes a few seconds, its line goes there and is the trace's from then on
//! ([`Words::handed`]).
//!
//! It is told of everything by the session's events ([`Words::event`]).
//! [`Words::step`] decides what may move, and [`Words::draw`] draws it.

use crate::events::{Event, Task};
use crate::panel::color::{LINE_STRONG, MUTED, OK, TEXT};
use crate::panel::{fade, sans};
use crate::tree::{self, COLUMN, DIM, LINE, PAD, RING, RING_GAP};
use crate::voice;
use eframe::egui::{self, vec2, Color32, Pos2, Rect, Stroke, Vec2};
use std::collections::HashSet;

/// Quiet for this long after a finished sentence, words may move.
const PAUSE: f64 = 0.65;
/// How long a word travels.
const FLY: f64 = 0.68;
/// How long a word that was taken back stays, struck through.
const STRUCK: f64 = 0.75;
/// The unused words' fade.
const FADE: f64 = 0.42;
/// A request is shown whole for at least this long before it starts.
const SHOWN: f64 = 0.6;
/// A request that ended keeps its own line this long, if the trace has no place for it.
const UNPLACED: f64 = 8.0;
/// Talk that no request came of goes after this long, or after the longer time
/// while a reading of it is still out.
const TALK: f64 = 4.0;
const TALK_READ: f64 = 9.0;
/// A sound at the microphone counts as the user going on for this long after
/// the last word heard. Later it is a noise, since words would have come.
const VOICE_FOR: f64 = 3.0;
/// The quiet time, until the session has told it.
const QUIET: f64 = 5.0;

/// The words are the trace's size and colours: dim, and bright for what matters.
const SIZE: f32 = 11.0;
const SPACE: f32 = 3.0;
/// Where a request's words start, as they do in the trace, and how wide they go.
const START: f32 = RING + RING_GAP;
const WIDE: f32 = COLUMN - START;
/// How many lines of what was said are shown.
const LINES: usize = 4;
/// How far back the words of a request are looked for.
const BACK: usize = 200;

/// Words that say little by themselves: they go along with their neighbours.
const SMALL: &[&str] = &[
    "a", "an", "the", "to", "of", "for", "on", "in", "at", "it", "is", "and", "or", "my", "your", "me", "i", "you", "that", "this", "with", "from", "be", "do", "up", "out", "by", "as", "so", "its", "can",
];

/// One word the user said.
#[derive(Clone, Debug, PartialEq)]
struct Said {
    text: String,
    norm: String,
    /// It belongs to a request and has not moved yet.
    marked: bool,
    /// It moved to a request; its ghost is left.
    ghost: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// Not moved yet.
    Held,
    /// Sets off at this time, from there once it has.
    Flying(f64, Option<Pos2>),
    Set,
}

/// One word of a request.
#[derive(Clone, Debug)]
struct Word {
    text: String,
    norm: String,
    /// Which of the user's words it is, and whether it was one at all: the
    /// others Steer added.
    from: Option<usize>,
    said: bool,
    place: Place,
    /// It was taken back, and goes at this time.
    out: Option<f64>,
    /// Where it was last drawn, from which it glides when the words before it change.
    at: Option<Pos2>,
}

/// A request with a line of its own, until the trace has a place for it.
#[derive(Clone, Debug)]
struct Card {
    id: String,
    /// The request as it now stands, and since when.
    want: String,
    changed: f64,
    /// Its words as drawn; none before the first of them moved.
    words: Vec<Word>,
    /// How many utterances there were when its words were last taken up.
    seen: usize,
    /// It may start, so it may leave.
    ready: bool,
    /// It is no longer to be done.
    dropped: bool,
    /// What the list says of it, and when it started.
    status: String,
    started: Option<f64>,
    /// Where its words start, from the panel's top left.
    spot: Vec2,
}

pub struct Words {
    /// Each utterance's id, how many words it has, and whether it is finished.
    utterances: Vec<(String, usize, bool)>,
    said: Vec<Said>,
    cards: Vec<Card>,
    known: HashSet<String>,
    /// The requests the trace has just taken over, and where their lines were.
    handed: Vec<(u32, Vec2)>,
    folded: bool,
    /// The readings that are still out, by number.
    reading: HashSet<String>,
    /// When a word was last heard, and when the user was last heard at all.
    heard: f64,
    voiced: f64,
    quiet_time: f64,
    open: bool,
    closing: Option<f64>,
    /// When words last set off.
    off: f64,
    /// Since when all is in place, and since when the line runs down.
    settled: Option<f64>,
    drain: Option<f64>,
    /// Where each of the user's words was last drawn.
    spots: Vec<Pos2>,
    /// The words of each request and of what was said, laid out.
    laid: Vec<Vec<(Vec2, f32)>>,
    lines: Vec<(f32, usize)>,
    /// The heights of the requests and of what was said, as they are drawn.
    height: f32,
    low: f32,
    gliding: bool,
    /// Something came since it was last drawn.
    changed: bool,
}

impl Default for Words {
    fn default() -> Self {
        Words {
            utterances: vec![],
            said: vec![],
            cards: vec![],
            known: HashSet::new(),
            handed: vec![],
            folded: false,
            reading: HashSet::new(),
            heard: f64::MIN,
            voiced: f64::MIN,
            quiet_time: QUIET,
            open: false,
            closing: None,
            off: f64::MIN,
            settled: None,
            drain: None,
            spots: vec![],
            laid: vec![],
            lines: vec![],
            height: 0.0,
            low: 0.0,
            gliding: false,
            changed: false,
        }
    }
}

fn norm(word: &str) -> String {
    voice::words(word).join(" ")
}

/// The same word, give or take a common ending.
fn same(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    !short.is_empty() && (short == long || short.len() >= 3 && long.strip_prefix(short).is_some_and(|end| matches!(end, "s" | "es" | "d" | "ed" | "ing")))
}

/// Which of the words said each word of a request is. The longest phrase the two
/// share is taken first, the later one of two alike, and then the next, until no
/// shared phrase is left that says something by itself.
fn sources(request: &[String], said: &[Said]) -> Vec<Option<usize>> {
    let mut from = vec![None; request.len()];
    let first = said.len().saturating_sub(BACK);
    let mut used = vec![false; said.len()];
    loop {
        let mut best = (0, 0, 0, 0);
        for i in 0..request.len() {
            for j in first..said.len() {
                let len = (0..).take_while(|k| i + k < request.len() && j + k < said.len() && from[i + k].is_none() && !used[j + k] && same(&request[i + k], &said[j + k].norm)).count();
                let telling = (i..i + len).filter(|k| !SMALL.contains(&request[*k].as_str())).count();
                if telling > 0 && (telling * 10 + len, j) > (best.0, best.2) {
                    best = (telling * 10 + len, i, j, len);
                }
            }
        }
        let (score, i, j, len) = best;
        if score == 0 {
            return from;
        }
        for k in 0..len {
            from[i + k] = Some(j + k);
            used[j + k] = true;
        }
    }
}

/// The words of a request as it now stands, joined with those already drawn:
/// what both have stays where it is, and what is gone is taken out.
fn join(old: &[Word], want: &str, said: &[Said]) -> Vec<Word> {
    let texts: Vec<&str> = want.split_whitespace().collect();
    let norms: Vec<String> = texts.iter().map(|w| norm(w)).collect();
    let from = sources(&norms, said);
    // The longest common subsequence of the two.
    let mut common = vec![vec![0usize; texts.len() + 1]; old.len() + 1];
    let equal = |i: usize, j: usize| old[i].out.is_none() && old[i].norm == norms[j];
    for i in (0..old.len()).rev() {
        for j in (0..texts.len()).rev() {
            common[i][j] = if equal(i, j) { common[i + 1][j + 1] + 1 } else { common[i + 1][j].max(common[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut all) = (0, 0, vec![]);
    while i < old.len() || j < texts.len() {
        if i < old.len() && j < texts.len() && equal(i, j) {
            all.push(Word { text: texts[j].into(), ..old[i].clone() });
            (i, j) = (i + 1, j + 1);
        } else if i < old.len() && (j == texts.len() || common[i + 1][j] >= common[i][j + 1]) {
            all.push(Word { out: old[i].out.or(Some(f64::MAX)), ..old[i].clone() });
            i += 1;
        } else {
            let from = from[j].filter(|f| !said[*f].ghost);
            all.push(Word { text: texts[j].into(), norm: norms[j].clone(), from, said: from.is_some(), place: Place::Held, out: None, at: None });
            j += 1;
        }
    }
    all
}

/// The request with what was added to it.
fn whole(t: &Task) -> String {
    let mut all = t.text.trim().to_string();
    for more in t.instructions.iter().map(|m| m.trim()).filter(|m| !m.is_empty()) {
        all.push_str(" · ");
        all.push_str(more);
    }
    all
}

impl Words {
    pub fn event(&mut self, e: &Event, now: f64) {
        self.changed = true;
        match e {
            Event::Heard { id, text, r#final, quiet_ms } => {
                if let Some(ms) = quiet_ms {
                    self.quiet_time = *ms as f64 / 1000.0;
                }
                self.hear(id, text, *r#final, now);
            }
            Event::Flag { id } => drop(self.reading.insert(id.to_string())),
            Event::Command { id, .. } => drop(self.reading.remove(id)),
            Event::Talk { id, unfinished } if !unfinished => drop(self.reading.remove(&id.to_string())),
            Event::List { tasks, .. } => self.list(tasks, now),
            Event::Ready { tasks } => {
                for c in self.cards.iter_mut().filter(|c| tasks.iter().any(|t| t.to_string() == c.id)) {
                    c.ready = true;
                }
            }
            _ => {}
        }
    }

    fn hear(&mut self, id: &str, text: &str, fin: bool, now: f64) {
        let known = self.utterances.iter().position(|u| u.0 == id);
        if known.is_none() && text.trim().is_empty() {
            return;
        }
        if known.is_none() && (self.closing.is_some() || !self.open) {
            self.clear();
        }
        self.open = true;
        (self.heard, self.voiced) = (now, now);
        let at = known.unwrap_or_else(|| {
            self.utterances.push((id.into(), 0, fin));
            self.utterances.len() - 1
        });
        let start: usize = self.utterances[..at].iter().map(|u| u.1).sum();
        let old = self.utterances[at].1;
        let new: Vec<Said> = text
            .split_whitespace()
            .enumerate()
            .map(|(i, w)| {
                let ghost = i < old && self.said[start + i].ghost && self.said[start + i].text == w;
                Said { text: w.into(), norm: norm(w), marked: false, ghost }
            })
            .collect();
        (self.utterances[at].1, self.utterances[at].2) = (new.len(), fin);
        self.said.splice(start..start + old, new);
        self.mark();
    }

    fn list(&mut self, tasks: &[Task], now: f64) {
        for t in tasks {
            let want = whole(t);
            let gone = t.status == "skipped" || t.status == "stopped";
            if let Some(c) = self.cards.iter_mut().find(|c| c.id == t.id) {
                if c.want != want {
                    (c.want, c.changed) = (want, now);
                }
                c.dropped = gone;
                c.ready |= t.status != "waiting";
                c.status = t.status.clone();
            } else if self.known.insert(t.id.clone()) && !gone && t.status != "done" && !self.said.is_empty() && self.closing.is_none() {
                // One that none of these words made is only counted.
                let norms: Vec<String> = want.split_whitespace().map(norm).collect();
                if sources(&norms, &self.said).iter().any(|f| f.is_some()) {
                    self.open = true;
                    self.cards.push(Card { id: t.id.clone(), want, changed: now, words: vec![], seen: 0, ready: t.status != "waiting", dropped: false, status: t.status.clone(), started: None, spot: Vec2::ZERO });
                }
            }
        }
        for c in self.cards.iter_mut().filter(|c| !tasks.iter().any(|t| t.id == c.id)) {
            c.dropped = c.started.is_none();
            c.status = "done".into();
        }
        self.mark();
    }

    /// Brightens what belongs to a request and has not moved.
    fn mark(&mut self) {
        let marks: Vec<usize> = self
            .cards
            .iter()
            .filter(|c| !c.dropped)
            .flat_map(|c| join(&c.words, &c.want, &self.said))
            .filter(|w| w.place == Place::Held)
            .filter_map(|w| w.from)
            .collect();
        for (i, s) in self.said.iter_mut().enumerate() {
            s.marked = !s.ghost && marks.contains(&i);
        }
    }

    fn clear(&mut self) {
        self.utterances.clear();
        self.said.clear();
        self.spots.clear();
        // What has started stays, and no longer knows which words it was made of.
        self.cards.retain(|c| c.started.is_some());
        self.cards.iter_mut().flat_map(|c| &mut c.words).for_each(|w| w.from = None);
        self.open = false;
        self.closing = None;
        (self.settled, self.drain) = (None, None);
    }

    /// The last sentence is over, and nothing was heard since for the pause.
    fn quiet(&self, now: f64) -> bool {
        let over = self.utterances.last().is_none_or(|u| u.2) || now - self.heard > 2.5;
        over && now - self.voiced > PAUSE
    }

    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// Whether the user talks, so that nothing new may move.
    pub fn talking(&self, now: f64) -> bool {
        !self.quiet(now)
    }

    /// Whether this task has not started, and still has its own line.
    pub fn held_back(&self, id: &str) -> bool {
        self.cards.iter().any(|c| c.id == id && !c.dropped && c.started.is_none())
    }

    /// The tasks that have a line of their own.
    pub fn own(&self) -> HashSet<u32> {
        self.cards.iter().filter_map(|c| c.id.parse().ok()).collect()
    }

    /// The tasks the trace has just taken over, and where their words were.
    pub fn handed(&mut self) -> Vec<(u32, Vec2)> {
        std::mem::take(&mut self.handed)
    }

    /// Moves on what is under way, and starts what may start: only here, and
    /// only in quiet, does anything new begin to move. `voice` is whether the
    /// microphone hears the user just now, `placed` the tasks the trace has a
    /// place for, and `folded` whether the trace is hidden.
    pub fn step(&mut self, now: f64, voice: bool, placed: &HashSet<u32>, folded: bool) {
        self.folded = folded;
        if voice && now - self.heard < VOICE_FOR {
            self.voiced = now;
        }
        for c in &mut self.cards {
            for w in &mut c.words {
                if matches!(w.place, Place::Flying(t, _) if now >= t + FLY) {
                    w.place = Place::Set;
                }
            }
            c.words.retain(|w| w.out.is_none_or(|t| now < t));
        }
        let quiet = self.quiet(now);
        if self.closing.is_some_and(|t| now >= t + FADE) {
            // Words no request came of are kept unseen, for one that comes late.
            if self.said.iter().any(|s| s.ghost) {
                self.clear();
            } else {
                (self.open, self.closing) = (false, None);
            }
        }
        if !quiet {
            (self.settled, self.drain) = (None, None);
            return;
        }
        self.cards.retain(|c| !c.dropped);
        if !self.open {
            // Each line goes to its place in the trace. A hidden trace needs none.
            let still = |c: &Card| c.words.iter().all(|w| w.place == Place::Set && w.out.is_none());
            let (go, stay): (Vec<Card>, Vec<Card>) = std::mem::take(&mut self.cards).into_iter().partition(|c| {
                let ended = c.status != "working" && c.status != "waiting" && c.status != "held";
                c.started.is_some_and(|t| folded || ended && now > t + UNPLACED) || still(c) && c.id.parse().is_ok_and(|id| placed.contains(&id))
            });
            self.cards = stay;
            if !go.is_empty() {
                self.handed.extend(go.iter().filter_map(|c| Some((c.id.parse().ok()?, c.spot))));
                // The tree grows by as much at the same moment.
                self.height = f32::NAN;
            }
        }
        if self.closing.is_some() {
            return;
        }
        let count = self.utterances.len();
        for c in &mut self.cards {
            let drawn: Vec<&str> = c.words.iter().filter(|w| w.out.is_none()).map(|w| w.text.as_str()).collect();
            if now - c.changed < 0.3 || drawn.join(" ") == c.want.split_whitespace().collect::<Vec<_>>().join(" ") {
                continue;
            }
            // Struck through when the user took it back; Steer's own rewording only replaces it.
            let until = if count > c.seen { now + STRUCK } else { now };
            c.words = join(&c.words, &c.want, &self.said);
            c.words.iter_mut().filter(|w| w.out == Some(f64::MAX)).for_each(|w| w.out = Some(until));
            c.words.retain(|w| w.out.is_none_or(|t| now < t));
            c.seen = count;
        }
        let mut any = false;
        for w in self.cards.iter_mut().flat_map(|c| &mut c.words).filter(|w| w.place == Place::Held) {
            w.place = Place::Flying(now, None);
            any = true;
        }
        if any {
            // The line runs on: only the user's own words start it over.
            self.off = now;
            self.settled = None;
            return;
        }
        if self.cards.iter().flat_map(|c| &c.words).any(|w| w.place != Place::Set || w.out.is_some()) {
            return;
        }
        if !self.open {
            return;
        }
        if self.cards.iter().all(|c| c.started.is_some()) {
            let still = now - self.heard;
            if still > if self.reading.is_empty() { TALK } else { TALK_READ } {
                self.reading.clear();
                self.closing = Some(now);
            }
            return;
        }
        let settled = *self.settled.get_or_insert(now);
        self.drain.get_or_insert(now);
        if now < settled + SHOWN || !self.cards.iter().any(|c| c.ready && c.started.is_none()) {
            return;
        }
        for c in self.cards.iter_mut().filter(|c| c.ready && c.started.is_none()) {
            c.started = Some(now);
        }
        if self.cards.iter().all(|c| c.started.is_some()) {
            self.drain = None;
            self.closing = Some(now);
        }
    }

    /// How much of the countdown is left, once it runs.
    fn left(&self, now: f64) -> f32 {
        let end = self.heard + self.quiet_time;
        self.drain.filter(|from| end > *from).map_or(0.0, |from| ((end - now) / (end - from)).clamp(0.0, 1.0) as f32)
    }

    /// Whether anything is on its way, so frames are needed.
    pub fn moving(&self, now: f64) -> bool {
        self.closing.is_some()
            || self.gliding
            || self.drain.is_some() && self.left(now) > 0.0
            || now < self.off + 0.8
            || self.cards.iter().flat_map(|c| &c.words).any(|w| w.place != Place::Set || w.out.is_some())
    }

    /// Whether a ring turns.
    pub fn turning(&self) -> bool {
        self.cards.iter().any(|c| c.started.is_some() && c.status == "working")
    }

    /// Whether all that is here goes with the unused words, as `tree` is hidden or empty.
    fn alone(&self, tree: bool) -> bool {
        !tree && (self.cards.is_empty() || self.folded)
    }

    /// How much of the panel shows, when it holds nothing but this.
    pub fn shown(&self, tree: bool, now: f64) -> f32 {
        if self.alone(tree) { self.unused(now) } else { 1.0 }
    }

    fn unused(&self, now: f64) -> f32 {
        self.closing.map_or(1.0, |t| 1.0 - ((now - t) / FADE).clamp(0.0, 1.0) as f32)
    }

    /// Lays it all out, and returns how high it is. `tree` is whether the
    /// trace shows above it.
    pub fn measure(&mut self, ui: &egui::Ui, tree: bool, dt: f32) -> f32 {
        let wide = |text: &str| ui.painter().layout_no_wrap(text.to_string(), sans(SIZE), Color32::PLACEHOLDER).size().x;
        let flow = |words: &mut dyn Iterator<Item = &str>, most: f32| {
            let (mut x, mut row, mut out) = (0.0, 0, vec![]);
            for w in words {
                let w = wide(w);
                if x > 0.0 && x + w > most {
                    (x, row) = (0.0, row + 1);
                }
                out.push((x, row, w));
                x += w + SPACE;
            }
            (out, row + 1)
        };
        self.lines = flow(&mut self.said.iter().map(|s| s.text.as_str()), COLUMN).0.into_iter().map(|(x, row, _)| (x, row)).collect();
        let mut y = if tree { 0.0 } else { PAD.y - 2.0 };
        self.laid.clear();
        for c in &self.cards {
            if c.words.is_empty() {
                self.laid.push(vec![]);
                continue;
            }
            let (at, rows) = flow(&mut c.words.iter().map(|w| w.text.as_str()), WIDE);
            self.laid.push(at.into_iter().map(|(x, row, w)| (vec2(PAD.x + START + x, y + 2.0 + row as f32 * LINE), w)).collect());
            y += 2.0 + rows as f32 * LINE;
        }
        let cards = if self.laid.iter().all(|l| l.is_empty()) { 0.0 } else { y + PAD.y };
        let rows = self.lines.last().map_or(0, |l| l.1 + 1).min(LINES);
        let low = if self.open && rows > 0 { rows as f32 * LINE + 2.0 * PAD.y } else { 0.0 };
        let ease = 1.0 - (-dt * 14.0).exp();
        let near = |from: f32, to: f32| if (to - from).abs() < 0.5 { to } else { from + (to - from) * ease };
        // What was said makes room at once, since nothing moves while the user talks.
        let hidden = self.alone(tree) && !self.open;
        self.height = if self.height.is_nan() || hidden { cards } else { near(self.height, cards) };
        self.low = if low > self.low || hidden { low } else { near(self.low, low) };
        self.gliding = self.height != cards || self.low != low;
        if cards + low + self.height + self.low == 0.0 { 0.0 } else { (self.height + self.low).round() }
    }

    /// Draws it in the panel, from `top` down. `spin` is how far round the rings are.
    pub fn draw(&mut self, ui: &egui::Ui, panel: Rect, top: f32, spin: f32, now: f64, dt: f32) {
        let painter = &ui.painter().with_clip_rect(panel);
        let text = |text: &str| painter.layout_no_wrap(text.to_string(), sans(SIZE), Color32::PLACEHOLDER);
        let ease = 1.0 - (-dt * 14.0).exp();
        let alpha = self.unused(now);
        let left = panel.left();
        let middle = (top + self.height).round();

        // What was said: its last lines.
        self.spots.clear();
        let skipped = self.lines.last().map_or(0, |l| l.1 + 1).saturating_sub(LINES);
        for (s, (x, row)) in self.said.iter().zip(&self.lines).filter(|_| self.open) {
            let line = *row as f32 - skipped as f32;
            let at = Pos2::new(left + PAD.x + x, middle + PAD.y + line.max(-0.5) * LINE);
            self.spots.push(at);
            if *row < skipped {
                continue;
            }
            // The top line says that there is more above it.
            let more = if skipped > 0 && *row == skipped { 0.45 } else { 1.0 };
            let color = if s.ghost { fade(DIM, 0.45) } else if s.marked { TEXT } else { DIM };
            painter.galley(at, text(&s.text), fade(color, alpha * more));
        }
        if self.open && middle > panel.top() + 1.0 {
            painter.hline((left + 1.0)..=(panel.right() - 1.0), middle + 0.5, Stroke::new(1.0, fade(LINE_STRONG, 0.7 * alpha)));
        }
        let still = self.left(now);
        if still > 0.0 && self.closing.is_none() {
            painter.hline((left + 1.0)..=(left + 1.0 + (panel.width() - 2.0) * still), middle, Stroke::new(2.0, MUTED));
        }

        let block = Pos2::new(left, top);
        let clip = painter.with_clip_rect(Rect::from_min_max(block, Pos2::new(panel.right(), middle)));
        for (c, laid) in self.cards.iter_mut().zip(&self.laid) {
            let Some(first) = laid.first() else { continue };
            // With the trace hidden the requests go with the words.
            let alpha = if self.folded { alpha } else { 1.0 };
            c.spot = block + first.0 - panel.min;
            let ring = block + first.0 + vec2(-RING_GAP - RING / 2.0, 8.0);
            match c.status.as_str() {
                "working" if c.started.is_some() => tree::ring(&clip, ring, spin, alpha),
                "done" => tree::check(&clip, ring, fade(OK, alpha)),
                _ => {}
            }
            for (w, (to, width)) in c.words.iter_mut().zip(laid) {
                let to = to.to_pos2();
                let on = block.to_vec2();
                let color = fade(if w.said { TEXT } else { DIM }, alpha);
                match w.place {
                    Place::Held => {}
                    Place::Flying(t, start) => {
                        let p = ((now - t) / FLY).clamp(0.0, 1.0);
                        match w.from {
                            Some(f) => {
                                let start = start.unwrap_or_else(|| self.spots.get(f).copied().unwrap_or(to + on));
                                w.place = Place::Flying(t, Some(start));
                                if let Some(s) = self.said.get_mut(f) {
                                    (s.ghost, s.marked) = (true, false);
                                }
                                // Exponential: off fast, and softly into place.
                                let p = if p >= 1.0 { 1.0 } else { 1.0 - 2f64.powf(-10.0 * p) };
                                painter.galley(start.lerp(to + on, p as f32), text(&w.text), color);
                            }
                            None => drop(clip.galley(to + on, text(&w.text), fade(color, (p * 3.0) as f32))),
                        }
                        w.at = Some(to);
                    }
                    Place::Set => {
                        let from = w.at.unwrap_or(to);
                        let mut here = from.lerp(to, ease);
                        if here.distance(to) < 0.5 {
                            here = to;
                        } else {
                            self.gliding = true;
                        }
                        w.at = Some(here);
                        let here = here + on;
                        clip.galley(here, text(&w.text), if w.out.is_some() { fade(color, 0.45) } else { color });
                        if w.out.is_some() {
                            clip.hline(here.x..=(here.x + width), here.y + LINE * 0.52, Stroke::new(1.2, fade(color, 0.6)));
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Run(Words, f64, HashSet<u32>);

    impl Run {
        fn new() -> Run {
            Run(Words::default(), 100.0, HashSet::new())
        }
        fn tell(&mut self, e: serde_json::Value) {
            self.0.event(&serde_json::from_value(e).unwrap(), self.1);
        }
        fn hear(&mut self, id: &str, text: &str, fin: bool) {
            self.tell(json!({ "type": "heard", "id": id, "text": text, "final": fin, "quiet_ms": 5000 }));
        }
        fn list(&mut self, tasks: &[(u32, &str, &str)]) {
            let tasks: Vec<_> = tasks.iter().map(|t| json!({ "id": t.0, "text": t.1, "status": t.2, "instructions": [] })).collect();
            self.tell(json!({ "type": "list", "tasks": tasks, "current": null }));
        }
        /// Time passes, a frame at a time. A word that sets off leaves its ghost as when drawn.
        fn wait(&mut self, seconds: f64, voice: bool) {
            for _ in 0..(seconds * 60.0).round() as usize {
                self.1 += 1.0 / 60.0;
                let now = self.1;
                self.0.step(now, voice, &self.2, false);
                let gone: Vec<usize> = self.0.cards.iter().flat_map(|c| &c.words).filter(|w| matches!(w.place, Place::Flying(t, _) if now >= t)).filter_map(|w| w.from).collect();
                for f in gone {
                    (self.0.said[f].ghost, self.0.said[f].marked) = (true, false);
                }
            }
        }
        fn bright(&self) -> String {
            self.0.said.iter().filter(|s| s.marked).map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ")
        }
        fn moved(&self) -> String {
            self.0.cards.iter().flat_map(|c| &c.words).filter(|w| w.place != Place::Held && w.out.is_none()).map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
        }
    }

    #[test]
    fn words_are_only_marked_while_the_user_talks_and_move_after_a_pause() {
        let mut r = Run::new();
        r.hear("u1", "She still needs the budget sheet so send that to Dana", false);
        r.list(&[(1, "Send the budget sheet to Dana", "waiting")]);
        r.wait(2.0, true);
        assert_eq!((r.bright().as_str(), r.moved().as_str()), ("the budget sheet send to Dana", ""));
        r.hear("u1", "She still needs the budget sheet so send that to Dana today.", true);
        r.wait(0.5, false);
        assert_eq!(r.moved(), "", "the pause is not over");
        r.wait(3.0, false);
        assert_eq!((r.bright().as_str(), r.moved().as_str()), ("", "Send the budget sheet to Dana"));
    }

    #[test]
    fn what_is_known_sets_off_together_and_nothing_new_once_the_user_talks_again() {
        let mut r = Run::new();
        r.hear("u1", "email the invoice um to Priya", true);
        r.list(&[(1, "Email the invoice to Priya", "waiting")]);
        r.wait(PAUSE + 0.1, false);
        assert_eq!(r.moved(), "Email the invoice to Priya");
        r.hear("u2", "oh and book a haircut", false);
        r.list(&[(1, "Email the invoice to Priya before lunch", "waiting"), (2, "Book a haircut", "waiting")]);
        r.wait(2.0, true);
        assert!(r.0.cards[0].words.iter().all(|w| w.place == Place::Set), "what was under way arrives");
        assert_eq!((r.moved().as_str(), r.bright().as_str()), ("Email the invoice to Priya", "book a haircut"), "the rest waits");
        r.hear("u2", "oh and book a haircut, the invoice before lunch", true);
        r.wait(PAUSE + 0.1, false);
        let mut off: Vec<f64> = r.0.cards.iter().flat_map(|c| &c.words).filter_map(|w| if let Place::Flying(t, _) = w.place { Some(t) } else { None }).collect();
        assert_eq!(off.len(), 5);
        off.dedup();
        assert_eq!(off.len(), 1, "both requests' words set off at the same moment");
    }

    #[test]
    fn a_word_taken_back_is_struck_and_replaced_and_a_rewording_is_not() {
        let mut r = Run::new();
        r.hear("u1", "book a table on Friday", true);
        r.list(&[(1, "Book a table Friday", "waiting")]);
        r.wait(2.5, false);
        r.list(&[(1, "Book a table on Friday", "waiting")]);
        let left = r.0.left(r.1);
        r.wait(0.4, false);
        assert!(r.0.cards[0].words.iter().all(|w| w.out.is_none()));
        assert!(left > 0.0 && (0.01..left).contains(&r.0.left(r.1)), "the line runs on over a rewording");
        r.hear("u2", "no wait make it Saturday", true);
        r.list(&[(1, "Book a table on Saturday", "waiting")]);
        r.wait(PAUSE + 0.1, false);
        let struck: Vec<_> = r.0.cards[0].words.iter().filter(|w| w.out.is_some()).map(|w| w.text.as_str()).collect();
        assert_eq!((struck, r.moved().as_str()), (vec!["Friday"], "Book a table on Saturday"));
        r.wait(1.0, false);
        assert_eq!(r.0.cards[0].words.len(), 5);
    }

    #[test]
    fn one_line_runs_down_and_a_started_request_stays_until_the_trace_has_a_place_for_it() {
        let mut r = Run::new();
        r.hear("u1", "move my appointment and find a recipe", true);
        r.list(&[(1, "Move my appointment", "waiting"), (2, "Find a recipe", "waiting")]);
        r.wait(3.0, false);
        assert!((0.1..0.9).contains(&r.0.left(r.1)));
        r.wait(2.5, false);
        assert_eq!((r.0.left(r.1), r.0.cards.len()), (0.0, 2), "they stay until they may start");
        assert!(r.0.held_back("1"));
        r.2.insert(1);
        r.tell(json!({ "type": "ready", "tasks": [1, 2], "why": "quiet", "quiet_ms": 5000 }));
        r.list(&[(1, "Move my appointment", "working"), (2, "Find a recipe", "working")]);
        r.wait(0.05, false);
        assert!(r.0.closing.is_some() && r.0.turning() && !r.0.held_back("1"));
        r.wait(FADE + 0.05, false);
        assert!(!r.0.open && r.0.said.is_empty(), "the unused words are gone");
        assert_eq!((r.0.handed().iter().map(|h| h.0).collect::<Vec<_>>(), r.0.own()), (vec![1], HashSet::from([2])), "the trace has a place for one");
        // More is said before it has one for the other.
        r.hear("u2", "and call the plumber", false);
        r.2.insert(2);
        r.wait(1.0, true);
        assert_eq!(r.0.own(), HashSet::from([2]), "nothing moves while the user talks");
        r.hear("u2", "and call the plumber", true);
        r.wait(TALK + 1.0, false);
        assert!(r.0.own().is_empty());
    }

    #[test]
    fn with_the_trace_hidden_a_started_request_goes_with_the_words() {
        let mut r = Run::new();
        r.hear("u1", "find a recipe", true);
        r.list(&[(2, "Find a recipe", "waiting")]);
        r.wait(2.0, false);
        r.list(&[(2, "Find a recipe", "working")]);
        r.wait(0.1, false);
        assert!(r.0.closing.is_some());
        for _ in 0..40 {
            r.1 += 1.0 / 60.0;
            r.0.step(r.1, false, &r.2, true);
        }
        assert!(!r.0.open && r.0.own().is_empty());
    }

    #[test]
    fn talk_goes_by_itself_and_a_late_request_brings_its_words_back() {
        let mut r = Run::new();
        r.hear("u1", "it would be good to know the price of a canoe", true);
        r.wait(TALK + 1.0, false);
        assert!(!r.0.open);
        r.list(&[(7, "Water the plants", "waiting")]);
        assert!(!r.0.open && !r.0.held_back("7"), "a request of other words is only counted");
        r.list(&[(7, "Water the plants", "waiting"), (8, "Look up the price of a canoe", "waiting")]);
        assert!(r.0.open);
        assert_eq!(r.bright(), "the price of a canoe");
        r.list(&[(7, "Water the plants", "waiting"), (8, "Look up the price of a canoe", "skipped")]);
        r.wait(1.0, false);
        assert!(r.0.cards.is_empty(), "a request taken back leaves");
    }

    #[test]
    fn numbers_and_endings_are_the_same_words() {
        let said: Vec<Said> = "remind me at 3 about the photos".split(' ').map(|w| Said { text: w.into(), norm: norm(w), marked: false, ghost: false }).collect();
        let want: Vec<String> = "Remind me about the photo at three".split(' ').map(norm).collect();
        assert_eq!(sources(&want, &said), [Some(0), Some(1), Some(4), Some(5), Some(6), Some(2), Some(3)]);
    }
}
