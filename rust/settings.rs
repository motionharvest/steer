//! The settings window, opened by the gear on the pill: one row for each
//! service Steer uses, with a key to paste or a plan to sign in to.
//!
//! It is an ordinary window that takes the keyboard, drawn without a title
//! bar. It is as tall as what it shows, and is dragged by its heading. Whatever
//! waits for an answer runs on a thread of its own (see `connect.rs`); what a
//! row shows is what was last found out.

use crate::keys::{self, From, Service};
use crate::panel::color::*;
use crate::panel::{bold, sans};
use crate::{connect, tools, x11};
use eframe::egui::{self, vec2, Color32, CornerRadius, FontId, Id, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2, ViewportCommand};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TITLE: &str = "Steer settings";
const WIDTH: f32 = 380.0;
/// Room round the box for its shadow.
const EDGE: f32 = 14.0;
const PAD: f32 = 16.0;
const ROW: f32 = 56.0;
/// The tallest the window gets, which is kept on the screen as it opens.
const TALLEST: f32 = 720.0;
const FIELD: Color32 = Color32::from_rgb(0x0f, 0x11, 0x18);
const LINE: Color32 = Color32::from_rgb(0x26, 0x2a, 0x36);
const OVER: Color32 = Color32::from_rgb(0x1e, 0x22, 0x2d);

/// The services Steer works with now. OpenAI is one only while some work goes
/// to Codex.
fn used() -> impl Iterator<Item = Service> {
    Service::ALL.into_iter().filter(|s| *s != Service::OpenAi || crate::size::uses_codex())
}

fn does(s: Service) -> &'static str {
    match s {
        Service::Modulate => "Hears what you say",
        Service::Jev => "Decides what you meant",
        Service::Claude if crate::size::uses_codex() => "Writes your tasks",
        Service::Claude => "Writes your tasks and does the work",
        Service::OpenAi => "Does the work",
    }
}

/// What is known of one service.
#[derive(Clone, Default, Debug, PartialEq)]
struct Found {
    /// The end of its key, and where the key is from.
    key: Option<(String, From)>,
    plan: Option<String>,
    uses_key: bool,
}

impl Found {
    fn of_key(service: Service) -> Found {
        let end = |k: String| k.chars().skip(k.chars().count().saturating_sub(4)).collect();
        Found { key: keys::key(service).map(|(k, from)| (end(k), from)), plan: None, uses_key: keys::uses_key(service) }
    }

    fn ready(&self) -> bool {
        if self.uses_key { self.key.is_some() } else { self.plan.is_some() }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Busy {
    Checking,
    SigningIn,
    /// A tool server is tried, or taken out.
    Trying,
}

/// A tool server being added.
#[derive(Default)]
struct Adding {
    name: String,
    at: String,
    key: String,
}

#[derive(Default)]
pub struct Settings {
    open: bool,
    /// Where the window opens, settled as it opens.
    at: Pos2,
    height: f32,
    focused: bool,
    found: HashMap<Service, Found>,
    row: Option<Service>,
    /// The open row shows its key rather than its plan.
    key_side: bool,
    /// A key is to be put in the place of the one in use.
    replacing: bool,
    text: String,
    bad: Option<String>,
    busy: Option<Busy>,
    /// Counts what was begun, so an answer to something since left is dropped.
    turn: u64,
    /// The key field takes the keyboard on the next frame.
    to_field: bool,
    /// Something Steer runs on has changed since it was last asked. The tool
    /// servers are none of it: each agent is given them as it starts.
    changed: bool,
    /// The Tools row is open, and a server is being added there.
    tools: bool,
    adding: Option<Adding>,
    /// The bottom of the screen the window is on.
    floor: f32,
}

type Shared = Arc<Mutex<Settings>>;

/// What the user did in the window this frame.
enum Do {
    Close,
    Row(Service),
    KeySide(bool),
    Replace,
    Remove,
    Save,
    SignIn,
    Cancel,
    Tools,
    ToolAdd,
    ToolSave,
    ToolSwitch(String, bool),
    ToolRemove(String),
}

fn id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("steer-settings")
}

fn repaint(ctx: &egui::Context) {
    ctx.request_repaint_of(id());
    ctx.request_repaint_of(egui::ViewportId::ROOT);
}

/// Finds out what is set up. With `ask`, the window opens when anything is missing.
pub fn look(settings: &Shared, ctx: &egui::Context, ask: Option<Box<dyn Fn() + Send>>) {
    let (settings, ctx) = (settings.clone(), ctx.clone());
    std::thread::spawn(move || {
        let looks = Service::ALL.map(|s| {
            std::thread::spawn(move || {
                let plan = if s.has_plan() { connect::plan(s) } else { None };
                (s, Found { plan, ..Found::of_key(s) })
            })
        });
        let found: HashMap<_, _> = looks.into_iter().filter_map(|t| t.join().ok()).collect();
        let missing = {
            let mut s = settings.lock().unwrap();
            // An answer that came meanwhile, to something done in the window, is newer.
            if s.busy.is_none() {
                s.found = found;
            }
            s.missing() > 0
        };
        if let (true, Some(ask)) = (missing, ask) {
            ask();
        }
        repaint(&ctx);
    });
}

impl Settings {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// How many services cannot be used yet; none until that is known.
    pub fn missing(&self) -> usize {
        used().filter(|s| self.found.get(s).is_some_and(|f| !f.ready())).count()
    }

    /// Whether what Steer runs on changed; told once.
    pub fn take_changed(&mut self) -> bool {
        self.busy.is_none() && std::mem::take(&mut self.changed)
    }

    fn next_missing(&self) -> Option<Service> {
        used().find(|s| self.found.get(s).is_some_and(|f| !f.ready()))
    }

    fn show_row(&mut self, row: Option<Service>) {
        self.row = row;
        self.tools = false;
        self.key_side = row.is_some_and(|s| !s.has_plan() || self.found.get(&s).is_some_and(|f| f.uses_key));
        self.leave();
        self.to_field = row.is_some();
    }

    /// Drops what was begun in the open row.
    fn leave(&mut self) {
        self.turn += 1;
        self.busy = None;
        self.replacing = false;
        self.adding = None;
        self.text.clear();
        self.bad = None;
    }

    /// What was asked for worked: the next service that needs something is shown.
    fn worked(&mut self, service: Service, change: impl FnOnce(&mut Found)) {
        change(self.found.entry(service).or_default());
        self.changed = true;
        self.show_row(self.next_missing());
    }
}

/// Opens the window under the pill, whose bottom middle is `under`, or closes it.
pub fn toggle(settings: &Shared, ctx: &egui::Context, under: Pos2) {
    let mut s = settings.lock().unwrap();
    if s.open && !s.focused {
        ctx.send_viewport_cmd_to(id(), ViewportCommand::Focus);
        return;
    }
    s.open = !s.open;
    if !s.open {
        s.show_row(None);
        return;
    }
    let area = x11::Display::open()
        .map(|d| d.work_areas())
        .unwrap_or_default()
        .iter()
        .map(|a| Rect::from_min_size(Pos2::new(a.x as f32, a.y as f32), vec2(a.width as f32, a.height as f32)))
        .min_by(|a, b| a.distance_sq_to_pos(under).total_cmp(&b.distance_sq_to_pos(under)))
        .unwrap_or(Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0)));
    s.at = place(area, under);
    s.floor = area.max.y;
    s.height = 0.0;
    let next = s.next_missing();
    s.show_row(next);
    drop(s);
    look(settings, ctx, None);
}

fn place(area: Rect, under: Pos2) -> Pos2 {
    let size = vec2(WIDTH + 2.0 * EDGE, TALLEST);
    let at = Pos2::new(under.x - size.x / 2.0, under.y + 10.0 - EDGE);
    at.min(area.max - size).max(area.min).round()
}

/// Keeps the window while it is open, from the pill's own frame.
pub fn show(settings: &Shared, ctx: &egui::Context) {
    let s = settings.lock().unwrap();
    if !s.open {
        return;
    }
    let window = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_app_id("steer")
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        // The trace's panel is kept above other windows, and the settings open over it.
        .with_always_on_top()
        .with_active(true)
        .with_position(s.at)
        .with_inner_size(vec2(WIDTH + 2.0 * EDGE, 330.0));
    drop(s);
    let settings = settings.clone();
    ctx.show_viewport_deferred(id(), window, move |ui, _| frame(&settings, ui));
}

fn frame(settings: &Shared, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    // The hint in an empty field is drawn in this color.
    ui.visuals_mut().weak_text_color = Some(Color32::from_rgb(0x8a, 0x90, 0xa0));
    let mut s = settings.lock().unwrap();
    if s.height == 0.0 {
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }
    s.focused = ui.input(|i| i.focused);
    let (mut done, bottom) = draw(&mut s, ui);
    let height = bottom + EDGE;
    if height != s.height {
        s.height = height;
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(WIDTH + 2.0 * EDGE, height)));
        // A long list of tool servers moves it up rather than off the screen.
        if let Some(top) = ui.input(|i| i.viewport().outer_rect).map(|r| r.min).filter(|t| height > TALLEST && t.y + height > s.floor) {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(top.x, (s.floor - height).max(0.0))));
        }
    }
    if ui.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)) {
        done = Some(Do::Close);
    }
    if let Some(d) = done {
        act(settings, &mut s, d, &ctx);
        repaint(&ctx);
    }
}

fn act(settings: &Shared, s: &mut Settings, what: Do, ctx: &egui::Context) {
    match what {
        Do::Close => {
            s.open = false;
            s.show_row(None);
        }
        Do::Row(r) => s.show_row((s.row != Some(r)).then_some(r)),
        Do::Cancel => s.leave(),
        Do::Tools => {
            let open = !s.tools;
            s.show_row(None);
            s.tools = open;
            if open && tools::all().is_empty() {
                (s.adding, s.to_field) = (Some(Adding::default()), true);
            }
        }
        Do::ToolAdd => {
            s.leave();
            (s.adding, s.to_field) = (Some(Adding::default()), true);
        }
        Do::ToolSwitch(id, on) => s.bad = tools::switch(&id, on).err(),
        Do::ToolRemove(id) => begin(settings, s, ctx, Busy::Trying, move |_| {
            tools::remove(&id)?;
            Ok(Box::new(Settings::leave))
        }),
        Do::ToolSave => {
            let Some(a) = &s.adding else { return };
            let (name, at, key) = (a.name.clone(), a.at.clone(), a.key.trim().to_string());
            begin(settings, s, ctx, Busy::Trying, move |_| {
                tools::add(&name, &at, &key)?;
                Ok(Box::new(Settings::leave))
            });
        }
        Do::Replace => {
            s.replacing = true;
            s.to_field = true;
        }
        Do::KeySide(on) => {
            s.leave();
            s.key_side = on;
            s.to_field = on;
            let Some(row) = s.row else { return };
            // A side that is ready is used from now on. One that is not only
            // shows what it needs, and Steer goes on as it was.
            let f = s.found.entry(row).or_default();
            let there = if on { f.key.is_some() } else { f.plan.is_some() };
            if there && f.uses_key != on {
                match keys::use_key(row, on) {
                    Ok(()) => (f.uses_key, s.changed) = (on, true),
                    Err(e) => s.bad = Some(e),
                }
            }
        }
        Do::Save => {
            let Some(row) = s.row else { return };
            let key = s.text.trim().to_string();
            if key.is_empty() {
                (s.bad, s.to_field) = (Some("Paste a key first.".into()), true);
                return;
            }
            begin(settings, s, ctx, Busy::Checking, move |_| {
                connect::check(row, &key)?;
                keys::save(row, &key)?;
                if row.has_plan() {
                    keys::use_key(row, true)?;
                }
                Ok(Box::new(move |s: &mut Settings| {
                    let plan = s.found.get(&row).and_then(|f| f.plan.clone());
                    s.worked(row, |f| *f = Found { plan, ..Found::of_key(row) });
                }))
            });
        }
        Do::Remove => {
            let Some(row) = s.row else { return };
            begin(settings, s, ctx, Busy::Checking, move |_| {
                keys::remove(row)?;
                if row.has_plan() {
                    keys::use_key(row, false)?;
                }
                Ok(Box::new(move |s: &mut Settings| {
                    let plan = s.found.get(&row).and_then(|f| f.plan.clone());
                    s.found.insert(row, Found { plan, ..Found::of_key(row) });
                    s.changed = true;
                    s.show_row(Some(row));
                }))
            });
        }
        Do::SignIn => {
            let Some(row) = s.row else { return };
            begin(settings, s, ctx, Busy::SigningIn, move |left| {
                let mut child = connect::sign_in(row)?;
                while matches!(child.try_wait(), Ok(None)) {
                    if left() {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(String::new());
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                let plan = connect::plan(row).ok_or("The sign-in did not finish. Try it again.")?;
                keys::use_key(row, false)?;
                Ok(Box::new(move |s: &mut Settings| s.worked(row, |f| (f.plan, f.uses_key) = (Some(plan), false))))
            });
        }
    }
}

type Then = Box<dyn FnOnce(&mut Settings) + Send>;

/// Runs `work` on a thread of its own, and takes in its answer unless the row
/// was left meanwhile. `work` can ask whether it was.
fn begin(settings: &Shared, s: &mut Settings, ctx: &egui::Context, busy: Busy, work: impl FnOnce(&dyn Fn() -> bool) -> Result<Then, String> + Send + 'static) {
    s.turn += 1;
    (s.busy, s.bad) = (Some(busy), None);
    let (turn, settings, ctx) = (s.turn, settings.clone(), ctx.clone());
    std::thread::spawn(move || {
        let answer = work(&|| settings.lock().unwrap().turn != turn);
        let mut s = settings.lock().unwrap();
        if s.turn == turn {
            s.busy = None;
            match answer {
                Ok(then) => then(&mut s),
                Err(e) => (s.bad, s.to_field) = (Some(e), true),
            }
        } else if answer.is_ok() {
            // It was saved all the same, though its row was closed.
            s.changed |= busy != Busy::Trying;
            drop(s);
            look(&settings, &ctx, None);
        }
        repaint(&ctx);
    });
}

/// A part of the window that is clicked, with its ring when the keyboard is on it.
fn press(ui: &Ui, name: &str, r: Rect, round: u8) -> Response {
    let on = ui.interact(r, Id::unique(("steer-settings", name)), Sense::click());
    if on.has_focus() {
        ui.painter().rect_stroke(r, CornerRadius::same(round), Stroke::new(2.0, ACCENT), StrokeKind::Inside);
    }
    if on.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    on
}

/// Words with their left, or with `right` their right, at `x` and their middle at `y`.
fn words(ui: &Ui, x: f32, y: f32, right: bool, text: &str, font: FontId, color: Color32) -> Rect {
    let g = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let at = Pos2::new(if right { x - g.size().x } else { x }, y - g.size().y / 2.0);
    let r = Rect::from_min_size(at, g.size());
    ui.painter().galley(at, g, color);
    r
}

fn button(ui: &Ui, name: &str, min: Pos2, main: bool, on: bool) -> (Rect, bool) {
    let font = if main { bold(14.0) } else { sans(14.0) };
    let color = if main { Color32::from_rgb(0x0e, 0x12, 0x20) } else { TEXT };
    let color = if on { color } else { color.gamma_multiply(0.7) };
    let g = ui.painter().layout_no_wrap(name.to_string(), font, color);
    let r = Rect::from_min_size(min, vec2(g.size().x + 28.0, 36.0));
    // Drawn under its words and its ring.
    let behind = ui.painter().add(egui::Shape::Noop);
    let over = on.then(|| press(ui, name, r, 8));
    let hovered = over.as_ref().is_some_and(|o| o.hovered());
    let fill = match (main, hovered) {
        (true, false) => ACCENT,
        (true, true) => Color32::from_rgb(0x94, 0xb4, 0xff),
        (false, true) => LINE,
        (false, false) => SURFACE,
    };
    let fill = if on { fill } else { fill.gamma_multiply(0.6) };
    let edge = if main { fill } else { LINE_STRONG };
    ui.painter().set(behind, egui::epaint::RectShape::new(r, CornerRadius::same(8), fill, Stroke::new(1.0, edge), StrokeKind::Inside));
    ui.painter().galley(r.center() - g.size() / 2.0, g, color);
    (r, over.is_some_and(|o| o.clicked()))
}

/// Draws the window. Returns what was done in it, and how far down it reaches.
fn draw(s: &mut Settings, ui: &mut Ui) -> (Option<Do>, f32) {
    let mut done = None;
    let left = EDGE;
    let right = EDGE + WIDTH;
    let behind = ui.painter().add(egui::Shape::Noop);

    // The heading, which the window is dragged by.
    let head = Rect::from_min_size(Pos2::new(left, EDGE), vec2(WIDTH, 64.0));
    let x = Rect::from_center_size(Pos2::new(right - 24.0, EDGE + 32.0), Vec2::splat(28.0));
    // It ends short of the close button: a press starts the drag at once, and
    // the window manager then keeps the release that would make it a click.
    let grip = head.with_max_x(x.left() - 4.0);
    let drag = ui.interact(grip, Id::unique("steer-settings-head"), Sense::drag());
    if drag.drag_started() {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    words(ui, left + PAD, EDGE + 23.0, false, "Settings", bold(15.0), TEXT);
    let sum = match (s.found.is_empty(), s.missing()) {
        (true, _) => "Looking".to_string(),
        (_, 0) => "Everything is connected".into(),
        (_, 1) => "1 thing left to connect".into(),
        (_, n) => format!("{n} things left to connect"),
    };
    words(ui, left + PAD, EDGE + 44.0, false, &sum, sans(13.0), MUTED);
    let close = press(ui, "close", x, 14);
    let color = if close.hovered() { TEXT } else { MUTED };
    for d in [vec2(4.0, 4.0), vec2(4.0, -4.0)] {
        ui.painter().line_segment([x.center() - d, x.center() + d], Stroke::new(1.6, color));
    }
    if close.clicked() {
        done = Some(Do::Close);
    }

    let mut y = head.bottom();
    for service in used() {
        ui.painter().hline(left..=right, y, Stroke::new(1.0, LINE));
        let f = s.found.get(&service).cloned();
        let open = s.row == Some(service);
        let r = Rect::from_min_size(Pos2::new(left, y), vec2(WIDTH, ROW));
        let row = press(ui, service.name(), r.shrink(1.0), 4);
        if row.hovered() {
            ui.painter().rect_filled(r.shrink2(vec2(1.0, 1.0)), CornerRadius::ZERO, OVER);
        }
        words(ui, left + PAD, y + 19.0, false, service.name(), bold(14.0), TEXT);
        words(ui, left + PAD, y + 38.0, false, does(service), sans(13.0), MUTED);
        let (state, color) = state(f.as_ref(), s.busy.filter(|_| open));
        let said = words(ui, right - PAD, r.center().y, true, &state, sans(13.0), color);
        if color == MUTED && f.is_some_and(|f| f.ready()) && s.busy.filter(|_| open).is_none() {
            ui.painter().circle_filled(Pos2::new(said.left() - 11.0, r.center().y), 3.0, OK);
        }
        if row.clicked() {
            done = Some(Do::Row(service));
        }
        y = r.bottom();
        if open {
            y = body(s, service, ui, y, &mut done) + PAD;
        }
    }
    ui.painter().hline(left..=right, y, Stroke::new(1.0, LINE));
    let r = Rect::from_min_size(Pos2::new(left, y), vec2(WIDTH, ROW));
    let row = press(ui, "Tools", r.shrink(1.0), 4);
    if row.hovered() {
        ui.painter().rect_filled(r.shrink2(vec2(1.0, 1.0)), CornerRadius::ZERO, OVER);
    }
    words(ui, left + PAD, y + 19.0, false, "Tools", bold(14.0), TEXT);
    words(ui, left + PAD, y + 38.0, false, "Servers on this computer your tasks can use", sans(13.0), MUTED);
    let on = tools::on().len();
    let said = words(ui, right - PAD, r.center().y, true, &match on {
        0 if tools::all().is_empty() => "None".to_string(),
        0 => "Off".to_string(),
        _ => format!("{on} on"),
    }, sans(13.0), MUTED);
    if on > 0 {
        ui.painter().circle_filled(Pos2::new(said.left() - 11.0, r.center().y), 3.0, OK);
    }
    if row.clicked() {
        done = Some(Do::Tools);
    }
    y = r.bottom();
    if s.tools {
        y = servers(s, ui, y, &mut done) + PAD;
    }
    ui.painter().hline(left..=right, y, Stroke::new(1.0, LINE));
    words(ui, left + PAD, y + 20.0, false, "Keys are kept in this computer's keyring.", sans(13.0), MUTED);
    y += 40.0;

    let all = Rect::from_min_max(Pos2::new(left, EDGE), Pos2::new(right, y));
    let shadow = egui::Shadow { offset: [0, 4], blur: 10, spread: 0, color: Color32::from_black_alpha(110) };
    ui.painter().set(
        behind,
        egui::Shape::Vec(vec![
            shadow.as_shape(all, CornerRadius::same(12)).into(),
            egui::epaint::RectShape::new(all, CornerRadius::same(12), SURFACE, Stroke::new(1.0, LINE_STRONG), StrokeKind::Inside).into(),
        ]),
    );
    (done, y)
}

/// Two choices side by side, one of them chosen. Gives the other when clicked.
fn either(ui: &mut Ui, seg: Rect, of: [&str; 2], chosen: usize) -> Option<usize> {
    ui.painter().rect_filled(seg, CornerRadius::same(8), FIELD);
    let mut clicked = None;
    for (i, text) in of.into_iter().enumerate() {
        let w = seg.width() / 2.0 - 3.0;
        let r = Rect::from_min_size(seg.min + vec2(3.0 + w * i as f32, 3.0), vec2(w, 32.0));
        if chosen == i {
            ui.painter().rect_filled(r, CornerRadius::same(6), LINE_STRONG);
        }
        // The rows below may have the same name.
        let on = press(ui, &format!("choose {text}"), r, 6);
        let g = ui.painter().layout_no_wrap(text.into(), sans(14.0), if chosen == i || on.hovered() { TEXT } else { MUTED });
        ui.painter().galley(r.center() - g.size() / 2.0, g, TEXT);
        if on.clicked() && chosen != i {
            clicked = Some(i);
        }
    }
    clicked
}

/// What a row says at its right.
fn state(f: Option<&Found>, busy: Option<Busy>) -> (String, Color32) {
    match (busy, f) {
        (Some(Busy::Checking | Busy::Trying), _) => ("Checking".into(), MUTED),
        (Some(Busy::SigningIn), _) => ("Waiting for browser".into(), MUTED),
        (_, None) => (String::new(), MUTED),
        (_, Some(f)) if !f.ready() => (if f.uses_key { "Needs a key" } else { "Sign in" }.into(), BUSY),
        (_, Some(Found { uses_key: false, plan, .. })) => (plan.clone().unwrap_or_default(), MUTED),
        (_, Some(Found { key: Some((_, From::ScreenPrompt3)), .. })) => ("Shared key".into(), MUTED),
        (_, Some(Found { key, .. })) => (format!("Key ···{}", key.as_ref().map_or("", |k| &k.0)), MUTED),
    }
}

/// Words over the width of a row, from `y` down. Returns where they end.
fn say(ui: &Ui, y: f32, text: &str, color: Color32) -> f32 {
    let g = ui.painter().layout(text.to_string(), sans(13.0), color, WIDTH - 2.0 * PAD);
    let h = g.size().y;
    ui.painter().galley(Pos2::new(EDGE + PAD, y), g, color);
    y + h
}

/// A field to type in. The whole of its box takes the click, not only its line of text.
#[allow(clippy::too_many_arguments)]
fn entry(ui: &mut Ui, id: &str, field: Rect, text: &mut String, hint: &str, secret: bool, free: bool, focus: bool) -> Response {
    let edit = egui::TextEdit::singleline(text)
        .id(Id::unique(("steer-settings-text", id)))
        .password(secret)
        .hint_text(hint)
        .font(sans(14.0))
        .text_color(TEXT)
        .frame(egui::Frame::NONE)
        .interactive(free)
        .desired_width(f32::INFINITY);
    ui.painter().rect_filled(field, CornerRadius::same(8), FIELD);
    let r = ui.put(Rect::from_center_size(field.center(), vec2(field.width() - 22.0, 20.0)), edit);
    if free && (ui.interact(field, Id::unique(("steer-settings-field", id)), Sense::click()).clicked() || focus) {
        r.request_focus();
    }
    let edge = if r.has_focus() { Stroke::new(1.5, ACCENT) } else { Stroke::new(1.0, LINE_STRONG) };
    ui.painter().rect_stroke(field, CornerRadius::same(8), edge, StrokeKind::Inside);
    r
}

/// The user's tool servers and the form that adds one, from `y` down. Returns where it ends.
fn servers(s: &mut Settings, ui: &mut Ui, mut y: f32, done: &mut Option<Do>) -> f32 {
    let (left, right) = (EDGE + PAD, EDGE + WIDTH - PAD);
    let free = s.busy.is_none();
    y += 4.0;
    for server in tools::all() {
        let id = server.id();
        let middle = y + 14.0;
        words(ui, left, middle, false, &server.name, sans(14.0), if server.off { MUTED } else { TEXT });
        // Its switch, and what takes it out.
        let knob = Rect::from_center_size(Pos2::new(right - 17.0, middle), vec2(34.0, 20.0));
        let on = press(ui, &format!("switch {id}"), knob.expand(4.0), 12);
        ui.painter().rect_filled(knob, CornerRadius::same(10), if server.off { LINE_STRONG } else { ACCENT });
        let at = if server.off { knob.left() + 10.0 } else { knob.right() - 10.0 };
        ui.painter().circle_filled(Pos2::new(at, middle), 7.0, if server.off { MUTED } else { Color32::from_rgb(0x0e, 0x12, 0x20) });
        if on.clicked() && free {
            *done = Some(Do::ToolSwitch(id.clone(), server.off));
        }
        let word = Rect::from_min_max(Pos2::new(knob.left() - 72.0, middle - 12.0), Pos2::new(knob.left() - 14.0, middle + 12.0));
        let out = press(ui, &format!("remove {id}"), word, 6);
        words(ui, word.right() - 2.0, middle, true, "Remove", sans(13.0), if out.hovered() { TEXT } else { MUTED });
        if out.clicked() && free {
            *done = Some(Do::ToolRemove(id));
        }
        let mut names = server.tools.iter().take(6).cloned().collect::<Vec<_>>().join(", ");
        if server.tools.len() > 6 {
            names += &format!(" and {} more", server.tools.len() - 6);
        }
        y = say(ui, y + 27.0, &names, MUTED) + 12.0;
    }
    if let Some(a) = &mut s.adding {
        let focus = free && std::mem::take(&mut s.to_field);
        let mut enter = false;
        for (i, (id, text, hint)) in [("name", &mut a.name, "Name"), ("at", &mut a.at, "Command, or http://localhost address"), ("tool-key", &mut a.key, "Key, if it needs one")].into_iter().enumerate() {
            let field = Rect::from_min_max(Pos2::new(left, y), Pos2::new(right, y + 36.0));
            let r = entry(ui, id, field, text, hint, i == 2, free, focus && i == 0);
            enter |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            y = field.bottom() + 8.0;
        }
        y = say(ui, y, "A command gets the key as $KEY.", MUTED) + 10.0;
        let (r, add) = button(ui, if free { "Add" } else { "Trying it" }, Pos2::new(left, y), true, free);
        let (_, cancel) = button(ui, "Cancel", Pos2::new(r.right() + 8.0, y), false, true);
        if add || enter {
            *done = Some(Do::ToolSave);
        }
        if cancel {
            *done = Some(Do::Cancel);
        }
        y = r.bottom();
    } else {
        let (r, add) = button(ui, "Add a server", Pos2::new(left, y), false, free);
        if add {
            *done = Some(Do::ToolAdd);
        }
        y = r.bottom();
    }
    if let Some(bad) = s.bad.as_ref().filter(|b| !b.is_empty()) {
        y = say(ui, y + 8.0, bad, ERR);
    }
    y
}

/// The open row's inside, from `y` down. Returns where it ends.
fn body(s: &mut Settings, service: Service, ui: &mut Ui, mut y: f32, done: &mut Option<Do>) -> f32 {
    let (left, right) = (EDGE + PAD, EDGE + WIDTH - PAD);
    let f = s.found.get(&service).cloned().unwrap_or_default();
    let name = service.name();

    if service.has_plan() {
        let seg = Rect::from_min_max(Pos2::new(left, y + 6.0), Pos2::new(right, y + 44.0));
        if let Some(i) = either(ui, seg, ["Subscription", "API key"], usize::from(s.key_side)) {
            *done = Some(Do::KeySide(i == 1));
        }
        y = seg.bottom() + 10.0;
    }

    if !s.key_side {
        let command = if service == Service::Claude { "claude" } else { "codex" };
        if s.busy == Some(Busy::SigningIn) {
            y = say(ui, y, "Finish signing in in your browser.", MUTED) + 10.0;
            let (r, clicked) = button(ui, "Cancel", Pos2::new(left, y), false, true);
            if clicked {
                *done = Some(Do::Cancel);
            }
            y = r.bottom();
        } else if let Some(plan) = &f.plan {
            let what = if plan.ends_with("plan") { format!("your {plan}") } else { "that account".into() };
            y = say(ui, y, &format!("Signed in through the {command} command on this computer. Steer uses {what}."), MUTED);
        } else {
            y = say(ui, y, "Opens your browser. No key needed.", MUTED) + 10.0;
            let (r, clicked) = button(ui, &format!("Sign in to {name}"), Pos2::new(left, y), true, true);
            if clicked {
                *done = Some(Do::SignIn);
            }
            y = r.bottom();
        }
    } else if let (Some((end, From::Steer)), false) = (&f.key, s.replacing) {
        y = say(ui, y, &format!("Your key ending in {end} is in use."), MUTED) + 10.0;
        let free = s.busy.is_none();
        let (r, replace) = button(ui, "Replace", Pos2::new(left, y), false, free);
        let (_, remove) = button(ui, "Remove", Pos2::new(r.right() + 8.0, y), false, free);
        if replace {
            *done = Some(Do::Replace);
        }
        if remove {
            *done = Some(Do::Remove);
        }
        y = r.bottom();
    } else if let Some((_, From::Environment)) = &f.key {
        y = say(ui, y, "Steer was started with this key in its environment, which comes before any saved here.", MUTED);
    } else {
        let why = match (&f.key, service.has_plan()) {
            (_, true) => "An API key is billed for what you use, separately from your plan.".into(),
            (Some((_, From::ScreenPrompt3)), _) => "Steer is using the key saved in Screen Prompt 3. Paste one here to give Steer its own.".into(),
            _ => format!("Paste your {name} API key."),
        };
        y = say(ui, y, &why, MUTED) + 10.0;
        let free = s.busy.is_none();
        let label = if free { "Save" } else { "Checking" };
        let wide = ui.painter().layout_no_wrap(label.into(), bold(14.0), TEXT).size().x + 28.0;
        let field = Rect::from_min_max(Pos2::new(left, y), Pos2::new(right - wide - 8.0, y + 36.0));
        let focus = free && std::mem::take(&mut s.to_field);
        let r = entry(ui, "key", field, &mut s.text, "API key", true, free, focus);
        let (_, clicked) = button(ui, label, Pos2::new(field.right() + 8.0, y), true, free);
        if clicked || r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            *done = Some(Do::Save);
        }
        y = field.bottom();
    }
    if let Some(bad) = s.bad.as_ref().filter(|b| !b.is_empty()) {
        y = say(ui, y + 8.0, bad, ERR);
    }
    y
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(ready: bool) -> Settings {
        let f = |s: Service| Found { key: (ready && !s.has_plan()).then(|| ("1234".into(), From::Steer)), plan: (ready && s.has_plan()).then(|| "Max plan".into()), uses_key: !s.has_plan() };
        Settings { found: Service::ALL.map(|s| (s, f(s))).into(), ..Default::default() }
    }

    #[test]
    fn each_thing_connected_brings_up_the_next_that_is_not() {
        assert_eq!(Settings::default().missing(), 0, "nothing is called missing before it was looked for");
        let mut s = all(false);
        s.show_row(s.next_missing());
        assert_eq!((s.missing(), s.row, s.key_side), (3, Some(Service::Modulate), true));
        s.worked(Service::Modulate, |f| f.key = Some(("1234".into(), From::Steer)));
        assert_eq!((s.missing(), s.row), (2, Some(Service::Jev)));
        s.worked(Service::Jev, |f| f.key = Some(("1234".into(), From::Steer)));
        assert_eq!((s.row, s.key_side), (Some(Service::Claude), false), "a plan is offered before a key");
        s.worked(Service::Claude, |f| f.plan = Some("Max plan".into()));
        assert_eq!((s.missing(), s.row), (0, None), "OpenAI is not asked for while no work goes to Codex");
        assert!(s.take_changed() && !s.take_changed());
    }

    #[test]
    fn a_plan_stays_in_use_until_there_is_a_key() {
        let mut s = all(true);
        s.show_row(Some(Service::Claude));
        let shared = Arc::new(Mutex::new(Settings::default()));
        act(&shared, &mut s, Do::KeySide(true), &egui::Context::default());
        assert!(s.key_side && !s.found[&Service::Claude].uses_key && s.missing() == 0 && !s.changed);
    }

    #[test]
    fn it_opens_wholly_on_the_screen() {
        let area = Rect::from_min_size(Pos2::new(1920.0, 0.0), vec2(1704.0, 1025.0));
        for under in [Pos2::new(1930.0, 40.0), Pos2::new(3600.0, 1010.0), Pos2::new(2700.0, 50.0)] {
            let at = place(area, under);
            assert!(area.contains_rect(Rect::from_min_size(at, vec2(WIDTH + 2.0 * EDGE, TALLEST))), "{under:?} opened it at {at:?}");
        }
    }
}
