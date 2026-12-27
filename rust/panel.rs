//! Draws Steer as a small pill near the top of the screen.
//!
//! The pill is all of Steer that shows, and it is where Steer's voice and
//! words appear:
//!
//! - While you talk, a line on it rises and falls with the microphone's
//!   pitches and loudness, blue while you talk and green while Steer speaks.
//!   It wakes when the microphone rises above the room's own level, which the
//!   pill keeps learning.
//! - Behind it, a second line in dim green does the same with what the computer
//!   plays through its speakers, and is gone while nothing plays.
//! - Beside the line, one button turns the microphone off and on, a speaker
//!   turns Steer's speech off and on, and a gear
//!   opens the settings (see `settings.rs`), with a dot while something Steer
//!   needs is not connected.
//! - What Steer says or asks is written in a dark bubble beside it: a
//!   question stays until it is answered or its task moves on, anything else
//!   fades a few seconds after Steer has said it. With the speaker off,
//!   nothing is said and neither is written. A problem, such as the
//!   listener closing, shows the same way in red.
//! - The line's colour says its state: blue listening, amber while a question
//!   waits, grey while paused or muted, red when the listener has closed.
//! - A call turns the microphone off, and the bubble says so once. The line is
//!   dashed until the call is over or the microphone is turned on again.
//! - Hovering it says what Steer is doing; dragging it moves it; a right
//!   click opens its menu: Pause, or Resume while paused, then Show trace and
//!   Quit Steer, with Not a call above them while Steer takes the user to be
//!   on one. The menu closes on Escape, on a click anywhere else on the
//!   desktop, and four seconds after the pointer left it.
//! - The trace, a tree of what is being talked about, is the pill's body: it
//!   begins at the pill's edge, and the pill squares its corners there. It is
//!   drawn in a window of its own (see `trace_box.rs`).
//!
//! The window around the pill is transparent and lets clicks through
//! everywhere but the pill itself, and its menu while it shows;
//! `draw` returns those rectangles for main.rs to set as the window's input region.

use crate::events::{FINISHED_FOR, Model, Who};
use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use std::time::{Duration, Instant};

pub mod color {
    use eframe::egui::Color32;
    pub const SURFACE: Color32 = Color32::from_rgb(0x16, 0x19, 0x22);
    pub const TEXT: Color32 = Color32::from_rgb(0xe6, 0xe8, 0xee);
    pub const MUTED: Color32 = Color32::from_rgb(0xa3, 0xa8, 0xb6);
    pub const DIM: Color32 = Color32::from_rgb(0x6b, 0x70, 0x80);
    pub const LINE_STRONG: Color32 = Color32::from_rgb(0x36, 0x3b, 0x49);
    pub const ACCENT: Color32 = Color32::from_rgb(0x7a, 0xa2, 0xff);
    pub const OK: Color32 = Color32::from_rgb(0x5f, 0xcf, 0x8f);
    pub const ERR: Color32 = Color32::from_rgb(0xef, 0x6b, 0x6b);
    pub const BUSY: Color32 = Color32::from_rgb(0xf0, 0xb9, 0x52);
}
use color::*;

/// The window the pill lives in, in pixels. It is wide enough for a
/// bubble on either side, and the pill sits at its top middle.
pub const WINDOW: Vec2 = Vec2::new(980.0, 204.0);
/// Half the pill's width and height.
pub const HALF: Vec2 = Vec2::new(110.0, 17.0);
/// The pill's middle, from the window's top left, with room above it for the pulse.
pub const MIDDLE: Vec2 = Vec2::new(WINDOW.x / 2.0, 35.0);
/// The middle of the pill, for a window whose top left is at `at`.
pub fn center(at: Pos2) -> Pos2 {
    at + MIDDLE
}
/// The widest bubble, before its words wrap.
const BUBBLE_MAX_W: f32 = 320.0;
/// How many pitches the voice line is drawn through.
const BARS: usize = 27;
/// The voice line, from the pill's middle: its left end, its right end, where
/// it rests, and how far it goes up and down from there.
const WAVE: (f32, f32, f32, f32) = (-95.0, -34.0, 0.0, 11.0);
/// The loudness from which what is played raises its line, at the lowest pitch
/// and at the highest, and over how much more it reaches the top. Music and
/// voices hold less the higher the pitch, so less is asked for there.
const PLAYED_FROM: (f32, f32) = (0.24, 0.02);
const PLAYED_OVER: f32 = 0.45;
/// How much of the green its line keeps, to stay behind the voice line.
const PLAYED_DIM: f32 = 0.42;
/// The microphone's, the speaker's and the gear's middles, from the pill's.
const MIC_X: f32 = -12.0;
const SPEAKER_X: f32 = 18.0;
const GEAR_X: f32 = 48.0;
/// The number of open requests, at the pill's right end: its middle and size.
const NUMBER_X: f32 = 85.0;
const NUMBER: Vec2 = Vec2::new(32.0, 22.0);

/// The pill's own state between frames.
pub struct Circle {
    /// How far the line is raised at each pitch, 0 to 1, eased toward the
    /// newest loudness so it moves smoothly.
    bars: Vec<f32>,
    /// The same for what the computer plays.
    played: Vec<f32>,
    /// The room's own level when nobody talks, on the 0 to 1 loudness scale
    /// of scope::level: it follows the level down at once and up slowly.
    floor: f32,
    /// When a right click opened the menu, or the pointer was last on it.
    menu_shown: Option<Instant>,
    /// Whether that menu offers Not a call, settled as it opens so that no
    /// row moves under the pointer.
    menu_call: bool,
    /// Where that menu was last drawn, in the window.
    menu_rect: Option<Rect>,
    /// The desktop says the pointer is off the menu. The window's own word
    /// for it goes stale, as it hears nothing of a pointer that left it.
    menu_left: bool,
    /// When a second launch asked to show Steer, so the circle pulses once.
    pub pulse: Option<Instant>,
    /// The last annotation drawn and when it began fading out.
    last_note: Option<(Note, Instant)>,
    /// When the microphone last heard the user, and the number last shown
    /// with when it last grew.
    voiced: Option<Instant>,
    counted: (usize, Option<Instant>),
}

impl Default for Circle {
    fn default() -> Self {
        Circle { bars: vec![0.0; BARS], played: vec![0.0; BARS], floor: 0.3, menu_shown: None, menu_call: false, menu_rect: None, menu_left: false, pulse: None, last_note: None, voiced: None, counted: (0, None) }
    }
}

/// What the user did with the pill this frame.
#[derive(Default)]
pub struct Actions {
    pub quit: bool,
    /// The menu said that the call Steer is quiet for is none.
    pub not_a_call: bool,
    /// The microphone's button was clicked: on, or off.
    pub microphone: Option<bool>,
    /// The speaker was clicked: on, or off.
    pub speaker: Option<bool>,
    /// The menu asked to pause Steer, or to have it listen again.
    pub pause: Option<bool>,
    /// The menu asked to show the trace, or to hide it.
    pub show_trace: Option<bool>,
    /// The gear was clicked.
    pub settings: bool,
    /// The microphone hears the user.
    pub voice: bool,
    /// The left button went down on the pill: where a drag would start from.
    pub pressed: bool,
    /// The left button went down on the pill and moved: start moving the window.
    pub drag_started: bool,
    /// The drag ended: keep the window where it is.
    pub drag_stopped: bool,
    /// The parts of the window that take clicks, in window pixels.
    pub hit: Vec<Rect>,
}

/// Which way the bubble opens from the pill.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Side {
    Right,
    Left,
}

/// What the bubble beside the pill says.
#[derive(Clone, PartialEq, Debug)]
pub struct Note {
    pub text: String,
    pub kind: NoteKind,
    pub born: Instant,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum NoteKind {
    /// A question for the user: it stays until it is answered.
    Question,
    /// A request was carried out.
    Done,
    /// Something Steer said aloud.
    Said,
    /// Something went wrong.
    Problem,
    /// The hover's account of what Steer is doing.
    Status,
}

/// How long something Steer said stays after it was said: three seconds,
/// plus time to read it.
fn said_for(text: &str) -> Duration {
    Duration::from_millis(3000 + 55 * text.chars().count() as u64).min(Duration::from_secs(14))
}

/// A request in a few words, for a notice that is read at a glance.
fn brief(text: &str) -> String {
    const MOST: usize = 80;
    let text = text.trim().trim_end_matches('.');
    if text.chars().count() <= MOST {
        return text.into();
    }
    let cut: String = text.chars().take(MOST).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |c| c.0);
    format!("{}…", cut.trim_end_matches([',', ';', ':']))
}

/// What was done in the last moments, the newest three by name. Nothing while
/// the trace shows, which marks the request done itself.
fn done_note(model: &Model, now: Instant) -> Option<Note> {
    if model.trace_open {
        return None;
    }
    let fresh: Vec<_> = model.finished.iter().filter(|f| now.duration_since(f.1) < FINISHED_FOR).collect();
    let mut lines: Vec<String> = fresh.iter().rev().take(3).map(|f| format!("Done: {}", brief(&f.0))).collect();
    if fresh.len() > 3 {
        lines.push(format!("and {} more", fresh.len() - 3));
    }
    Some(Note { text: lines.join("\n"), kind: NoteKind::Done, born: fresh.last()?.1 })
}

/// The annotation to show now, from the session's state alone: for a few
/// seconds what was just done, unless the trace shows it, then a question, then a fresh problem, then what
/// Steer is saying or has just said.
pub fn note(model: &Model, now: Instant) -> Option<Note> {
    note_with(model, now, !crate::scope::SPEAKER.off())
}

/// The same, where `spoken` says whether the speaker is on: Steer's questions
/// and words are written only then.
fn note_with(model: &Model, now: Instant, spoken: bool) -> Option<Note> {
    if let Some(done) = done_note(model, now) {
        return Some(done);
    }
    if let Some(began) = model.call.filter(|t| now.duration_since(*t) < Duration::from_secs(5) && crate::scope::MIC.off()) {
        return Some(Note { text: ON_A_CALL.into(), kind: NoteKind::Status, born: began });
    }
    if let Some((_, text, born)) = model.question.as_ref().filter(|_| spoken) {
        return Some(Note { text: text.clone(), kind: NoteKind::Question, born: *born });
    }
    if let (Some(problem), Some(at)) = (&model.problem, model.problem_at) {
        if now.duration_since(at) < Duration::from_secs(8) || model.listener == "closed" {
            return Some(Note { text: problem.clone(), kind: NoteKind::Problem, born: at });
        }
    }
    if !spoken {
        return None;
    }
    let said = model.lines.iter().rev().find(|l| l.who == Who::Steer)?;
    let shown = model.speaking || now.duration_since(said.born) < said_for(&said.text);
    shown.then(|| Note { text: said.text.clone(), kind: NoteKind::Said, born: said.born })
}

impl Circle {
    pub fn menu_open(&self) -> bool {
        self.menu_shown.is_some()
    }

    /// Closes the menu on Escape, or on a press anywhere but on it or on the
    /// pill, which opens and closes it itself. `pointer` is where the desktop
    /// has the pointer, from the window's top left, and whether a button is down.
    pub fn dismiss(&mut self, pointer: Option<(Pos2, bool)>, escape: bool) {
        let on = |p: Pos2| self.menu_rect.is_some_and(|r| r.contains(p));
        self.menu_left = pointer.is_some_and(|(p, _)| !on(p));
        let away = pointer.is_some_and(|(p, down)| down && !on(p) && !Rect::from_center_size(center(Pos2::ZERO), 2.0 * HALF).contains(p));
        if escape || away {
            self.menu_shown = None;
        }
    }
}

/// The menu's way out of a call that is none.
const NOT_A_CALL: &str = "Not a call";

const QUIT: &str = "Quit Steer";

/// The menu's rows, from the top; Pause stays first whatever else is offered.
/// Pause is the microphone's button by another name, and reads Resume while
/// the microphone is off.
fn menu_rows(model: &Model, call: bool, muted: bool) -> Vec<&'static str> {
    let mut rows = vec![if muted { "Resume" } else { "Pause" }];
    if call {
        rows.push(NOT_A_CALL);
    }
    rows.extend([if model.trace_open { "Hide trace" } else { "Show trace" }, QUIT]);
    rows
}

/// What the bubble says as a call begins, and on hover while the microphone is off for it.
const ON_A_CALL: &str = "On a call · microphone off";

/// The hover's words: the listener's state, then what is being worked on.
fn status_note(model: &Model) -> String {
    let state = match model.listener.as_str() {
        _ if crate::scope::MIC.off() && model.call.is_some() => ON_A_CALL,
        _ if crate::scope::MIC.off() || model.paused => "Not listening · say “come back”",
        "closed" => "Not listening",
        "reconnecting" => "Reconnecting",
        "connecting" => "Connecting",
        _ if model.call.is_some() => "On a call · listening",
        _ => "Listening",
    };
    let working: Vec<&str> = model.tasks.iter().filter(|t| t.status == "working").map(|t| t.text.as_str()).collect();
    let held: Vec<&str> = model.tasks.iter().filter(|t| t.status == "held").map(|t| t.text.as_str()).collect();
    let mut lines = vec![state.to_string()];
    for t in working.iter().take(3) {
        lines.push(format!("Working: {t}"));
    }
    if working.len() > 3 {
        lines.push(format!("and {} more", working.len() - 3));
    }
    for t in held.iter().take(2) {
        lines.push(format!("Needs you: {t}"));
    }
    let done = model.trace.iter().filter(|i| i.review).count();
    if done > 0 {
        lines.push(format!("{done} done, to clear in the trace"));
    }
    if working.is_empty() && held.is_empty() && done == 0 {
        let waiting = model.count("waiting");
        lines.push(if waiting > 0 { format!("{waiting} waiting") } else { "Nothing to do".into() });
    }
    lines.join("\n")
}

pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

pub fn fade(a: Color32, p: f32) -> Color32 {
    let p = p.clamp(0.0, 1.0);
    Color32::from_rgba_unmultiplied(a.r(), a.g(), a.b(), (a.a() as f32 * p).round() as u8)
}

pub fn sans(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

/// The room's level, learned: it drops to a quieter level at once, and
/// rises toward a louder one by a small step a second, so talking barely
/// moves it but a fan turned on is learned within a few seconds.
pub fn follow_floor(floor: f32, level: f32, dt: f32) -> f32 {
    if level < floor {
        level
    } else {
        (floor + 0.04 * dt).min(level)
    }
}

/// Moves each bar toward its band's loudness: up fast and down slowly. `from`
/// is the loudness that raises it at a pitch, 0 the lowest and 1 the highest,
/// and `over` how much more takes it to the top.
fn ease_bars(bars: &mut [f32], bands: &[f32], from: impl Fn(f32) -> f32, over: f32, dt: f32) {
    let last = bars.len().max(2) as f32 - 1.0;
    for (i, (bar, band)) in bars.iter_mut().zip(bands).enumerate() {
        let want = ((band - from(i as f32 / last)) / over).clamp(0.0, 1.0);
        let rate = if want > *bar { 30.0 } else { 9.0 };
        *bar += (want - *bar) * (1.0 - (-dt * rate).exp());
    }
}

/// A round button on the pill, lit while hovered or `on`. Returns its color as well.
fn round_button(ui: &egui::Ui, name: &str, at: Pos2, on: bool) -> (egui::Response, Color32) {
    let r = Rect::from_center_size(at, Vec2::new(28.0, 26.0));
    let press = ui.interact(r, egui::Id::unique(name), Sense::click());
    let lit = press.hovered() || on;
    if lit {
        ui.painter().rect_filled(r, CornerRadius::same(13), Color32::from_rgb(0x26, 0x2a, 0x36));
    }
    if press.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    (press, if lit { TEXT } else { MUTED })
}

/// The microphone, with a line struck through it as far as `off`, 0 to 1.
fn draw_mic(painter: &egui::Painter, c: Pos2, off: f32, color: Color32) {
    let line = Stroke::new(1.6, color);
    let body = Rect::from_center_size(c + Vec2::new(0.0, -2.5), Vec2::new(4.8, 8.4));
    painter.rect_stroke(body, CornerRadius::same(2), line, egui::StrokeKind::Middle);
    let cup = (0..=12).map(|i| c + Vec2::new(0.0, -0.8) + 4.8 * Vec2::angled(std::f32::consts::PI * i as f32 / 12.0)).collect();
    painter.line(cup, line);
    painter.line_segment([c + Vec2::new(0.0, 4.0), c + Vec2::new(0.0, 6.4)], line);
    if off > 0.0 {
        let from = c + Vec2::new(-5.8, -5.8);
        painter.line_segment([from, from + Vec2::splat(11.6) * off], line);
    }
}

/// The speaker, sounding, or struck through as far as `off`, 0 to 1.
fn draw_speaker(painter: &egui::Painter, c: Pos2, off: f32, color: Color32) {
    let line = Stroke::new(1.5, color);
    let at = |x: f32, y: f32| c + Vec2::new(x, y);
    let cone = vec![at(-6.0, -2.4), at(-3.4, -2.4), at(0.2, -5.6), at(0.2, 5.6), at(-3.4, 2.4), at(-6.0, 2.4)];
    painter.add(egui::Shape::closed_line(cone, line));
    for r in [3.2, 6.0] {
        let wave = (0..=8).map(|i| at(0.6, 0.0) + r * Vec2::angled(std::f32::consts::FRAC_PI_4 * (i as f32 / 4.0 - 1.0))).collect();
        painter.line(wave, line);
    }
    if off > 0.0 {
        let from = at(-6.2, -6.2);
        painter.line_segment([from, from + Vec2::splat(12.4) * off], line);
    }
}

/// The gear, turned by `turn` radians.
fn draw_gear(painter: &egui::Painter, c: Pos2, turn: f32, color: Color32) {
    let line = Stroke::new(1.5, color);
    // Eight teeth: the edge goes between two radii, with a short slope between.
    let edge = (0..160)
        .map(|i| {
            let a = std::f32::consts::TAU * i as f32 / 160.0;
            let tooth = ((a * 8.0).cos() * 2.2).clamp(-1.0, 1.0);
            c + (5.7 + 1.0 * tooth) * Vec2::angled(a + turn)
        })
        .collect();
    painter.add(egui::Shape::closed_line(edge, line));
    painter.circle_stroke(c, 2.1, line);
}

/// These heights around their average, -1 to 1: what is louder than the average
/// goes up and what is quieter goes down, and the furthest of them goes as far
/// as the loudest is loud. Silence is flat.
fn around(heights: &[f32]) -> Vec<f32> {
    let mean = heights.iter().sum::<f32>() / heights.len() as f32;
    let top = heights.iter().fold(0.0f32, |a, b| a.max(*b));
    let far = heights.iter().fold(0.0f32, |a, b| a.max((b - mean).abs()));
    heights.iter().map(|h| if far > 0.001 { (h - mean) / far * top } else { 0.0 }).collect()
}

/// The voice line through these heights: a smooth curve that goes up and down
/// from a resting line in the pill's middle, brightest halfway along.
fn draw_wave(painter: &egui::Painter, center: Pos2, heights: &[f32], color: Color32) {
    let (left, right, rest, rise) = WAVE;
    let heights = around(heights);
    let last = heights.len() - 1;
    let at = |i: usize| center + Vec2::new(left + (right - left) * i as f32 / last as f32, rest - rise * heights[i]);
    let mut points = vec![at(0)];
    for i in 1..last {
        let (from, over, to) = (*points.last().unwrap(), at(i), at(i) + (at(i + 1) - at(i)) / 2.0);
        for k in 1..=4 {
            let t = k as f32 / 4.0;
            points.push(from.lerp(over, t).lerp(over.lerp(to, t), t));
        }
    }
    points.push(at(last));
    let (middle, half) = (center.x + (left + right) / 2.0, (right - left) / 2.0);
    let shade = move |p: Pos2| SURFACE.lerp_to_gamma(color, 1.0 - 0.55 * ((p.x - middle) / half).abs().min(1.0));
    for p in [points[0], *points.last().unwrap()] {
        painter.circle_filled(p, 0.9, shade(p));
    }
    painter.add(egui::epaint::PathShape::line(points, egui::epaint::PathStroke::new_uv(1.9, move |_, p| shade(p))));
}

/// Draws the pill and its bubble, and reads the pointer on it. `settings` is
/// whether that window is open, `missing` whether something in it is needed, and
/// `open` how many requests are not done.
/// `join` is how much of the panel shows on the pill, 0 to 1, negative when it
/// is over the pill.
pub fn draw(ui: &mut egui::Ui, model: &Model, s: &mut Circle, side: Side, settings: bool, missing: bool, open: usize, join: f32) -> Actions {
    let ctx = ui.ctx().clone();
    let now = Instant::now();
    let mut actions = Actions::default();
    let painter = ui.painter().clone();
    let center = center(Pos2::ZERO);
    let dt = ctx.input(|i| i.stable_dt).min(0.1);

    // The pill takes the pointer: a drag moves it, a right click opens its
    // menu. Its buttons, asked after it, take theirs first.
    let pill = Rect::from_center_size(center, 2.0 * HALF);
    actions.hit.push(pill);
    let response = ui.interact(pill, egui::Id::unique("steer-circle"), Sense::click_and_drag());
    if response.hovered() && ui.input(|i| i.pointer.primary_pressed()) {
        actions.pressed = true;
    }
    if response.drag_started_by(egui::PointerButton::Primary) {
        actions.drag_started = true;
    }
    if response.drag_stopped() {
        actions.drag_stopped = true;
    }

    let off = model.listener == "closed";
    let paused = model.paused;
    // Not listening, whether told so or off for a call: the microphone shows off.
    let muted = crate::scope::MIC.off() || paused;
    let silent = crate::scope::SPEAKER.off();
    // Off for a call; turned on again there, it hears as ever.
    let on_call = model.call.is_some() && !off && muted;

    // How far the line is raised: a spectrum analyser while the microphone is above the room.
    let level = crate::scope::HEARD.level();
    // Silence put in the microphone's place says nothing of the room.
    if level > 0.0 && !muted {
        s.floor = follow_floor(s.floor, level, dt);
    }
    let hearing = !paused && !off && !muted && level > s.floor + 0.07;
    if hearing {
        s.voiced = Some(now);
    }
    actions.voice = hearing;
    let bands = if hearing { crate::scope::HEARD.bands(BARS) } else { vec![0.0; BARS] };
    let floor = s.floor;
    ease_bars(&mut s.bars, &bands, |_| floor, 0.45, dt);
    // The number waits to light up until the user is quiet.
    let talking = s.voiced.is_some_and(|t| t.elapsed() < Duration::from_millis(600));
    // The speakers' line has no room to rise above: silence there is silence.
    ease_bars(&mut s.played, &crate::scope::PLAYED.bands(BARS), |pitch| egui::lerp(PLAYED_FROM.0..=PLAYED_FROM.1, pitch), PLAYED_OVER, dt);
    let playing = s.played.iter().any(|b| *b > 0.01);
    let raised = playing || s.bars.iter().any(|b| *b > 0.01);

    // A second launch of Steer pulses the pill once, so it can be found.
    if let Some(p) = s.pulse {
        let t = p.elapsed().as_secs_f32() / 0.9;
        if t < 1.0 {
            let ring = pill.expand(3.0 + 13.0 * ease_out(t));
            painter.rect_stroke(ring, CornerRadius::same((ring.height() / 2.0) as u8), Stroke::new(2.0, fade(ACCENT, 1.0 - t)), egui::StrokeKind::Middle);
        } else {
            s.pulse = None;
        }
    }

    // With the panel on it, the pill is the head of one element: its corners
    // on that side go square, and it casts no shadow on its own body.
    let (r, square) = (HALF.y, (HALF.y * (1.0 - join.abs())) as u8);
    let round = if join > 0.0 {
        CornerRadius { nw: r as u8, ne: r as u8, sw: square, se: square }
    } else {
        CornerRadius { nw: square, ne: square, sw: r as u8, se: r as u8 }
    };
    let hover = response.hovered() || response.dragged();
    painter.rect_filled(pill.expand(1.5).translate(Vec2::new(0.0, 1.5)), CornerRadius::same(18), Color32::from_black_alpha((90.0 * (1.0 - join.abs())) as u8));
    painter.rect_filled(pill, round, SURFACE);
    painter.rect_stroke(pill, round, Stroke::new(1.0, if hover { DIM } else { LINE_STRONG }), egui::StrokeKind::Inside);

    // The line's color is what the pill has to say of Steer.
    let you = model.heard_at.is_some_and(|t| t.elapsed() < Duration::from_millis(900));
    let color = if off {
        ERR
    } else if model.tasks.iter().any(|t| t.status == "held") || model.question.is_some() {
        BUSY
    } else if paused || muted {
        DIM
    } else if model.speaking && !you && !silent {
        OK
    } else {
        ACCENT
    };
    if playing {
        // Fading in and out with its height, so it never lies flat behind the voice line.
        let top = s.played.iter().fold(0.0f32, |a, b| a.max(*b));
        draw_wave(&painter, center, &s.played, SURFACE.lerp_to_gamma(OK, PLAYED_DIM * (top * 6.0).min(1.0)));
    }
    if on_call {
        // Dashes: the microphone is off for the call, and comes back after it.
        let (left, right, rest, _) = WAVE;
        let line = [center + Vec2::new(left, rest), center + Vec2::new(right, rest)];
        painter.extend(egui::Shape::dashed_line(&line, Stroke::new(1.9, color), 6.0, 5.0));
    } else {
        draw_wave(&painter, center, &s.bars, color);
    }

    let at = center + Vec2::new(MIC_X, 0.0);
    let (mic, tint) = round_button(ui, "steer-mic", at, false);
    let struck = ctx.animate_bool_with_time(egui::Id::unique("steer-mic-off"), muted, 0.18);
    draw_mic(&painter, at, struck, if muted { ERR } else { tint });
    if mic.clicked() {
        actions.microphone = Some(muted);
    }
    let at = center + Vec2::new(SPEAKER_X, 0.0);
    let (speaker, tint) = round_button(ui, "steer-speaker", at, false);
    let struck = ctx.animate_bool_with_time(egui::Id::unique("steer-speaker-off"), silent, 0.18);
    draw_speaker(&painter, at, struck, if silent { ERR } else { tint });
    if speaker.clicked() {
        actions.speaker = Some(silent);
    }
    let at = center + Vec2::new(GEAR_X, 0.0);
    let (gear, tint) = round_button(ui, "steer-gear", at, settings);
    let turn = ctx.animate_bool_with_time(egui::Id::unique("steer-gear-open"), settings, 0.25);
    draw_gear(&painter, at, ease_out(turn) * std::f32::consts::FRAC_PI_4, tint);
    if missing {
        painter.circle_filled(at + Vec2::new(7.5, -7.0), 3.5, BUSY);
    }
    actions.settings = gear.clicked();
    if [&response, &mic, &speaker, &gear].iter().any(|r| r.secondary_clicked()) {
        s.menu_shown = if s.menu_shown.is_some() { None } else { Some(now) };
        s.menu_call = model.call.is_some();
    }
    let label = match (mic.hovered(), gear.hovered()) {
        (true, _) if muted => Some("Turn the microphone on".to_string()),
        (true, _) => Some("Turn the microphone off".into()),
        _ if speaker.hovered() => Some(if silent { "Turn Steer's speech on" } else { "Turn Steer's speech off" }.into()),
        (_, true) => Some(if missing { "Settings · something is not connected" } else { "Settings" }.into()),
        _ => hover.then(|| status_note(model)),
    };

    // The number counts the lines of the trace that are not done, and folds them
    // away or out again. It lights up for a moment when it grows.
    if open > s.counted.0 {
        s.counted.1 = Some(now);
    }
    s.counted.0 = open;
    let r = Rect::from_center_size(center + Vec2::new(NUMBER_X, 0.0), NUMBER);
    let press = ui.interact(r, egui::Id::unique("steer-number"), Sense::click());
    if press.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if press.clicked() {
        actions.show_trace = Some(!model.trace_open);
    }
    let new = s.counted.1.filter(|_| !talking).map_or(0.0, |t| 1.0 - ease_out(t.elapsed().as_secs_f32() / 0.6));
    let rest = if press.hovered() { Color32::from_rgb(0x34, 0x3a, 0x4a) } else { Color32::from_rgb(0x26, 0x2a, 0x36) };
    painter.rect_filled(r, CornerRadius::same(11), rest.lerp_to_gamma(DIM, new));
    painter.text(r.center(), egui::Align2::CENTER_CENTER, open.to_string(), bold(11.0), TEXT);

    // The bubble: the session's note, or on hover what Steer is doing.
    let current = note(model, now).or_else(|| label.map(|text| Note { text, kind: NoteKind::Status, born: now - Duration::from_secs(1) }));
    match (&current, &s.last_note) {
        (Some(n), _) => s.last_note = Some((n.clone(), now)),
        (None, Some((_, gone))) if gone.elapsed() > Duration::from_millis(400) => s.last_note = None,
        _ => {}
    }
    if let Some((n, last_seen)) = &s.last_note {
        let enter = if n.kind == NoteKind::Status { 1.0 } else { ease_out(n.born.elapsed().as_secs_f32() / 0.22) };
        let leave = if current.is_some() { 1.0 } else { 1.0 - last_seen.elapsed().as_secs_f32() / 0.3 };
        bubble(ui, &painter, center, side, n, (enter * leave).clamp(0.0, 1.0));
    }
    // The menu, under the pill, until four seconds after the pointer left it.
    if let Some(at) = s.menu_shown {
        if at.elapsed() > Duration::from_secs(4) {
            s.menu_shown = None;
        } else {
            let rows = menu_rows(model, s.menu_call, muted);
            let rect = Rect::from_min_size(Pos2::new(center.x - menu_size(rows.len()).x / 2.0, center.y + 24.0), menu_size(rows.len()));
            actions.hit.push(rect);
            s.menu_rect = Some(rect);
            let (hovered, clicked) = menu(ui, "steer-menu", rect, &rows);
            if hovered && !s.menu_left {
                s.menu_shown = Some(now);
            }
            if let Some(i) = clicked {
                s.menu_shown = None;
                match rows[i] {
                    "Pause" | "Resume" => actions.pause = Some(!muted),
                    NOT_A_CALL => actions.not_a_call = true,
                    QUIT => actions.quit = true,
                    _ => actions.show_trace = Some(!model.trace_open),
                }
            }
        }
    }

    let moving = raised
        || s.menu_shown.is_some()
        || s.counted.1.is_some_and(|t| t.elapsed() < Duration::from_millis(700))
        || s.pulse.is_some()
        || s.last_note.as_ref().is_some_and(|(n, seen)| n.born.elapsed() < Duration::from_millis(300) || seen.elapsed() < Duration::from_millis(400))
        || response.dragged();
    // While still, the pill still looks at the microphone often enough for the
    // line to rise the moment you speak.
    ctx.request_repaint_after(Duration::from_millis(if moving {
        16
    } else {
        60
    }));
    actions
}

const MENU_ROW: Vec2 = Vec2::new(150.0, 32.0);

pub fn menu_size(rows: usize) -> Vec2 {
    Vec2::new(MENU_ROW.x + 10.0, MENU_ROW.y * rows as f32 + 10.0)
}

/// Draws a menu over everything else in its window. Returns whether the
/// pointer is on one of its rows, and the row clicked.
pub fn menu(ui: &egui::Ui, id: &str, rect: Rect, rows: &[&str]) -> (bool, Option<usize>) {
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique(id)));
    painter.rect_filled(rect.translate(Vec2::new(0.0, 3.0)), CornerRadius::same(10), Color32::from_black_alpha(80));
    painter.rect_filled(rect, CornerRadius::same(10), SURFACE);
    painter.rect_stroke(rect, CornerRadius::same(10), Stroke::new(1.0, LINE_STRONG), egui::StrokeKind::Inside);
    let (mut hovered, mut clicked) = (false, None);
    for (i, words) in rows.iter().enumerate() {
        let r = Rect::from_min_size(rect.min + Vec2::new(5.0, 5.0 + MENU_ROW.y * i as f32), MENU_ROW);
        let on = ui.interact(r, egui::Id::unique((id, i)), Sense::click());
        if on.hovered() {
            hovered = true;
            painter.rect_filled(r, CornerRadius::same(6), Color32::from_rgb(0x26, 0x2b, 0x38));
        }
        let galley = painter.layout_no_wrap(words.to_string(), sans(15.0), TEXT);
        painter.galley(Pos2::new(r.left() + 12.0, r.center().y - galley.size().y / 2.0), galley, TEXT);
        if on.clicked() {
            clicked = Some(i);
        }
    }
    (hovered, clicked)
}

/// The dark bubble beside the pill, its words wrapped, opening to `side`.
fn bubble(ui: &egui::Ui, painter: &egui::Painter, center: Pos2, side: Side, n: &Note, a: f32) -> Rect {
    let (font, color) = match n.kind {
        NoteKind::Question => (bold(15.0), TEXT),
        NoteKind::Problem => (sans(14.0), Color32::from_rgb(0xff, 0xc4, 0xc4)),
        NoteKind::Said | NoteKind::Done => (sans(14.0), TEXT),
        NoteKind::Status => (sans(13.0), MUTED),
    };
    let galley = ui.fonts_mut(|f| f.layout(n.text.clone(), font, fade(color, a), BUBBLE_MAX_W));
    let pad = Vec2::new(11.0, 7.0);
    let size = galley.size() + pad * 2.0;
    let gap = HALF.x + 10.0 + 4.0 * (1.0 - a);
    let top = (center.y - 15.0).max(2.0);
    let min = match side {
        Side::Right => Pos2::new(center.x + gap, top),
        Side::Left => Pos2::new(center.x - gap - size.x, top),
    };
    let rect = Rect::from_min_size(min, size);
    painter.rect_filled(rect.translate(Vec2::new(0.0, 2.0)), CornerRadius::same(10), Color32::from_black_alpha((70.0 * a) as u8));
    painter.rect_filled(rect, CornerRadius::same(10), fade(Color32::from_rgba_unmultiplied(0x16, 0x19, 0x22, 240), a));
    let edge = match n.kind {
        NoteKind::Question => BUSY,
        NoteKind::Problem => ERR,
        NoteKind::Done => OK,
        _ => LINE_STRONG,
    };
    painter.rect_stroke(rect, CornerRadius::same(10), Stroke::new(1.0, fade(edge, a)), egui::StrokeKind::Inside);
    painter.galley(rect.min + pad, galley, fade(color, a));
    rect
}

/// Loads the desktop's own sans-serif, Noto Sans, when it is installed; the
/// circle otherwise falls back to egui's built-in fonts.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let dir = "/usr/share/fonts/truetype";
    let load = |path: &str| std::fs::read(format!("{dir}/{path}")).ok();
    let mut add = |name: &str, path: &str, family: FontFamily| {
        if let Some(bytes) = load(path) {
            fonts.font_data.insert(name.into(), egui::FontData::from_owned(bytes).into());
            fonts.families.entry(family).or_default().insert(0, name.into());
        }
    };
    add("noto", "noto/NotoSans-Regular.ttf", FontFamily::Proportional);
    add("noto-bold", "noto/NotoSans-Bold.ttf", FontFamily::Name("bold".into()));
    if let Some(bytes) = load("dejavu/DejaVuSans.ttf") {
        fonts.font_data.insert("dejavu".into(), egui::FontData::from_owned(bytes).into());
        fonts.families.entry(FontFamily::Proportional).or_default().push("dejavu".into());
    }
    let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let family = fonts.families.entry(FontFamily::Name("bold".into())).or_default();
    for f in &fallback {
        if !family.contains(f) {
            family.push(f.clone());
        }
    }
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::Event;

    fn feed(m: &mut Model, lines: &[&str]) {
        for l in lines {
            m.apply(Event::parse(l).unwrap());
        }
    }

    #[test]
    fn the_line_goes_up_and_down_from_the_middle_and_lies_flat_in_silence() {
        assert_eq!(around(&[0.0; 4]), [0.0; 4]);
        let one = around(&[0.0, 0.8, 0.0, 0.0]);
        assert!((one[1] - 0.8).abs() < 1e-5 && one[0] < 0.0, "{one:?}");
        for h in [around(&[0.1, 0.9, 0.5, 1.0]), one] {
            assert!(h.iter().sum::<f32>().abs() < 1e-5 && h.iter().all(|v| v.abs() <= 1.0), "{h:?}");
        }
    }

    #[test]
    fn a_question_outranks_what_steer_said_and_said_words_fade() {
        let mut m = Model::default();
        feed(&mut m, &[r#"{"type":"voice","state":"speaking","text":"Opened the budget."}"#]);
        let n = note(&m, Instant::now()).unwrap();
        assert_eq!((n.kind, n.text.as_str()), (NoteKind::Said, "Opened the budget."));
        feed(&mut m, &[r#"{"type":"voice","state":"spoken"}"#]);
        assert!(note(&m, Instant::now()).is_some(), "it stays a moment after it was said");
        assert!(note(&m, Instant::now() + Duration::from_secs(20)).is_none(), "then it is gone");
        feed(&mut m, &[r#"{"type":"ask","text":"Which file?"}"#]);
        assert_eq!(note(&m, Instant::now() + Duration::from_secs(60)).unwrap().kind, NoteKind::Question);
    }

    #[test]
    fn with_the_speaker_off_nothing_steer_says_is_written() {
        let mut m = Model::default();
        feed(&mut m, &[r#"{"type":"voice","state":"speaking","text":"Opened the budget."}"#]);
        assert_eq!(note_with(&m, Instant::now(), false), None);
        feed(&mut m, &[r#"{"type":"ask","text":"Which file?"}"#]);
        assert_eq!(note_with(&m, Instant::now(), false), None);
        assert_eq!(note_with(&m, Instant::now(), true).unwrap().text, "Which file?");
    }

    #[test]
    fn a_finished_request_is_told_of_briefly_and_once() {
        let mut m = Model::default();
        let list = |a: &str, b: &str| format!(r#"{{"type":"list","tasks":[{{"id":1,"text":"Reserve a canoe","status":"{a}"}},{{"id":2,"text":"Buy a tent","status":"{b}"}}],"current":null}}"#);
        feed(&mut m, &[&list("done", "working")]);
        assert_eq!(note(&m, Instant::now()), None, "done before Steer started");
        feed(&mut m, &[r#"{"type":"ask","text":"Which tent?"}"#, &list("done", "done"), &list("done", "done")]);
        let n = note(&m, Instant::now()).unwrap();
        assert_eq!((n.kind, n.text.as_str()), (NoteKind::Done, "Done: Buy a tent"));
        let later = Instant::now() + FINISHED_FOR;
        assert_eq!(note(&m, later).unwrap().kind, NoteKind::Question, "the question is back after it");
        let long = brief(&"a coral reef, ".repeat(20));
        assert!(long.chars().count() <= 81 && long.ends_with("coral…"), "{long}");
        feed(&mut m, &[r#"{"type":"trace","open":false,"now":null,"items":[{"id":1,"text":"Buy a tent","task":true,"done":true,"review":true}]}"#]);
        assert!(status_note(&m).contains("1 done, to clear"));
    }

    #[test]
    fn a_finished_request_is_told_beside_the_pill_only_while_the_trace_is_hidden() {
        let list = |s: &str| format!(r#"{{"type":"list","tasks":[{{"id":1,"text":"Buy a tent","status":"{s}"}}],"current":null}}"#);
        let trace = |open: bool| format!(r#"{{"type":"trace","open":{open},"now":null,"items":[{{"id":1,"text":"Buy a tent","task":true,"done":true,"review":true}}]}}"#);
        let mut m = Model::default();
        feed(&mut m, &[&list("working"), &trace(true), &list("done")]);
        let now = Instant::now();
        assert_eq!(note_with(&m, now, true), None, "the trace marks it done");
        assert_eq!(note_with(&m, now, false), None);
        feed(&mut m, &[&trace(false)]);
        assert_eq!(note_with(&m, now, false).unwrap().text, "Done: Buy a tent");

        // Everything else is told with the trace showing, and at once.
        feed(&mut m, &[&trace(true), r#"{"type":"voice","state":"speaking","text":"It is in the cart."}"#]);
        assert_eq!(note_with(&m, now, true).unwrap().kind, NoteKind::Said);
        feed(&mut m, &[r#"{"type":"ask","text":"Which tent?"}"#]);
        assert_eq!(note_with(&m, now, true).unwrap().kind, NoteKind::Question);
        (m.problem, m.problem_at) = (Some("The microphone is gone".into()), Some(now));
        assert_eq!(note_with(&m, now, false).unwrap().kind, NoteKind::Problem);
    }

    #[test]
    fn pause_is_the_menus_first_row_and_reads_resume_while_paused() {
        let m = Model::default();
        assert_eq!(menu_rows(&m, false, false), ["Pause", "Show trace", "Quit Steer"]);
        assert_eq!(menu_rows(&m, true, false), ["Pause", "Not a call", "Show trace", "Quit Steer"]);
        assert_eq!(menu_rows(&m, true, true), ["Resume", "Not a call", "Show trace", "Quit Steer"], "with the microphone off");
        assert_eq!(note(&m, Instant::now()), None, "pausing puts no words beside the pill");
        assert!(center(Pos2::ZERO).y + 24.0 + menu_size(4).y <= WINDOW.y, "all rows fit in the window");
    }

    #[test]
    fn a_click_on_the_microphone_asks_for_it_off_once() {
        let (ctx, mut circle) = (egui::Context::default(), Circle::default());
        let model = Model::default();
        let at = center(Pos2::ZERO) + Vec2::new(MIC_X, 0.0);
        let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let asked: Vec<Option<bool>> = [vec![], vec![egui::Event::PointerMoved(at)], vec![press(true)], vec![press(false)], vec![]]
            .into_iter()
            .map(|events| {
                let mut actions = Actions::default();
                let mut all = ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 600.0))), events, ..Default::default() }, |ui| {
                    actions = draw(ui, &model, &mut circle, Side::Right, false, false, 0, 0.0);
                });
                all.textures_delta.clear();
                actions.microphone
            })
            .collect();
        assert_eq!(asked, [None, None, None, Some(false), None]);
    }

    #[test]
    fn the_buttons_and_the_number_fit_side_by_side_in_the_pill() {
        let middles = [WAVE.1 - 14.0, MIC_X, SPEAKER_X, GEAR_X];
        assert!(middles.windows(2).all(|w| w[1] - w[0] >= 8.0));
        assert!(GEAR_X + 14.0 < NUMBER_X - NUMBER.x / 2.0 && NUMBER_X + NUMBER.x / 2.0 < HALF.x);
    }

    #[test]
    fn silence_from_the_speakers_raises_nothing() {
        let mut bars = vec![0.0; BARS];
        let from = |pitch| egui::lerp(PLAYED_FROM.0..=PLAYED_FROM.1, pitch);
        ease_bars(&mut bars, &[0.0; BARS], from, PLAYED_OVER, 0.1);
        assert!(bars.iter().all(|b| *b == 0.0));
        ease_bars(&mut bars, &[0.4; BARS], from, PLAYED_OVER, 0.1);
        assert!(bars[0] > 0.1 && bars[BARS - 1] > bars[0]);
    }

    #[test]
    fn the_room_level_is_learned_down_at_once_and_up_slowly() {
        assert_eq!(follow_floor(0.4, 0.3, 0.016), 0.3);
        let after_a_word = (0..30).fold(0.3, |f, _| follow_floor(f, 0.7, 0.016));
        assert!(after_a_word < 0.33, "{after_a_word}");
        let after_a_fan = (0..300).fold(0.3, |f, _| follow_floor(f, 0.45, 0.016));
        assert!((after_a_fan - 0.45).abs() < 0.01, "{after_a_fan}");
    }
}
