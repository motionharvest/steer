//! Draws the trace: the requests under their topics, in the panel below the pill.
//! `trace_box.rs` keeps the window it is drawn in and says where in it the panel
//! goes, and `words.rs` draws what the user is saying below the trace.
//!
//! Each `trace` event brings the whole tree (see `trace.rs`). A ring turns beside
//! a task while it is worked on. One that waits has none, and its words stand
//! where they will with it. What is new or changed lights up for a moment. A
//! request that is done has a green check in place of its ring, and below its
//! words, or below what it found, a green button that says "Done"; it stays
//! until that is clicked. What is gone fades out and then closes up, so the rest
//! moves up into its place. What is frozen is grey, with two small bars in place of its ring.
//!
//! From the moment a task is worked on it has a line below its
//! words that says what its agent is doing now, with a soft light that goes
//! across its letters. It goes at once when the work stops.
//!
//! While the user talks nothing in it moves: a change waits until they are quiet,
//! and the light stands still.
//!
//! A tree taller than the screen has room for goes on in more columns, and only
//! when those fill the width of the screen does the wheel scroll it.
//!
//! A right click on an item opens a menu for it and everything under it, which
//! is lit while the menu is open.

use crate::doing::STARTING;
use crate::events::{Model, Said, TraceItem};
use crate::panel::color::{ACCENT, LINE_STRONG, MUTED, OK, TEXT};
use crate::panel::{bold, ease_out, fade, menu, menu_size, sans};
use crate::trace::{Act, FOUND};
use eframe::egui::{self, text::LayoutJob, Color32, CornerRadius, Galley, Pos2, Rect, Response, Sense, Stroke, TextFormat, Vec2};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::f32::consts::TAU;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The panel with one column, which is as wide as the pill.
pub const WIDTH: f32 = 2.0 * crate::panel::HALF.x;
/// The words of one column, and the space between two.
pub const COLUMN: f32 = WIDTH - 2.0 * PAD.x;
const BETWEEN: f32 = 20.0;
/// From the box's edge to its words, border included.
pub const PAD: Vec2 = Vec2::new(11.0, 9.0);
pub const LINE: f32 = 15.0;
/// An item below a task or a detail starts this far right of it.
pub const INDENT: f32 = 13.0;
/// The ring of a task that is worked on, and the space after it. A task's words
/// leave room for it from the start, so nothing shifts when work begins.
pub const RING: f32 = 7.0;
pub const RING_GAP: f32 = 5.0;
/// The line below a request that is done, and its button, which says so and
/// clears it when clicked.
const REVIEW: f32 = 32.0 + APART;
/// The room above the words of an item below another, and above what a task
/// found, which stands apart from the task.
const ABOVE: f32 = 2.0;
const APART: f32 = 8.0;
/// How far what a task found is set in from where it would stand.
const SET_IN: f32 = LINE / 2.0;
const DONE: &str = "Done";
const BUTTON: Vec2 = Vec2::new(46.0, 18.0);
/// One turn of the ring of a task being worked on.
const TURN: Duration = Duration::from_millis(800);
/// Finished words and labels.
pub const DIM: Color32 = Color32::from_rgb(0x8a, 0x90, 0xa0);

const SLIDE: Duration = Duration::from_millis(180);
const SETTLE: Duration = Duration::from_millis(350);
const TINT: Duration = Duration::from_millis(350);
const LIT: Duration = Duration::from_millis(900);
/// A request's way from its own line to its place in the tree.
const GLIDE: Duration = Duration::from_millis(680);
const FADE: Duration = Duration::from_millis(260);
const CLOSE: Duration = Duration::from_millis(260);
/// The box fading out, and in again, when its number of columns changes.
const LEAVE: Duration = Duration::from_millis(90);
const COME: Duration = Duration::from_millis(140);
/// How long the menu stays after the pointer has left it.
const MENU_FOR: Duration = Duration::from_secs(4);

/// What an agent is doing is said from the start of its work, and the
/// words stay for at least so long.
const SAYS: Duration = Duration::from_secs(4);
/// New words come up in this time.
const FRESH: Duration = Duration::from_millis(220);
/// The height of the line, its colour, and the light: its colour, how long it
/// takes to come round, and half its width.
const STATUS: f32 = 15.0;
const FAINT: Color32 = Color32::from_rgb(0x78, 0x7e, 0x8e);
const SHINE: Color32 = Color32::from_rgb(0xd2, 0xd7, 0xe2);
const ROUND: f32 = 2.4;
const BAND: f32 = 34.0;

/// How far an animation begun at `from` is, 0 to 1.
fn part(from: Instant, now: Instant, over: Duration) -> f32 {
    (now.saturating_duration_since(from).as_secs_f32() / over.as_secs_f32()).min(1.0)
}

/// How far a state is on, 0 to 1, that last turned at `since`.
fn turned(since: Option<Instant>, on: bool, now: Instant) -> f32 {
    let p = since.map_or(0.0, |s| ease_out(part(s, now, TINT)));
    match (on, since) {
        (true, _) => p,
        (false, Some(_)) => 1.0 - p,
        (false, None) => 0.0,
    }
}

fn ease_both(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: Color32, b: Color32, p: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * p).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// The check mark of what is done.
pub fn check(painter: &egui::Painter, c: Pos2, color: Color32) {
    let line = [Vec2::new(-3.5, 0.5), Vec2::new(-1.0, 3.0), Vec2::new(3.8, -3.0)].map(|v| c + v);
    painter.line(line.to_vec(), Stroke::new(1.8, color));
}

/// The ring of a task being worked on: a pale one with a quarter of it bright,
/// which goes round.
pub fn ring(painter: &egui::Painter, c: Pos2, angle: f32, shown: f32) {
    let radius = RING / 2.0 - 0.75;
    painter.circle_stroke(c, radius, Stroke::new(1.5, fade(ACCENT, 0.25 * shown)));
    let arc = (0..=8).map(|i| c + radius * Vec2::angled(angle + TAU * (i as f32 / 32.0 - 0.375))).collect();
    painter.line(arc, Stroke::new(1.5, fade(ACCENT, shown)));
}

/// Where on the desktop the panel may be: how far to each side, up and down it
/// may reach, and the top left it takes when there is room.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Place {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
    pub at: Pos2,
}

/// Which side of the pill a panel at `rect` hangs from: 1 when the pill sits on
/// its top edge, -1 when on its bottom edge, and 0 when the screen's edge has
/// pushed the panel away from the pill.
pub fn joined(rect: Rect, place: Place) -> f32 {
    let under = place.at.y == place.top;
    match (under, (rect.top() - place.at.y).abs() < 1.0, (rect.bottom() - place.at.y).abs() < 1.0) {
        (true, true, _) => 1.0,
        (false, _, true) => -1.0,
        _ => 0.0,
    }
}

/// The panel's corners: square where the pill's own corner continues into it.
fn corners(rect: Rect, place: Place) -> CornerRadius {
    let r = crate::panel::HALF.y as u8;
    let (left, right) = ((rect.left() - place.at.x).abs() < 1.0, (rect.right() - place.at.x - WIDTH).abs() < 1.0);
    let of = |square: bool| if square { 0 } else { r };
    match joined(rect, place) {
        j if j > 0.0 => CornerRadius { nw: of(left), ne: of(right), sw: r, se: r },
        j if j < 0.0 => CornerRadius { nw: r, ne: r, sw: of(left), se: of(right) },
        _ => CornerRadius::same(r),
    }
}

/// How wide a box of so many columns is.
pub fn width(columns: usize) -> f32 {
    WIDTH + (columns.max(1) - 1) as f32 * (COLUMN + BETWEEN)
}

/// How many columns a box this wide has room for: one at least.
fn columns_in(wide: f32) -> usize {
    1 + ((wide - WIDTH) / (COLUMN + BETWEEN)).max(0.0) as usize
}

/// Whether an item's work is set aside: by the user, or by a restart.
fn still(i: &TraceItem) -> bool {
    i.frozen || i.paused
}

/// Whether an item offers Resume: it is set aside, or something below it is paused.
fn resumes(rows: &[Row], id: u32) -> bool {
    let me = rows.iter().find(|r| r.item.id == id);
    me.is_some_and(|r| still(&r.item)) || paused_in(rows, id)
}

/// What the menu on an item offers. What is done is cleared, and only what
/// is still to be done is stopped or removed.
fn choices(rows: &[Row], id: u32) -> Vec<(&'static str, Act)> {
    let Some(me) = rows.iter().find(|r| r.item.id == id) else { return vec![] };
    if me.item.review {
        return vec![("Clear", Act::Acknowledge)];
    }
    let mut out = vec![];
    if reviews_in(rows, id) {
        out.push(("Clear done", Act::Acknowledge));
    }
    if !me.item.done {
        out.push(if resumes(rows, id) { ("Resume", Act::Resume) } else { ("Stop", Act::Stop) });
        out.push(("Remove", Act::Remove));
    }
    if out.is_empty() { vec![("Remove", Act::Remove)] } else { out }
}

fn reviews_in(rows: &[Row], id: u32) -> bool {
    rows.iter().filter(|r| r.item.under == Some(id) && r.gone.is_none()).any(|r| r.item.review || reviews_in(rows, r.item.id))
}

fn paused_in(rows: &[Row], id: u32) -> bool {
    rows.iter().filter(|r| r.item.under == Some(id)).any(|r| r.item.paused || paused_in(rows, r.item.id))
}

/// One item and when it last came, changed, started or stopped being worked
/// on, was frozen or resumed, finished and went.
#[derive(Debug)]
struct Row {
    item: TraceItem,
    lit: Instant,
    worked: Option<Instant>,
    froze: Option<Instant>,
    done: Option<Instant>,
    gone: Option<Instant>,
    /// Where its words were before the trace had a place for it, from the panel's
    /// top left, and when it set off from there.
    from: Option<(Vec2, Instant)>,
    /// What its agent is doing, and since when that is said.
    says: Option<(String, Instant)>,
    /// Whether there is room for that below its words, and when that changed.
    roomy: bool,
    roomed: Option<Instant>,
}

impl Row {
    /// What it should say now, given what its agent is doing.
    fn due(&self, doing: Option<&String>) -> Option<String> {
        let works = self.item.working && self.item.of.is_some();
        works.then(|| doing.map_or(STARTING.into(), String::clone))
    }
}

/// The open menu: its item, where it was opened from the box's top left, and
/// when the pointer was last on it.
struct Menu {
    item: u32,
    at: Vec2,
    seen: Instant,
    rect: Rect,
}

/// What the box draws, kept between frames.
#[derive(Default)]
pub struct Tree {
    rows: Vec<Row>,
    open: bool,
    turned: Option<Instant>,
    /// How far down the tree is scrolled, where it is going, and the item to bring into view.
    scroll: f32,
    aim: f32,
    follow: Option<u32>,
    /// The height of what is drawn below the tree in the same panel.
    pub below: f32,
    /// How much of the panel shows while that is all there is in it.
    pub alone: f32,
    /// The user talks, so nothing moves, and how far round the rings are.
    pub hold: bool,
    pub spin: f32,
    spun: Option<Instant>,
    /// Seconds the light has gone, and whether words went that must be drawn away.
    light: f32,
    went: bool,
    drawing: bool,
    /// The columns shown, 0 while hidden, and the items those after the first start with.
    columns: usize,
    starts: HashSet<u32>,
    /// What each of those that goes leaves its column to.
    heirs: HashMap<u32, u32>,
    /// When the box began to fade out for another number of columns, and when
    /// the new ones were made or, once their window was in place, began to show.
    leaving: Option<Instant>,
    coming: Option<(Instant, bool)>,
    /// The columns fill the screen and are taller than it, so the wheel scrolls.
    full: bool,
    /// The column of each part of each topic, and when it came there from another.
    seats: HashMap<(u32, usize), (usize, Option<Instant>)>,
    menu: Option<Menu>,
    /// What the menu was last asked to do, until it is taken.
    asked: Option<(u32, Act)>,
    /// Where the pointer is on the box, and the request whose button it is on.
    pointer: Option<Pos2>,
    pressable: Cell<Option<u32>>,
    /// The item with a place on a call that the pointer is on.
    over: Option<u32>,
    /// The button went down on the menu, or beside it to close it.
    for_menu: bool,
    /// The place on a call that was clicked, until it is taken.
    opened: Option<Said>,
}

fn above(item: &TraceItem) -> f32 {
    match (item.under, item.label.as_str()) {
        (None, _) => 0.0,
        (_, FOUND) => APART,
        _ => ABOVE,
    }
}

fn set_in(item: &TraceItem) -> f32 {
    if item.label == FOUND { SET_IN } else { 0.0 }
}

/// An item laid out: its words and the height of it with everything below.
struct Laid {
    row: usize,
    /// The room before its words, for its ring.
    slot: f32,
    /// The height of the line with a done request's button, at the end of its
    /// own lines, and the request the button clears.
    review: f32,
    clears: u32,
    galley: Arc<Galley>,
    /// What its agent is doing, on one line, and the height of the room for it.
    says: Option<Arc<Galley>>,
    room: f32,
    full: f32,
    height: f32,
    children: Vec<Laid>,
    id: u32,
}

impl Laid {
    /// The height of its own lines.
    fn own(&self) -> f32 {
        self.full - self.children.iter().map(|c| c.height).sum::<f32>()
    }
}

/// The box as it is to be drawn: where on the desktop, and what is in it.
pub struct Plan {
    pub rect: Rect,
    /// How far it still is from there while it opens and closes.
    slide: f32,
    pub shown: f32,
    /// The tree's own height in it, and how much of the tree shows.
    pub tree: f32,
    tree_shown: f32,
    topics: Vec<Laid>,
    flow: Flow,
}

/// A part of a topic, in one column: from how far down the topic to how far,
/// and how far down the column it begins.
#[derive(Debug, PartialEq)]
struct Piece {
    topic: usize,
    nth: usize,
    column: usize,
    y: f32,
    from: f32,
    to: f32,
}

/// The topics in columns, read down and then to the right. A topic or an item
/// goes to the next column whole when it fits there; one taller than a column
/// goes on in the next, under the topic's name.
struct Flow {
    pieces: Vec<Piece>,
    columns: usize,
    /// The tallest column.
    tall: f32,
    /// The items that columns after the first start with.
    starts: HashSet<u32>,
    height: f32,
    /// How far down the column the next line goes.
    y: f32,
    /// The items to start columns with, whatever fits.
    fixed: Option<HashSet<u32>>,
}

impl Flow {
    /// `left` is how much of each topic is left while it closes up.
    fn of(topics: &[Laid], left: &[f32], height: f32, fixed: Option<HashSet<u32>>) -> Flow {
        let mut f = Flow { pieces: vec![], columns: 1, tall: 0.0, starts: HashSet::new(), height: height + 0.5, y: 0.0, fixed };
        // The space above a topic closes with it, and the first one left in a
        // column has none, so nothing jumps when one that has closed is let go.
        let mut above = 0.0f32;
        for (topic, (t, l)) in topics.iter().zip(left).enumerate() {
            let gap = 8.0 * l * above;
            // The name is never left without what comes first under it.
            let first = t.children.first().map_or(0.0, |c| if t.own() + c.height <= f.height { c.height } else { c.own() });
            let least = if t.height <= f.height { t.height } else { t.own() + first };
            let next = f.fixed.as_ref().map_or(f.y > 0.0 && f.y + gap + least > f.height, |ids| ids.contains(&t.id));
            if next {
                f.next(t.id);
                above = 0.0;
            }
            f.y += if next { 0.0 } else { gap };
            above = above.max(*l);
            f.pieces.push(Piece { topic, nth: 0, column: f.columns - 1, y: f.y, from: 0.0, to: t.height });
            if t.height < t.full || f.fixed.is_none() && f.y + t.height <= f.height {
                f.y += t.height;
            } else {
                f.y += t.own();
                f.items(&t.children, t.own(), t.own());
            }
        }
        f.tall = f.tall.max(f.y);
        f
    }

    fn next(&mut self, id: u32) {
        self.tall = self.tall.max(self.y);
        self.y = 0.0;
        self.columns += 1;
        self.starts.insert(id);
    }

    /// Goes on with the items `from` down their topic, whose name is this tall.
    fn items(&mut self, items: &[Laid], mut from: f32, name: f32) {
        for l in items {
            let whole = self.fixed.is_none() && (self.y + l.height <= self.height || name + l.height <= self.height);
            let least = if whole { l.height } else { l.own() };
            if self.fixed.as_ref().map_or(self.y > name && self.y + least > self.height, |ids| ids.contains(&l.id)) {
                self.next(l.id);
                let last = self.pieces.last_mut().unwrap();
                last.to = from;
                let (topic, nth) = (last.topic, last.nth + 1);
                self.pieces.push(Piece { topic, nth, column: self.columns - 1, y: name, from, to: 0.0 });
                self.y = name;
            }
            if whole || l.height < l.full {
                self.y += l.height;
            } else {
                self.y += l.own();
                self.items(&l.children, from + l.own(), name);
            }
            from += l.height;
            let last = self.pieces.last_mut().unwrap();
            last.to = last.to.max(from);
        }
    }
}

impl Tree {
    /// Takes in the newest tree, noting what changed. The tasks in `cards` still
    /// have a line of their own below the tree; those in `handed` had one until
    /// now, and come from there. While the user talks only opening and closing count.
    pub fn update(&mut self, model: &Model, cards: &HashSet<u32>, handed: &[(u32, Vec2)], now: Instant) {
        if model.trace_open != self.open {
            self.open = model.trace_open;
            self.turned = Some(now);
            self.menu = None;
        }
        // What an agent was doing goes at once with the work, also while the
        // user talks; the room it leaves closes when they are quiet.
        let working = |r: &Row| r.item.working && model.trace.iter().any(|i| i.id == r.item.id && i.working);
        for r in self.rows.iter_mut().filter(|r| r.says.is_some()) {
            if !working(r) {
                r.says = None;
                self.went = true;
            }
        }
        if self.hold {
            return;
        }
        let trace = self.without(model, cards);
        self.rows.retain(|r| r.gone.is_none_or(|g| now.saturating_duration_since(g) < FADE + CLOSE));
        for r in &mut self.rows {
            if r.gone.is_none() && !trace.iter().any(|i| i.id == r.item.id) {
                r.gone = Some(now);
            }
        }
        for item in trace {
            match self.rows.iter_mut().find(|r| r.item.id == item.id) {
                Some(r) => {
                    r.gone = None;
                    if r.item == *item {
                        continue;
                    }
                    if (&r.item.text, &r.item.label) != (&item.text, &item.label) {
                        r.lit = now;
                        self.follow = Some(item.id);
                    }
                    if item.task && !r.item.task {
                        r.lit = now;
                        self.follow = Some(item.id);
                    }
                    if r.item.working != item.working {
                        r.worked = Some(now);
                    }
                    if still(&r.item) != still(item) {
                        r.froze = Some(now);
                    }
                    if r.item.done != item.done {
                        r.done = item.done.then_some(now);
                    }
                    r.item = item.clone();
                }
                None => {
                    let from = handed.iter().find(|h| Some(h.0) == item.of).map(|h| (h.1, now));
                    // One the user has just seen made is no news.
                    let lit = if from.is_some() { now.checked_sub(LIT).unwrap_or(now) } else { now };
                    self.rows.push(Row { item: item.clone(), lit, worked: item.working.then_some(now), froze: still(item).then_some(now), done: item.done.then_some(now), gone: None, from, says: None, roomy: false, roomed: None });
                    self.follow = Some(item.id);
                }
            }
        }
        for r in self.rows.iter_mut() {
            let doing = r.item.of.and_then(|t| model.doing.get(&t.to_string()));
            if let Some(text) = r.due(doing) {
                let stays = r.says.as_ref().is_some_and(|(old, since)| *old == text || old != STARTING && now.saturating_duration_since(*since) < SAYS);
                if !stays {
                    r.says = Some((text, now));
                }
            }
            if r.roomy != r.says.is_some() {
                (r.roomy, r.roomed) = (r.says.is_some(), Some(now));
            }
        }
    }

    /// When a line is to come or change next, if no event comes before that.
    pub fn next(&self, model: &Model, now: Instant) -> Option<Duration> {
        if !self.open || self.hold {
            return None;
        }
        let left = |since: Instant, all: Duration| all.saturating_sub(now.saturating_duration_since(since));
        let waits = self.rows.iter().filter(|r| r.item.working).filter_map(|r| {
            let doing = model.doing.get(&r.item.of?.to_string())?;
            r.says.as_ref().filter(|(old, _)| old != doing).map(|(_, since)| left(*since, SAYS))
        });
        waits.min()
    }

    /// True once after words went, so the box is drawn without them.
    pub fn take_went(&mut self) -> bool {
        std::mem::take(&mut self.went)
    }

    /// The items to draw: not those whose task still has its own line, nor a
    /// topic that would come with nothing in it. What is drawn already stays.
    fn without<'a>(&self, model: &'a Model, cards: &HashSet<u32>) -> Vec<&'a TraceItem> {
        let drawn = |i: &TraceItem| self.rows.iter().any(|r| r.item.id == i.id && r.gone.is_none());
        let mut hidden: HashSet<u32> = model.trace.iter().filter(|i| i.of.is_some_and(|t| cards.contains(&t)) && !drawn(i)).map(|i| i.id).collect();
        loop {
            let more: Vec<u32> = model
                .trace
                .iter()
                .filter(|i| !hidden.contains(&i.id) && !drawn(i))
                .filter(|i| {
                    let mut below = model.trace.iter().filter(|b| b.under == Some(i.id)).peekable();
                    i.under.is_some_and(|u| hidden.contains(&u)) || !i.task && below.peek().is_some() && below.all(|b| hidden.contains(&b.id))
                })
                .map(|i| i.id)
                .collect();
            if more.is_empty() {
                return model.trace.iter().filter(|i| !hidden.contains(&i.id)).collect();
            }
            hidden.extend(more);
        }
    }

    /// True while something in it still moves.
    pub fn moving(&self, now: Instant) -> bool {
        let fresh = |t: Instant, over: Duration| now.saturating_duration_since(t) < over;
        self.turned.is_some_and(|t| fresh(t, SLIDE * 2))
            || self.drawing
            || self.open && self.rows.iter().any(|r| r.gone.is_some() || fresh(r.lit, LIT) || r.from.is_some_and(|f| fresh(f.1, GLIDE)) || [r.worked, r.froze, r.roomed, r.says.as_ref().map(|s| s.1)].iter().flatten().any(|t| fresh(*t, TINT)) || r.done.is_some_and(|d| fresh(d, SETTLE)))
    }

    /// Whether anything of it is to be seen.
    pub fn shows(&self) -> bool {
        self.open && !self.rows.is_empty()
    }

    /// True while a task in it is being worked on, so its ring turns.
    pub fn turning(&self) -> bool {
        self.open && !self.hold && self.rows.iter().any(|r| r.item.working)
    }

    /// Lays out an item and all below it.
    /// How far right of what it is below an item starts. What is right below a
    /// topic does not, so that its ring or check lines up with the topic's name.
    fn indent(&self, item: &TraceItem) -> f32 {
        let deeper = item.under.is_some_and(|u| self.rows.iter().any(|r| r.item.id == u && r.item.under.is_some()));
        if deeper { INDENT } else { 0.0 }
    }

    fn lay(&self, ui: &egui::Ui, row: usize, width: f32, now: Instant) -> Laid {
        let r = &self.rows[row];
        let ended = r.done.map_or(0.0, |d| part(d, now, SETTLE));
        let topic = r.item.under.is_none();
        let chill = turned(r.froze, still(&r.item), now);
        // What only waits after a restart keeps its colour; what was frozen greys.
        let grey = if r.item.paused { 0.0 } else { chill };
        let color = mix(if r.item.label.is_empty() { TEXT } else { MUTED }, if r.item.review { MUTED } else { DIM }, ended.max(grey));
        let format = |color| TextFormat { font_id: if topic { bold(11.0) } else { sans(11.0) }, color, line_height: Some(LINE), ..Default::default() };
        let label = if r.item.label.is_empty() { String::new() } else { format!("{}: ", r.item.label) };
        let mut job = LayoutJob::default();
        let indent = self.indent(&r.item);
        // A task leaves room for its ring, and what is frozen for its bars.
        let slot = match (r.item.task, topic || label.is_empty()) {
            (true, _) => RING + RING_GAP,
            (false, true) => (RING + RING_GAP) * chill,
            (false, false) => 0.0,
        } + set_in(&r.item);
        job.wrap.max_width = width - indent - slot;
        if !label.is_empty() {
            job.append(&label, 0.0, format(DIM));
        }
        job.append(&r.item.text, 0.0, format(color));
        // What was said on a call ends with when, which a click opens there.
        let clock = r.item.said.as_ref().map_or("", |s| &s.clock);
        if !clock.is_empty() {
            let over = self.over == Some(r.item.id);
            let color = mix(DIM, ACCENT, if over { 1.0 } else { 0.6 });
            let clock = clock.replace(' ', "\u{a0}");
            job.append(&clock, RING, TextFormat { font_id: sans(10.0), color, underline: Stroke::new(1.0, if over { color } else { fade(color, 0.45) }), line_height: Some(LINE), ..Default::default() });
        }
        let wide = job.wrap.max_width;
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        let says = r.says.as_ref().map(|(text, _)| {
            let mut job = LayoutJob::single_section(text.clone(), TextFormat { font_id: sans(11.0), color: FAINT, line_height: Some(STATUS), ..Default::default() });
            job.wrap = egui::text::TextWrapping { max_width: wide, max_rows: 1, break_anywhere: false, ..Default::default() };
            ui.fonts_mut(|f| f.layout_job(job))
        });
        let room = STATUS * turned(r.roomed, r.roomy, now);
        let mut children: Vec<Laid> = self.below(Some(r.item.id)).map(|c| self.lay(ui, c, width - indent, now)).collect();
        let mut review = if r.item.review { REVIEW * ease_out(ended) } else { 0.0 };
        // The button comes after the result, so it goes to the end of that.
        if let Some(c) = children.iter_mut().find(|c| review > 0.0 && self.rows[c.row].item.label == FOUND) {
            (c.review, c.clears) = (std::mem::take(&mut review), r.item.id);
            c.full += c.review;
            c.height = c.full * (1.0 - self.closed(c.row, now));
        }
        let full = above(&r.item) + galley.size().y + room + review + children.iter().map(|c| c.height).sum::<f32>();
        Laid { row, slot, review, clears: r.item.id, galley, says, room, full, height: full * (1.0 - self.closed(row, now)), children, id: r.item.id }
    }

    fn below(&self, under: Option<u32>) -> impl Iterator<Item = usize> + '_ {
        self.rows.iter().enumerate().filter(move |(_, r)| r.item.under == under).map(|(i, _)| i)
    }

    /// When a row began to go, if it goes by itself and not with what it is
    /// below. One already going when that goes too carries on as it was.
    fn going(&self, row: usize) -> Option<Instant> {
        let r = &self.rows[row];
        let above = r.item.under.and_then(|u| self.rows.iter().find(|r| r.item.id == u));
        r.gone.filter(|g| above.and_then(|a| a.gone).is_none_or(|a| *g < a))
    }

    /// How far a row that is going has closed up.
    fn closed(&self, row: usize, now: Instant) -> f32 {
        self.going(row).map_or(0.0, |g| ease_both(part(g + FADE, now, CLOSE)))
    }

    /// For each item that a column starts with and that goes, the first one
    /// after it in that column that stays.
    fn heirs_in(&self, topics: &[Laid]) -> HashMap<u32, u32> {
        fn walk<'a>(items: &'a [Laid], all: &mut Vec<&'a Laid>) {
            for l in items {
                all.push(l);
                walk(&l.children, all);
            }
        }
        let mut all = vec![];
        walk(topics, &mut all);
        let (mut heirs, mut goes) = (HashMap::new(), None);
        for l in all {
            let stays = self.rows[l.row].gone.is_none();
            if self.starts.contains(&l.id) {
                goes = Some(l.id).filter(|_| !stays);
            } else if let Some(id) = goes.filter(|_| stays) {
                heirs.insert(id, l.id);
                goes = None;
            }
        }
        heirs
    }

    /// Works out the columns and where the box is on the desktop, or `None`
    /// while nothing shows. `settled` is false while the window has yet to
    /// come to where it was last asked to be.
    pub fn arrange(&mut self, ui: &egui::Ui, place: Place, settled: bool, now: Instant) -> Option<Plan> {
        self.drawing = false;
        let turned = self.turned.map_or(1.0, |t| ease_out(part(t, now, SLIDE)));
        let mut shown = if self.open { turned } else { 1.0 - turned };
        if !self.open && shown <= 0.0 || self.rows.is_empty() {
            self.columns = 0;
            shown = 0.0;
            if self.below <= 0.0 {
                return None;
            }
        }
        let topics: Vec<Laid> = if shown > 0.0 { self.below(None).map(|r| self.lay(ui, r, COLUMN, now)).collect() } else { vec![] };
        let remains: Vec<f32> = topics.iter().map(|t| 1.0 - self.closed(t.row, now)).collect();
        // The tree goes with the last topic in it.
        let shown = shown * remains.iter().copied().fold(0.0, f32::max);

        let view = (place.bottom - place.top - self.below - 2.0 * PAD.y).max(3.0 * LINE);
        let most = columns_in(place.right - place.left);
        let mut flow = Flow::of(&topics, &remains, view, None);
        let full = flow.columns > most;
        if full {
            // The screen is full: the columns are as much taller as it takes,
            // and scroll together.
            let (mut low, mut high) = (view, remains.iter().zip(&topics).map(|(_, t)| t.height + 8.0).sum::<f32>());
            while high - low > 1.0 {
                let mid = (low + high) / 2.0;
                if Flow::of(&topics, &remains, mid, None).columns > most {
                    low = mid;
                } else {
                    high = mid;
                }
            }
            flow = Flow::of(&topics, &remains, high, None);
        }

        // While something goes, the columns start where they did, so what is
        // left closes up in its own column. Another number of columns comes with
        // the box fading out and in again, since its window changes with it.
        let held = self.columns > 0;
        self.starts = self.starts.iter().filter_map(|id| if self.rows.iter().any(|r| r.item.id == *id) { Some(*id) } else { self.heirs.get(id).copied() }).collect();
        if held && self.rows.iter().any(|r| r.gone.is_some()) {
            self.heirs = self.heirs_in(&topics);
            flow = Flow::of(&topics, &remains, view, Some(self.starts.clone()));
            flow.columns = self.columns;
        } else if held && flow.columns != self.columns && shown > 0.0 {
            self.full = full;
            let since = *self.leaving.get_or_insert(now);
            if now.saturating_duration_since(since) < LEAVE {
                flow = Flow::of(&topics, &remains, view, Some(self.starts.clone()));
                flow.columns = self.columns;
            }
        } else {
            self.leaving = None;
            self.full = full;
        }
        let mut seen = 1.0;
        if flow.columns != self.columns {
            if self.columns > 0 {
                self.coming = Some((now, false));
            }
            self.menu = None;
            self.leaving = None;
            self.columns = flow.columns;
            self.seats.clear();
        } else if let Some(since) = self.leaving {
            seen = 1.0 - part(since, now, LEAVE);
        }
        self.starts.clone_from(&flow.starts);
        if let Some((since, landed)) = self.coming {
            // It comes once its window is in place, or a moment later in any case.
            if !landed && (settled && now > since || part(since, now, LEAVE * 2) >= 1.0) {
                self.coming = Some((now, true));
                seen = 0.0;
            } else if landed {
                seen = ease_out(part(since, now, COME));
                if seen >= 1.0 {
                    self.coming = None;
                }
            } else {
                seen = 0.0;
            }
        }
        self.drawing |= self.leaving.is_some() || self.coming.is_some();

        let tree = if topics.is_empty() { 0.0 } else { flow.tall.min(view) + 2.0 * PAD.y };
        // With something below it the panel stays, and only the tree's part of it goes.
        let (tree, slide, whole) = if self.below > 0.0 { (tree * shown, 0.0, if shown > 0.0 { 1.0 } else { self.alone }) } else { (tree, -8.0 * (1.0 - shown), shown) };
        let size = Vec2::new(width(flow.columns), tree + self.below);
        let top = place.at.y.min(place.bottom - size.y).max(place.top);
        // It widens to the right, and to the left as far as there is no room there.
        let left = place.at.x.min(place.right - size.x).max(place.left);
        Some(Plan { rect: Rect::from_min_size(Pos2::new(left, top), size), slide, shown: whole * seen, tree, tree_shown: shown, topics, flow })
    }

    /// Draws the box in a window whose top left is at `window` on the desktop,
    /// and returns the pointer's dealings with it and where in the window it is.
    pub fn draw(&mut self, ui: &mut egui::Ui, plan: Plan, window: Pos2, place: Place, now: Instant) -> Response {
        let Plan { rect, slide, shown, tree, tree_shown, topics, flow } = plan;
        let rect = rect.translate(Vec2::new(0.0, slide) - window.to_vec2());
        let (tall, view) = (flow.tall, (tree - 2.0 * PAD.y).max(0.0));
        if !self.hold {
            let passed = self.spun.map_or(0.0, |s| now.saturating_duration_since(s).as_secs_f32());
            self.spin += passed / TURN.as_secs_f32() * TAU;
            self.light = (self.light + passed) % ROUND;
        }
        self.spun = Some(now);
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        let near = |rate: f32| 1.0 - (-dt * rate).exp();

        // The wheel scrolls a tree too tall for the screen.
        let of_tree = Rect::from_min_size(rect.min, Vec2::new(rect.width(), tree));
        let over = ui.interact(of_tree, egui::Id::unique("steer-trace"), Sense::click());
        if over.hovered() {
            let by = ui.input(|i| i.smooth_scroll_delta.y);
            if by != 0.0 {
                self.aim -= by;
                self.scroll = self.aim;
            }
        }

        // The menu stays where it was opened in the box, and goes with its item.
        let there = |id: u32| self.rows.iter().any(|r| r.item.id == id && r.gone.is_none());
        let (press, right) = ui.input(|i| (i.pointer.primary_pressed().then(|| i.pointer.interact_pos()).flatten(), i.pointer.secondary_clicked().then(|| i.pointer.interact_pos()).flatten()));
        if press.is_some() {
            self.for_menu = self.menu.is_some();
        }
        if self.menu.as_ref().is_some_and(|m| !there(m.item) || now.saturating_duration_since(m.seen) > MENU_FOR || press.is_some_and(|p| !m.rect.contains(p))) {
            self.menu = None;
        }
        let right = right.filter(|p| self.open && of_tree.contains(*p) && self.menu.as_ref().is_none_or(|m| !m.rect.contains(*p)));

        let painter = ui.painter().clone();
        // The panel is the pill's own body: where the pill sits on a corner,
        // that corner is square, and the others are as round as the pill.
        let round = corners(rect.translate(window.to_vec2() - Vec2::new(0.0, slide)), place);
        painter.rect_filled(rect.translate(Vec2::new(0.0, 2.0)), round, Color32::from_black_alpha((70.0 * shown) as u8));
        painter.rect_filled(rect, round, fade(crate::panel::color::SURFACE, shown));
        painter.rect_stroke(rect, round, Stroke::new(1.0, fade(LINE_STRONG, shown)), egui::StrokeKind::Inside);

        let inner = Rect::from_min_max(rect.min + PAD, Pos2::new(rect.right() - PAD.x, rect.top() + PAD.y + view));
        let shown = shown * tree_shown;
        // A request on its way here may still be below the tree.
        let gliding = self.rows.iter().any(|r| r.from.is_some_and(|f| part(f.1, now, GLIDE) < 1.0));
        let clip = painter.with_clip_rect(Rect::from_min_max(Pos2::new(rect.left() + 1.0, inner.top()), Pos2::new(rect.right() - 1.0, if gliding { rect.bottom() } else { inner.bottom() })));
        let mut picked = None;
        let mut followed = None;
        let on = ui.input(|i| i.pointer.hover_pos()).filter(|p| self.open && of_tree.contains(*p) && self.menu.as_ref().is_none_or(|m| !m.rect.contains(*p)));
        self.pointer = on;
        let was_on = self.pressable.take();
        let mut under = None;
        for p in &flow.pieces {
            let t = &topics[p.topic];
            let id = t.id;
            // A part that has come to another column fades in there.
            let seat = self.seats.entry((id, p.nth)).or_insert((p.column, None));
            if seat.0 != p.column {
                *seat = (p.column, Some(now));
            }
            let come = seat.1.map_or(1.0, |s| ease_out(part(s, now, FADE)));
            self.drawing |= come < 1.0;
            let x = inner.left() + p.column as f32 * (COLUMN + BETWEEN);
            let y = inner.top() - self.scroll + p.y;
            let part_of = |from: f32, to: f32| clip.with_clip_rect(clip.clip_rect().intersect(Rect::from_min_max(Pos2::new(x - PAD.x + 1.0, from), Pos2::new(x + COLUMN + PAD.x - 1.0, to))));
            let at = Pos2::new(x, y - p.from);
            if p.nth > 0 {
                // Its name again, over the rest of it.
                let name = y - t.own();
                self.paint(&part_of(name, y), t, Pos2::new(x, name), x + COLUMN, rect.min, shown * come, now);
            }
            // The last part leaves room below for the tails of its letters.
            let whole = p.nth == 0 && p.to >= t.height;
            let of_it = if whole { clip.clone() } else { part_of(y, y + p.to - p.from) };
            self.paint(&of_it, t, at, x + COLUMN, rect.min, shown * come, now);
            let item = |q: Option<Pos2>| {
                let q = q.filter(|q| inner.y_range().contains(q.y) && (x - PAD.x..x + COLUMN + PAD.x).contains(&q.x))?;
                if p.nth > 0 && (y - t.own()..y).contains(&q.y) {
                    Some(id).filter(|_| self.rows[t.row].gone.is_none())
                } else {
                    (y..y + p.to - p.from).contains(&q.y).then(|| self.item_at(t, at.y, q.y))?
                }
            };
            picked = item(right).or(picked);
            under = item(on).or(under);
            if let Some((top, bottom)) = self.follow.and_then(|f| self.lines_of(t, 0.0, f)).filter(|l| (p.from..p.to).contains(&l.0)) {
                followed = Some((top - p.from + p.y, bottom - p.from + p.y));
            }
        }
        self.seats.retain(|(id, nth), _| flow.pieces.iter().any(|p| p.nth == *nth && topics[p.topic].id == *id));
        if let Some(p) = right {
            self.menu = picked.map(|item| Menu { item, at: p - rect.min, seen: now, rect: Rect::NOTHING });
        }
        // A click on a request's button acknowledges it.
        let button = self.pressable.get();
        self.drawing |= was_on != button;
        if button.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            if !self.for_menu && ui.input(|i| i.pointer.primary_clicked()) {
                self.asked = button.map(|id| (id, Act::Acknowledge));
                ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
            }
        }
        // A click on what was said on a call opens its place there.
        let said = under.filter(|_| button.is_none()).and_then(|id| self.rows.iter().find(|r| r.item.id == id)?.item.said.clone());
        let was = std::mem::replace(&mut self.over, under.filter(|_| said.is_some()));
        self.drawing |= was != self.over;
        if said.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            if !self.for_menu && ui.input(|i| i.pointer.primary_clicked()) {
                self.opened = said;
                ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
            }
        }
        self.menu(ui, rect.min, place.top - window.y, place.bottom - window.y, now);

        // A new or changed item is brought into view.
        if let Some((top, bottom)) = followed {
            self.aim = self.aim.max(bottom - view).min(top);
            self.follow = None;
        }
        // Only a full screen scrolls, not a column that is too tall for the
        // moment it takes something above to close up.
        self.aim = self.aim.clamp(0.0, if self.full { (tall - view).max(0.0) } else { 0.0 });
        if !self.full || self.coming.is_some() {
            self.scroll = self.aim;
        }
        self.scroll += (self.aim - self.scroll) * near(14.0);
        if (self.aim - self.scroll).abs() < 0.5 {
            self.scroll = self.aim;
        } else {
            self.drawing = true;
        }
        over
    }

    /// The item whose line is at `p`, in a part of the tree drawn from `y` down.
    fn item_at(&self, l: &Laid, y: f32, p: f32) -> Option<u32> {
        if p < y || p >= y + l.height || self.rows[l.row].gone.is_some() {
            return None;
        }
        let mut from = y + l.own();
        if p < from {
            return Some(self.rows[l.row].item.id);
        }
        l.children.iter().find_map(|c| {
            let at = self.item_at(c, from, p);
            from += c.height;
            at
        })
    }

    /// How far down its topic an item's own lines begin and end.
    fn lines_of(&self, l: &Laid, y: f32, id: u32) -> Option<(f32, f32)> {
        let mut from = y + l.own();
        if self.rows[l.row].item.id == id {
            return Some((y, from));
        }
        l.children.iter().find_map(|c| {
            let at = self.lines_of(c, from, id);
            from += c.height;
            at
        })
    }

    /// Draws the open menu, wholly in the window, and takes a click on it.
    fn menu(&mut self, ui: &egui::Ui, from: Pos2, top: f32, bottom: f32, now: Instant) {
        let Some(m) = &mut self.menu else { return };
        if !self.rows.iter().any(|r| r.item.id == m.item) {
            return;
        }
        // Paused work below an item is resumed from it, so a topic resumes whole.
        let rows = choices(&self.rows, m.item);
        let words: Vec<&str> = rows.iter().map(|r| r.0).collect();
        let size = menu_size(rows.len());
        let window = ui.max_rect();
        let at = from + m.at + Vec2::splat(2.0);
        let at = Pos2::new(at.x.min(window.right() - size.x - 2.0).max(window.left() + 2.0), at.y.min(bottom - size.y).max(top));
        m.rect = Rect::from_min_size(at, size);
        let (hovered, clicked) = menu(ui, "steer-trace-menu", m.rect, &words);
        if hovered {
            m.seen = now;
        }
        if let Some(i) = clicked {
            self.asked = Some((m.item, rows[i].1));
            self.menu = None;
            // The circle's frame passes it on.
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
        }
        ui.ctx().request_repaint_after(MENU_FOR);
    }

    /// Where the open menu is, for the pointer to reach it.
    pub fn menu_rect(&self) -> Option<Rect> {
        self.menu.as_ref().map(|m| m.rect)
    }

    /// What the menu was asked to do since this was last called.
    pub fn take_asked(&mut self) -> Option<(u32, Act)> {
        self.asked.take()
    }

    /// The place on a call that was clicked since this was last called.
    pub fn take_opened(&mut self) -> Option<Said> {
        self.opened.take()
    }

    /// How much of a row still shows while it goes by itself.
    fn faded(&self, row: usize, now: Instant) -> f32 {
        self.going(row).map_or(1.0, |g| 1.0 - ease_out(part(g, now, FADE)))
    }

    /// The line with the light where it is now: each corner of each letter has
    /// its own colour, so the light is soft within a letter too.
    fn lit_up(&self, line: &Arc<Galley>) -> Arc<Galley> {
        let mut line = line.clone();
        let wide = line.size().x;
        let at = (wide + 2.0 * BAND) * self.light / ROUND - BAND;
        for row in &mut Arc::make_mut(&mut line).rows {
            let left = row.pos.x;
            for v in &mut Arc::make_mut(&mut row.row).visuals.mesh.vertices {
                let near = (1.0 - (left + v.pos.x - at).abs() / BAND).max(0.0);
                v.color = mix(FAINT, SHINE, ease_both(near));
            }
        }
        line
    }

    fn paint(&self, painter: &egui::Painter, l: &Laid, at: Pos2, right: f32, panel: Pos2, shown: f32, now: Instant) {
        let r = &self.rows[l.row];
        let topic = r.item.under.is_none();
        let shown = shown * self.faded(l.row, now);
        // A row closing up is cut off at the height it has left.
        let painter = &if l.height < l.full {
            painter.with_clip_rect(painter.clip_rect().intersect(Rect::from_min_max(Pos2::new(painter.clip_rect().left(), at.y), Pos2::new(right, at.y + l.height))))
        } else {
            painter.clone()
        };
        if self.menu.as_ref().is_some_and(|m| m.item == r.item.id) {
            painter.rect_filled(Rect::from_min_max(at, Pos2::new(right, at.y + l.height)), CornerRadius::same(4), fade(ACCENT, 0.14 * shown));
        }
        let indent = self.indent(&r.item);
        // From its own line below the tree it goes straight to its place here.
        let away = r.from.map_or(Vec2::ZERO, |(from, since)| {
            let to = at - panel + Vec2::new(indent + l.slot, above(&r.item));
            let p = part(since, now, GLIDE);
            (from - to) * if p >= 1.0 { 0.0 } else { 2f32.powf(-10.0 * p) }
        });
        let at = at + away;
        let line = at + Vec2::new(0.0, above(&r.item));
        let words = line + Vec2::new(indent + l.slot, 0.0);
        let size = l.galley.size();
        let lit = 1.0 - ease_out(part(r.lit, now, LIT));
        if lit > 0.0 {
            painter.rect_filled(Rect::from_min_max(line, Pos2::new(right, line.y + size.y)), CornerRadius::ZERO, fade(TEXT, 0.10 * lit * shown));
        }
        let chill = turned(r.froze, still(&r.item), now);
        let bars = |c: Pos2, color| {
            for x in [-2.0, 2.0] {
                painter.rect_filled(Rect::from_center_size(c + Vec2::new(x, 0.0), Vec2::new(2.0, RING)), CornerRadius::ZERO, fade(color, chill * shown));
            }
        };
        let mut ink = painter.clone();
        ink.multiply_opacity(shown);
        ink.galley(words, l.galley.clone(), TEXT);
        // What a task found has a line down its side, which ties it to the task.
        if set_in(&r.item) > 0.0 {
            // Its left edge is where the words of the task's other details start.
            let x = words.x - set_in(&r.item);
            painter.rect_filled(Rect::from_min_max(Pos2::new(x, words.y + 1.0), Pos2::new(x + 2.0, words.y + size.y - 1.0)), CornerRadius::same(1), fade(DIM, shown));
        }
        if let (Some(says), Some((_, since))) = (&l.says, &r.says) {
            // It comes up as the room for it opens.
            let shown = shown * (l.room / STATUS) * (0.25 + 0.75 * ease_out(part(*since, now, FRESH)));
            let mut ink = painter.clone();
            ink.multiply_opacity(shown);
            ink.galley(words + Vec2::new(0.0, size.y), self.lit_up(says), FAINT);
        }
        let c = line + Vec2::new(indent + RING / 2.0, 8.0);
        if r.done.is_some() && r.item.task {
            check(painter, c, fade(OK, shown));
        } else if r.item.working {
            ring(painter, c, self.spin, shown);
        } else if r.item.task || topic || r.item.label.is_empty() {
            bars(c, MUTED);
        }
        if l.review > 0.0 {
            let shown = shown * l.review / REVIEW;
            let middle = words.y + size.y + l.room + 15.0 + APART;
            let button = Rect::from_center_size(Pos2::new(words.x - set_in(&r.item) + BUTTON.x / 2.0, middle), BUTTON);
            let on = r.gone.is_none() && self.pointer.is_some_and(|p| button.contains(p) && painter.clip_rect().contains(p));
            painter.rect_filled(button, CornerRadius::same(5), fade(OK, if on { 0.30 } else { 0.12 } * shown));
            painter.rect_stroke(button, CornerRadius::same(5), Stroke::new(1.0, fade(OK, if on { 1.0 } else { 0.6 } * shown)), egui::StrokeKind::Inside);
            painter.text(button.center(), egui::Align2::CENTER_CENTER, DONE, bold(11.0), fade(OK, shown));
            if on {
                self.pressable.set(Some(l.clears));
            }
        }

        let mut y = line.y + size.y + l.room + l.review;
        for c in &l.children {
            self.paint(painter, c, Pos2::new(at.x + indent, y), right, panel, shown, now);
            y += c.height;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::Event;

    impl Tree {
        /// Draws the box in a window over the whole desktop, once it has faded
        /// from one number of columns to another.
        fn show(&mut self, ui: &mut egui::Ui, place: Place, now: Instant) -> Option<Response> {
            for later in [Duration::ZERO, LEAVE, LEAVE * 2, LEAVE * 2 + COME] {
                self.arrange(ui, place, true, now + later);
            }
            let plan = self.arrange(ui, place, true, now + LEAVE * 2 + COME)?;
            Some(self.draw(ui, plan, Pos2::ZERO, place, now))
        }
    }

    #[test]
    fn what_is_gone_stays_until_it_has_closed_up() {
        let mut m = Model::default();
        let mut t = Tree::default();
        let t0 = Instant::now();
        m.apply(Event::parse(r#"{"type":"trace","open":true,"now":1,"items":[{"id":1,"text":"Camping trip"},{"id":2,"under":1,"text":"Find a campsite","done":true}]}"#).unwrap());
        t.update(&m, &HashSet::new(), &[], t0);
        assert!(t.moving(t0) && !t.moving(t0 + Duration::from_secs(2)));
        m.apply(Event::parse(r#"{"type":"trace","open":true,"now":null,"items":[{"id":1,"text":"Camping trip"}]}"#).unwrap());
        let t1 = t0 + Duration::from_secs(3);
        t.update(&m, &HashSet::new(), &[], t1);
        assert_eq!((t.rows.len(), t.closed(1, t1 + FADE), t.closed(1, t1 + FADE + CLOSE)), (2, 0.0, 1.0));
        t.update(&m, &HashSet::new(), &[], t1 + Duration::from_secs(1));
        assert_eq!(t.rows.len(), 1);
    }

    #[test]
    fn a_dropped_topic_fades_with_all_below_it_and_the_rest_close_up_without_a_jump() {
        let mut m = Model::default();
        let mut t = Tree::default();
        let t0 = Instant::now();
        let show = |m: &mut Model, items: &str| m.apply(Event::parse(&format!(r#"{{"type":"trace","open":true,"now":null,"items":[{items}]}}"#)).unwrap());
        let (trip, find, when, slides) = (r#"{"id":1,"text":"Trip"}"#, r#"{"id":2,"under":1,"text":"Find a campsite","task":true}"#, r#"{"id":3,"under":1,"label":"When","text":"Friday"}"#, r#"{"id":4,"text":"Slides"}"#);
        show(&mut m, &[trip, find, when, slides].join(","));
        t.update(&m, &HashSet::new(), &[], t0);
        // A detail goes first, and its topic while that is still fading.
        show(&mut m, &[trip, find, slides].join(","));
        let t1 = t0 + Duration::from_secs(3);
        t.update(&m, &HashSet::new(), &[], t1);
        show(&mut m, slides);
        let t2 = t1 + FADE / 2;
        t.update(&m, &HashSet::new(), &[], t2);
        assert_eq!((t.going(0), t.going(1), t.going(2), t.going(3)), (Some(t2), None, Some(t1), None), "what is below goes with its topic");
        assert_eq!((t.closed(0, t2 + FADE), t.closed(0, t2 + FADE + CLOSE), t.closed(3, t2 + FADE + CLOSE)), (0.0, 1.0, 0.0), "it fades, then closes");
        let ys = |left: &[f32]| {
            let topics: Vec<Laid> = left.iter().zip(1..).map(|(l, id)| Laid { height: 15.0 * l, ..item(id, 15.0, vec![]) }).collect();
            Flow::of(&topics, left, 500.0, None).pieces.iter().map(|p| p.y).collect::<Vec<_>>()
        };
        assert_eq!(ys(&[0.0, 1.0]), [0.0, 0.0], "closed up, the first topic leaves no space");
        assert_eq!(ys(&[1.0, 0.0, 1.0]), [0.0, 15.0, 23.0]);
        t.update(&m, &HashSet::new(), &[], t2 + FADE + CLOSE);
        assert_eq!(t.rows.iter().map(|r| r.item.id).collect::<Vec<_>>(), [4]);
    }

    /// An item whose own lines are this tall.
    fn item(id: u32, own: f32, children: Vec<Laid>) -> Laid {
        let full = own + children.iter().map(|c| c.height).sum::<f32>();
        Laid { row: 0, slot: 0.0, review: 0.0, clears: id, says: None, room: 0.0, galley: egui::Galley::concat(LayoutJob::default().into(), &[], 1.0).into(), full, height: full, children, id }
    }

    #[test]
    fn a_topic_goes_to_the_next_column_whole_or_goes_on_there_under_its_name() {
        let topic = |id: u32, items: u32| item(id, 15.0, (1..=items).map(|i| item(id * 100 + i, 17.0, vec![])).collect());
        let flow = |topics: &[Laid], h: f32| Flow::of(topics, &vec![1.0; topics.len()], h, None);
        let of = |f: &Flow| f.pieces.iter().map(|p| (p.topic, p.column, p.y, p.from, p.to)).collect::<Vec<_>>();
        // 49, 8, 49, 8 and 32 tall: the third would end at 146.
        let three = [topic(1, 2), topic(2, 2), topic(3, 1)];
        assert_eq!(of(&flow(&three, 146.0)).iter().map(|p| p.1).collect::<Vec<_>>(), [0, 0, 0]);
        let two = flow(&three, 140.0);
        assert_eq!((of(&two)[2], two.columns, two.tall), ((2, 1, 0.0, 0.0, 32.0), 2, 106.0));
        // One of 185 begins where it is and goes on, between two items.
        let long = flow(&[topic(1, 2), topic(2, 10), topic(3, 1)], 100.0);
        assert_eq!(of(&long), [(0, 0, 0.0, 0.0, 49.0), (1, 0, 57.0, 0.0, 32.0), (1, 1, 15.0, 32.0, 117.0), (1, 2, 15.0, 117.0, 185.0), (2, 3, 0.0, 0.0, 32.0)]);
        assert!(long.tall <= 100.0);
        // Its name is not left alone at the end of a column.
        assert_eq!(of(&flow(&[topic(1, 2), topic(2, 10)], 80.0))[1].1, 1);
        // An item keeps what is under it, when that fits a column.
        let deep = item(9, 15.0, vec![item(91, 17.0, vec![]), item(92, 17.0, vec![item(921, 17.0, vec![]), item(922, 17.0, vec![])]), item(93, 17.0, vec![])]);
        let f = flow(&[deep], 80.0);
        assert_eq!((of(&f), &f.starts), (vec![(0, 0, 0.0, 0.0, 32.0), (0, 1, 15.0, 32.0, 83.0), (0, 2, 15.0, 83.0, 100.0)], &HashSet::from([92, 93])));
        // With the columns told, they stay whatever fits.
        assert_eq!(Flow::of(&three, &[1.0; 3], 500.0, Some(HashSet::from([2, 301]))).pieces.iter().map(|p| p.column).collect::<Vec<_>>(), [0, 1, 1, 2]);
    }

    #[test]
    fn the_box_takes_as_many_columns_as_it_needs_and_scrolls_only_when_they_fill_the_screen() {
        let ctx = egui::Context::default();
        crate::panel::install_fonts(&ctx);
        let (mut m, mut t) = (Model::default(), Tree::default());
        let t0 = Instant::now();
        let mut at = 0;
        let mut show = |topics: usize, x: f32| {
            at += 5;
            let now = t0 + Duration::from_secs(at);
            let items: Vec<String> = (1..=topics).map(|i| format!(r#"{{"id":{i},"text":"Topic {i}"}}"#)).collect();
            m.apply(Event::parse(&format!(r#"{{"type":"trace","open":true,"now":1,"items":[{}]}}"#, items.join(","))).unwrap());
            t.update(&m, &HashSet::new(), &[], now);
            t.update(&m, &HashSet::new(), &[], now + Duration::from_secs(2));
            let place = Place { left: 10.0, right: 1910.0, top: 60.0, bottom: 1030.0, at: Pos2::new(x, 60.0) };
            let mut out = None;
            for _ in 0..2 {
                let mut all = ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1040.0))), ..Default::default() }, |ui| {
                    out = t.show(ui, place, now + Duration::from_secs(2)).map(|r| r.rect);
                });
                all.textures_delta.clear();
            }
            let r = out.unwrap();
            assert!(Rect::from_min_max(Pos2::new(10.0, 60.0), Pos2::new(1910.0, 1030.0)).contains_rect(r), "{r:?}");
            (r, t.columns, t.aim > 0.0)
        };
        // A topic takes 23, and a column holds 41 of them.
        for (topics, columns) in [(20, 1), (41, 1), (42, 2), (150, 4), (20, 1)] {
            let (r, n, scrolls) = show(topics, 300.0);
            assert_eq!((n, r.min, scrolls), (columns, Pos2::new(300.0, 60.0), false), "{topics} topics");
        }
        // It widens to the right, and to the left only at the edge.
        assert_eq!(show(100, 1690.0).0.right(), 1910.0);
        assert_eq!(show(5, 1690.0).0.min, Pos2::new(1690.0, 60.0), "and back");
        let (r, n, scrolls) = show(600, 1690.0);
        assert!(n == 8 && r.height() == 970.0 && scrolls, "{n} columns, {r:?}");
    }

    /// All that is drawn.
    fn shapes(t: &mut Tree, now: Instant) -> Vec<egui::Shape> {
        let ctx = egui::Context::default();
        crate::panel::install_fonts(&ctx);
        let input = || egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 900.0))), ..Default::default() };
        let place = Place { left: 0.0, right: 900.0, top: 0.0, bottom: 880.0, at: Pos2::new(210.0, 90.0) };
        let mut out = vec![];
        // The fonts are there from the second frame on.
        for _ in 0..2 {
            let mut all = ctx.run_ui(input(), |ui| {
                t.show(ui, place, now);
            });
            all.textures_delta.clear();
            out = std::mem::take(&mut all.shapes);
        }
        out.into_iter().map(|s| s.shape).collect()
    }

    /// The words drawn, with where, and the middles of the rings drawn.
    fn drawn(t: &mut Tree, now: Instant) -> (Vec<(String, Pos2)>, Vec<Pos2>) {
        let (mut words, mut rings) = (vec![], vec![]);
        for s in shapes(t, now) {
            match s {
                egui::Shape::Text(t) => words.push((t.galley.text().trim().to_string(), t.pos)),
                egui::Shape::Circle(c) if c.stroke.width > 0.0 && c.fill == Color32::TRANSPARENT => rings.push(c.center),
                _ => {}
            }
        }
        (words, rings)
    }

    #[test]
    fn the_box_stays_where_it_is_and_moves_up_only_while_it_is_too_tall() {
        let mut m = Model::default();
        let mut t = Tree::default();
        let t0 = Instant::now();
        let mut show = |t: &mut Tree, n: usize, at: Instant| {
            let items: Vec<String> = (1..=n).map(|i| format!(r#"{{"id":{i},"text":"Topic {i}"}}"#)).collect();
            m.apply(Event::parse(&format!(r#"{{"type":"trace","open":true,"now":1,"items":[{}]}}"#, items.join(","))).unwrap());
            t.update(&m, &HashSet::new(), &[], at);
        };
        let ctx = egui::Context::default();
        crate::panel::install_fonts(&ctx);
        let place = Place { left: 10.0, right: 290.0, top: 10.0, bottom: 590.0, at: Pos2::new(40.0, 480.0) };
        let rect = |t: &mut Tree, place: Place, now: Instant| {
            let mut out = None;
            for _ in 0..2 {
                let mut all = ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))), ..Default::default() }, |ui| {
                    out = t.show(ui, place, now).map(|r| r.rect);
                });
                all.textures_delta.clear();
            }
            out.unwrap()
        };
        let later = |s: u64| t0 + Duration::from_secs(s);
        show(&mut t, 2, t0);
        assert_eq!(rect(&mut t, place, later(2)).min, Pos2::new(40.0, 480.0));
        show(&mut t, 8, later(3));
        let tall = rect(&mut t, place, later(5));
        assert_eq!((tall.left(), tall.bottom()), (40.0, 590.0), "up, to stay on the screen");
        show(&mut t, 60, later(6));
        assert_eq!(rect(&mut t, place, later(8)).y_range(), egui::Rangef::new(10.0, 590.0), "as tall as the screen");
        show(&mut t, 2, later(9));
        t.update(&m, &HashSet::new(), &[], later(12));
        assert_eq!(rect(&mut t, place, later(12)).min, Pos2::new(40.0, 480.0), "and back");
    }

    #[test]
    fn a_new_item_does_not_scroll_the_box_while_what_it_replaces_closes_up() {
        let (mut m, mut t) = (Model::default(), Tree::default());
        let t0 = Instant::now();
        let show = |m: &mut Model, first: usize| {
            let items: Vec<String> = (first..first + 60).map(|i| format!(r#"{{"id":{i},"text":"Topic {i}"}}"#)).collect();
            m.apply(Event::parse(&format!(r#"{{"type":"trace","open":true,"now":1,"items":[{}]}}"#, items.join(","))).unwrap());
        };
        show(&mut m, 1);
        t.update(&m, &HashSet::new(), &[], t0);
        shapes(&mut t, t0 + Duration::from_secs(2));
        assert_eq!(t.columns, 2);
        show(&mut m, 61);
        for ms in (3000..5000).step_by(50) {
            let now = t0 + Duration::from_millis(ms);
            t.update(&m, &HashSet::new(), &[], now);
            shapes(&mut t, now);
            assert_eq!((t.scroll, t.aim), (0.0, 0.0), "after {ms} ms");
        }
    }

    #[test]
    fn a_right_click_opens_a_menu_for_the_item_under_it() {
        let ctx = egui::Context::default();
        crate::panel::install_fonts(&ctx);
        let mut m = Model::default();
        let mut t = Tree::default();
        let t0 = Instant::now();
        let mut tree = |t: &mut Tree, frozen: bool| {
            m.apply(Event::parse(&format!(r#"{{"type":"trace","open":true,"now":1,"items":[{{"id":1,"text":"Camping trip"}},{{"id":2,"under":1,"text":"Find a campsite","task":true,"working":{},"frozen":{frozen}}},{{"id":3,"under":2,"label":"When","text":"Friday","frozen":{frozen}}}]}}"#, !frozen)).unwrap());
            t.update(&m, &HashSet::new(), &[], t0);
        };
        let place = Place { left: 10.0, right: 230.0, top: 10.0, bottom: 590.0, at: Pos2::new(10.0, 100.0) };
        let frame = |t: &mut Tree, events: Vec<egui::Event>, at: u64| {
            let mut out = None;
            let mut all = ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, 600.0))), events, ..Default::default() }, |ui| {
                out = t.show(ui, place, t0 + Duration::from_millis(at)).map(|r| r.rect);
            });
            all.textures_delta.clear();
            out.unwrap()
        };
        let click = |t: &mut Tree, p: Pos2, button: egui::PointerButton, at: u64| {
            let press = |pressed| egui::Event::PointerButton { pos: p, button, pressed, modifiers: Default::default() };
            frame(t, vec![egui::Event::PointerMoved(p)], at);
            frame(t, vec![press(true)], at + 10);
            frame(t, vec![press(false)], at + 20);
            frame(t, vec![], at + 30);
        };
        let (left, right) = (egui::PointerButton::Primary, egui::PointerButton::Secondary);
        tree(&mut t, false);
        frame(&mut t, vec![], 1000);
        let row = |n: f32| Pos2::new(120.0, 100.0 + PAD.y + 7.0 + 17.0 * n);
        for (n, id) in [(0.0, 1), (1.0, 2), (2.0, 3)] {
            click(&mut t, row(n), right, 2000);
            assert_eq!(t.menu.as_ref().map(|m| m.item), Some(id));
            // A click beside the menu closes it and does nothing.
            click(&mut t, Pos2::new(15.0, 104.0), left, 2100);
            assert!(t.menu.is_none() && t.take_asked().is_none());
        }
        let pick = |t: &mut Tree, n: f32| {
            click(t, row(1.0), right, 3000);
            let r = t.menu_rect().unwrap();
            assert!(Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, 600.0)).contains_rect(r), "wholly in the window: {r:?}");
            click(t, r.min + Vec2::new(40.0, 21.0 + 32.0 * n), left, 3100);
            assert!(t.menu.is_none());
            t.take_asked()
        };
        assert_eq!(pick(&mut t, 0.0), Some((2, Act::Stop)));
        assert_eq!(pick(&mut t, 1.0), Some((2, Act::Remove)));
        tree(&mut t, true);
        assert!(!t.turning());
        assert_eq!(pick(&mut t, 0.0), Some((2, Act::Resume)));
        click(&mut t, row(1.0), right, 4000);
        frame(&mut t, vec![], 9000);
        assert!(t.menu.is_none(), "gone four seconds after the pointer left it");
    }

    #[test]
    fn a_finished_request_has_one_button_that_says_done_and_clears_it() {
        let (mut m, mut t) = (Model::default(), Tree::default());
        let t0 = Instant::now();
        let show = |m: &mut Model, canoe: &str| m.apply(Event::parse(&format!(r#"{{"type":"trace","open":true,"now":1,"items":[{{"id":1,"text":"Camping trip"}},{{"id":2,"under":1,"text":"Reserve a canoe","task":true{canoe}}},{{"id":3,"under":1,"text":"Buy a tent","task":true}}]}}"#)).unwrap());
        let ctx = egui::Context::default();
        crate::panel::install_fonts(&ctx);
        let place = Place { left: 10.0, right: 230.0, top: 10.0, bottom: 590.0, at: Pos2::new(10.0, 100.0) };
        let frame = |t: &mut Tree, events: Vec<egui::Event>, at: u64| {
            let mut all = ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, 600.0))), events, ..Default::default() }, |ui| {
                t.show(ui, place, t0 + Duration::from_millis(at));
            });
            all.textures_delta.clear();
            all.shapes.into_iter().filter_map(|s| if let egui::Shape::Text(x) = s.shape { Some((x.galley.text().to_string(), x.pos)) } else { None }).collect::<Vec<_>>()
        };
        let click = |t: &mut Tree, p: Pos2, at: u64| {
            let press = |pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            frame(t, vec![egui::Event::PointerMoved(p)], at);
            frame(t, vec![press(true)], at + 10);
            frame(t, vec![press(false)], at + 20);
        };
        show(&mut m, "");
        t.update(&m, &HashSet::new(), &[], t0);
        frame(&mut t, vec![], 1000);
        assert!(!frame(&mut t, vec![], 1100).iter().any(|w| w.0 == DONE), "nothing is done yet");
        show(&mut m, r#","done":true,"review":true"#);
        t.update(&m, &HashSet::new(), &[], t0 + Duration::from_millis(2000));
        let words = frame(&mut t, vec![], 4000);
        let at = |w: &str| words.iter().filter(|x| x.0.trim() == w).map(|x| x.1).collect::<Vec<_>>();
        assert_eq!(at(DONE).len(), 1, "only what is done has it: {words:?}");
        assert!(at("Acknowledge").is_empty());
        let button = at(DONE)[0];
        assert!(at("Reserve a canoe")[0].y < button.y && button.y < at("Buy a tent")[0].y, "right below its words");
        // A click on the words or beside the button does nothing.
        for p in [at("Reserve a canoe")[0] + Vec2::new(30.0, 8.0), button + Vec2::new(60.0, 5.0), at("Buy a tent")[0] + Vec2::new(30.0, 8.0)] {
            click(&mut t, p, 5000);
            assert_eq!(t.take_asked(), None);
        }
        click(&mut t, button + Vec2::new(10.0, 5.0), 6000);
        assert_eq!((t.take_asked(), t.take_asked()), (Some((2, Act::Acknowledge)), None));
        let names = |t: &Tree, id| choices(&t.rows, id).into_iter().map(|c| c.0).collect::<Vec<_>>();
        assert_eq!((names(&t, 1), names(&t, 2), names(&t, 3)), (vec!["Clear done", "Stop", "Remove"], vec!["Clear"], vec!["Stop", "Remove"]));
    }

    #[test]
    fn the_done_button_is_below_what_the_request_found() {
        let (mut m, mut t) = (Model::default(), Tree::default());
        m.apply(Event::parse(r#"{"type":"trace","open":true,"now":1,"items":[{"id":1,"text":"Camping trip"},{"id":2,"under":1,"text":"Reserve a canoe","task":true,"done":true,"review":true},{"id":3,"under":2,"label":"Found","text":"Booked for Friday"},{"id":4,"under":1,"text":"Buy a tent","task":true}]}"#).unwrap());
        let t0 = Instant::now();
        t.update(&m, &HashSet::new(), &[], t0);
        drawn(&mut t, t0 + Duration::from_secs(2));
        let words = drawn(&mut t, t0 + Duration::from_secs(4)).0;
        let y = |w: &str| words.iter().find(|x| x.0.starts_with(w)).unwrap_or_else(|| panic!("{w}: {words:?}")).1.y;
        assert!(y("Found") < y(DONE) && y(DONE) < y("Buy a tent"), "{words:?}");
        assert_eq!(words.iter().filter(|x| x.0 == DONE).count(), 1);
    }

    #[test]
    fn a_click_on_what_was_said_on_a_call_opens_its_place_there() {
        let mut m = Model::default();
        let mut t = Tree::default();
        m.apply(Event::parse(r#"{"type":"trace","open":true,"now":1,"items":[{"id":1,"text":"Call about the fence","said":{"call":"/c.jsonl","line":1,"clock":"2:30 PM"}},{"id":2,"under":1,"label":"You","text":"Ring the yard","said":{"call":"/c.jsonl","line":7,"clock":"2:41 PM"}},{"id":3,"under":2,"label":"When","text":"Friday"}]}"#).unwrap());
        let t0 = Instant::now();
        t.update(&m, &HashSet::new(), &[], t0);
        let ctx = egui::Context::default();
        crate::panel::install_fonts(&ctx);
        let place = Place { left: 10.0, right: 230.0, top: 10.0, bottom: 590.0, at: Pos2::new(10.0, 100.0) };
        let frame = |t: &mut Tree, events: Vec<egui::Event>, at: u64| {
            let mut out = None;
            let mut all = ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, 600.0))), events, ..Default::default() }, |ui| {
                out = t.show(ui, place, t0 + Duration::from_millis(at)).map(|r| r.rect);
            });
            all.textures_delta.clear();
            out.unwrap()
        };
        let click = |t: &mut Tree, p: Pos2, button: egui::PointerButton, at: u64| {
            let press = |pressed| egui::Event::PointerButton { pos: p, button, pressed, modifiers: Default::default() };
            frame(t, vec![egui::Event::PointerMoved(p)], at);
            frame(t, vec![press(true)], at + 10);
            frame(t, vec![press(false)], at + 20);
            frame(t, vec![], at + 30);
        };
        frame(&mut t, vec![], 1000);
        let row = |n: f32| Pos2::new(120.0, 100.0 + PAD.y + 7.0 + 17.0 * n);
        let (left, right) = (egui::PointerButton::Primary, egui::PointerButton::Secondary);
        click(&mut t, row(1.0), left, 2000);
        assert_eq!(t.take_opened(), Some(Said { call: "/c.jsonl".into(), line: 7, clock: "2:41 PM".into() }));
        assert!(t.take_opened().is_none(), "once");
        click(&mut t, row(2.0), left, 2100);
        assert!(t.take_opened().is_none(), "a detail has no place of its own");
        // A click that closes the menu, or is on it, opens nothing.
        click(&mut t, row(1.0), right, 3000);
        click(&mut t, row(0.0), left, 3100);
        assert!(t.take_opened().is_none());
        click(&mut t, row(0.0), left, 3200);
        assert_eq!(t.take_opened().map(|s| s.line), Some(1));
    }

    #[test]
    fn a_task_that_waits_has_no_ring_and_its_words_stay_put_when_work_starts() {
        let mut m = Model::default();
        let mut t = Tree::default();
        let t0 = Instant::now();
        let event = |canoe: &str| Event::parse(&format!(r#"{{"type":"trace","open":true,"now":1,"items":[{{"id":1,"text":"Camping trip"}},{canoe},{{"id":3,"under":2,"label":"Needs","text":"Two seats"}},{{"id":4,"under":1,"text":"Rent bikes"}}]}}"#)).unwrap();
        m.apply(event(r#"{"id":2,"under":1,"text":"Reserve a canoe","task":true}"#));
        t.update(&m, &HashSet::new(), &[], t0);
        let (waits, rings) = drawn(&mut t, t0 + Duration::from_secs(2));
        assert_eq!((waits.len(), rings.len()), (4, 0), "{waits:?}");
        m.apply(event(r#"{"id":2,"under":1,"text":"Reserve a canoe","task":true,"working":true}"#));
        t.update(&m, &HashSet::new(), &[], t0 + Duration::from_secs(3));
        let (works, rings) = drawn(&mut t, t0 + Duration::from_secs(5));
        assert_eq!((&waits, rings.len()), (&works, 1), "nothing shifts");
        let canoe = works.iter().find(|w| w.0.contains("canoe")).unwrap().1;
        assert!((rings[0].y - canoe.y - 8.0).abs() < 1.0, "the ring is on its line");
    }

    #[test]
    fn a_request_comes_from_its_own_line_and_nothing_changes_while_the_user_talks() {
        let (mut m, mut t) = (Model::default(), Tree::default());
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        m.apply(Event::parse(r#"{"type":"trace","open":true,"now":1,"items":[{"id":1,"text":"Dinner"},{"id":2,"under":1,"text":"Find a recipe","task":true,"of":7,"working":true},{"id":3,"text":"Trip"},{"id":4,"under":3,"text":"Rent bikes","task":true,"of":8}]}"#).unwrap());
        t.update(&m, &HashSet::from([7]), &[], t0);
        assert_eq!(t.rows.iter().map(|r| r.item.id).collect::<Vec<_>>(), [3, 4], "neither the request that has its own line nor a topic of only that");
        t.hold = true;
        let handed = [(7, Vec2::new(36.0, 200.0))];
        t.update(&m, &HashSet::new(), &handed, at(1000));
        assert_eq!(t.rows.len(), 2);
        t.hold = false;
        t.update(&m, &HashSet::new(), &handed, at(1000));
        assert!(t.moving(at(1100)));
        let find = |t: &mut Tree, ms: u64| drawn(t, at(ms)).0.iter().find(|w| w.0 == "Find a recipe").unwrap().1;
        let there = find(&mut t, 4000);
        let from = find(&mut t, 1000 - 400);
        assert!((from.y - (90.0 + 200.0)).abs() < 1.0 && there.y < 200.0, "{from:?} to {there:?}");
    }

    #[test]
    fn a_task_worked_on_has_a_turning_ring_and_its_words_keep_their_colour() {
        let mut m = Model::default();
        let mut t = Tree::default();
        let t0 = Instant::now();
        let show = |m: &mut Model, a: &str, b: &str| m.apply(Event::parse(&format!(r#"{{"type":"trace","open":true,"now":null,"items":[{{"id":1,"text":"Find a campsite","task":true{a}}},{{"id":2,"text":"Reserve a canoe","task":true{b}}}]}}"#)).unwrap());
        // The bright quarters of the rings, as the points of each, and the
        // words in the accent colour, which there are none of.
        let look = |t: &mut Tree, now| {
            let (mut arcs, mut blue) = (vec![], vec![]);
            for s in shapes(t, now) {
                match s {
                    egui::Shape::Path(p) if p.points.len() == 9 => arcs.push(p.points),
                    egui::Shape::Text(g) if g.galley.job.sections.iter().any(|s| s.format.color == ACCENT) => blue.push(g.galley.text().trim().to_string()),
                    _ => {}
                }
            }
            (arcs, blue)
        };
        show(&mut m, r#","working":true"#, "");
        t.update(&m, &HashSet::new(), &[], t0);
        let at = |s: u64, ms: u64| t0 + Duration::from_secs(s) + Duration::from_millis(ms);
        let (a, blue) = look(&mut t, at(2, 0));
        let (b, _) = look(&mut t, at(2, 200));
        assert_eq!((a.len(), b.len(), blue), (1, 1, Vec::<String>::new()));
        assert!(a[0][0].distance(b[0][0]) > 3.0, "a quarter of a turn in 0.2 s");
        assert!(t.turning() && !t.moving(at(2, 0)));
        // The first is done, and the second is worked on.
        show(&mut m, r#","done":true"#, r#","working":true"#);
        t.update(&m, &HashSet::new(), &[], at(3, 0));
        let (arcs, blue) = look(&mut t, at(5, 0));
        assert_eq!((arcs.len(), blue), (1, vec![]));
        // It waits again.
        show(&mut m, r#","done":true"#, "");
        t.update(&m, &HashSet::new(), &[], at(6, 0));
        let (arcs, blue) = look(&mut t, at(8, 0));
        assert!(arcs.is_empty() && blue.is_empty() && !t.turning());
        assert!(drawn(&mut t, at(8, 0)).1.is_empty());
    }

    /// The lines that say what agents do, with where they are and the place of
    /// the brightest corner in them.
    fn lines(t: &mut Tree, now: Instant) -> Vec<(String, Pos2, usize, f32)> {
        let shapes = shapes(t, now);
        let faint = |g: &Galley| g.job.sections.iter().any(|s| s.format.color == FAINT);
        shapes
            .into_iter()
            .filter_map(|s| match s {
                egui::Shape::Text(g) if faint(&g.galley) => {
                    let corners = g.galley.rows.iter().flat_map(|r| r.visuals.mesh.vertices.iter());
                    let bright = corners.max_by_key(|v| v.color.r()).map_or(0.0, |v| v.pos.x);
                    Some((g.galley.text().to_string(), g.pos, g.galley.rows.len(), bright))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_long_task_says_on_one_line_what_its_agent_is_doing() {
        let (mut m, mut t) = (Model::default(), Tree::default());
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let list = |m: &mut Model, a: &str, b: &str| {
            m.apply(Event::parse(&format!(r#"{{"type":"trace","open":true,"now":1,"items":[{{"id":1,"text":"Find a campsite","task":true,"of":7{a}}},{{"id":2,"text":"Reserve a canoe","task":true,"of":8{b}}}]}}"#)).unwrap());
        };
        let does = |m: &mut Model, id: u32, text: &str| m.apply(Event::parse(&serde_json::json!({ "type": "doing", "id": id, "text": text }).to_string()).unwrap());
        let step = |m: &Model, t: &mut Tree, ms: u64| {
            t.update(m, &HashSet::new(), &[], at(ms));
            lines(t, at(ms))
        };
        const WORKS: &str = r#","working":true"#;
        list(&mut m, WORKS, WORKS);
        t.update(&m, &HashSet::new(), &[], t0);
        let first = lines(&mut t, at(300));
        assert_eq!(first.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), [STARTING, STARTING], "from the start of the work, before its agent has done anything");
        does(&mut m, 7, "Looking at the map");
        does(&mut m, 8, "Moving the very long and rather heavy green canoe over to the other side of the lake house");
        assert_eq!(step(&m, &mut t, 400)[0].0, "Looking at the map", "its first words come at once");
        t = Tree::default();
        t.update(&m, &HashSet::new(), &[], at(10_000));
        let two = step(&m, &mut t, 11_000);
        assert_eq!((two.len(), two[0].0.as_str(), two[0].2, two[1].2), (2, "Looking at the map", 1, 1), "each has its own, on one line");
        let words = drawn(&mut t, at(11_000)).0;
        let own = |text: &str| words.iter().find(|w| w.0 == text).unwrap().1;
        assert!((two[0].1 - own("Find a campsite") - Vec2::new(0.0, LINE)).length() < 0.6 && own("Reserve a canoe").y > two[0].1.y + 10.0, "directly under its words");

        // It changes in place, and not at once.
        does(&mut m, 7, "Comparing the prices");
        assert_eq!(step(&m, &mut t, 13_900)[0].0, "Looking at the map");
        assert_eq!(t.next(&m, at(13_900)), Some(Duration::from_millis(100)));
        let changed = step(&m, &mut t, 14_100);
        assert_eq!((changed[0].0.as_str(), changed[0].1), ("Comparing the prices", two[0].1));

        // The light goes on while nobody talks, and stands still while they do.
        let light = |t: &mut Tree, ms: u64| lines(t, at(ms))[0].3;
        let (a, b) = (light(&mut t, 14_900), light(&mut t, 15_300));
        assert_ne!(a, b);
        t.hold = true;
        let (a, b) = (light(&mut t, 15_400), light(&mut t, 15_900));
        assert_eq!(a, b);
        does(&mut m, 7, "Booking the pitch");
        assert_eq!(step(&m, &mut t, 25_000)[0].0, "Comparing the prices", "nor do the words change");
        // The work ends meanwhile: the words go at once, and nothing moves up yet.
        list(&mut m, r#","done":true"#, WORKS);
        let below = drawn(&mut t, at(25_000)).0.iter().find(|w| w.0 == "Reserve a canoe").unwrap().1;
        let left = step(&m, &mut t, 25_010);
        assert!(left.len() == 1 && left[0].0.starts_with("Moving") && t.take_went());
        assert_eq!(drawn(&mut t, at(25_900)).0.iter().find(|w| w.0 == "Reserve a canoe").unwrap().1, below);
        t.hold = false;
        step(&m, &mut t, 26_000);
        let up = drawn(&mut t, at(27_000)).0.iter().find(|w| w.0 == "Reserve a canoe").unwrap().1;
        assert!((below.y - up.y - STATUS).abs() < 0.6, "{below:?} {up:?}");

        // Waiting, stopped or needing an answer, a task is not being worked on.
        for state in ["", r#","frozen":true"#, r#","paused":true"#] {
            list(&mut m, "", WORKS);
            step(&m, &mut t, 28_000);
            list(&mut m, "", state);
            assert!(step(&m, &mut t, 28_100).is_empty(), "{state}");
            t = Tree::default();
            list(&mut m, "", WORKS);
            t.update(&m, &HashSet::new(), &[], t0);
        }
    }
}
