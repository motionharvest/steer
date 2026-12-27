//! The panel's window: where the panel is on the desktop, and what is in it.
//!
//! The panel is the pill's body: it begins at the pill's edge with no gap, as
//! wide as the pill at least, and goes with it. It holds the trace
//! (`tree.rs`), and below that what the user is saying and the requests made of
//! it (`words.rs`). Its window is apart from the pill's, transparent, a little
//! wider than the panel and as tall as its monitor's free area, so it changes
//! size only with the trace's number of columns, and it never reaches off the
//! screen. Only the trace itself takes the pointer. The window is there from the
//! start and draws nothing while there is nothing to show.
//!
//! The panel is under the pill, or over it when the pill is so low on the screen
//! that there is little room below.

use crate::call_page::{self, CallPage};
use crate::events::{Event, Model};
use crate::panel::HALF;
use crate::trace::Act;
use crate::tree::{Place, Tree, WIDTH};
use crate::words::Words;
use crate::x11;
use eframe::egui::{self, vec2, Pos2, Rect, ViewportCommand};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TITLE: &str = "Steer trace";
/// The least space between the panel and the edges of the free area, which is
/// also the window's margin round the panel, for its shadow and its slide.
const EDGE: f32 = 10.0;
/// Between the pill and the panel: none. They are one element, and the pill's
/// edge is the line between its head and its body.
const GAP: f32 = -1.0;

pub struct TraceBox {
    tree: Tree,
    pub words: Words,
    /// The window a place on a call opens in.
    page: Arc<Mutex<CallPage>>,
    open: bool,
    display: Option<x11::Display>,
    window: Option<u32>,
    started: Instant,
    /// Each monitor's free area.
    areas: Vec<Rect>,
    /// The pill's middle.
    pill: Pos2,
    /// The window's place as last asked for.
    around: Rect,
    /// The window's place at the start, which it is made with.
    first: Rect,
    /// The part of the window that takes the pointer.
    hit: Vec<x11::Rect>,
    /// How much of the panel shows on the pill, 0 to 1: under it, or over it
    /// when negative. The pill squares its corners on that side by as much.
    pub join: f32,
}

/// The area holding `p`, or the nearest one to it.
fn area_at(areas: &[Rect], p: Pos2) -> Rect {
    let near = areas.iter().min_by(|a, b| a.distance_sq_to_pos(p).total_cmp(&b.distance_sq_to_pos(p)));
    near.copied().unwrap_or(Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0)))
}

/// The window for a panel in this area.
fn around(area: Rect, drawn: Rect) -> Rect {
    Rect::from_min_size(Pos2::new((drawn.left() - EDGE).round(), area.top()), vec2(drawn.width() + 2.0 * EDGE, area.height()))
}

/// Where in this area the panel may be: from the pill down, or up when most of
/// the room is there and little is below.
fn place(area: Rect, pill: Pos2) -> Place {
    let free = area.shrink2(vec2(0.0, EDGE));
    let (left, under, over) = (pill.x - HALF.x, pill.y + HALF.y + GAP, pill.y - HALF.y - GAP);
    if free.bottom() - under < area.height() * 0.35 && over - free.top() > free.bottom() - under {
        Place { left: free.left(), right: free.right(), top: free.top(), bottom: over, at: Pos2::new(left, over) }
    } else {
        Place { left: free.left(), right: free.right(), top: under, bottom: free.bottom(), at: Pos2::new(left, under) }
    }
}

impl TraceBox {
    pub fn new(pill: Pos2) -> TraceBox {
        let display = x11::Display::open();
        let mut b = TraceBox {
            tree: Tree::default(),
            words: Words::default(),
            page: Arc::default(),
            open: false,
            display,
            window: None,
            started: Instant::now(),
            areas: vec![],
            pill,
            around: Rect::NOTHING,
            first: Rect::NOTHING,
            hit: vec![],
            join: 0.0,
        };
        b.read_areas();
        b.first = b.at_rest();
        b.around = b.first;
        b
    }

    fn read_areas(&mut self) {
        let areas = self.display.as_ref().map(|d| d.work_areas()).unwrap_or_default();
        self.areas = areas.iter().map(|a| Rect::from_min_size(Pos2::new(a.x as f32, a.y as f32), vec2(a.width as f32, a.height as f32))).collect();
    }

    /// The free area of the monitor the pill is on.
    fn area(&self) -> Rect {
        area_at(&self.areas, self.pill)
    }

    /// The window while nothing shows: where one column would be.
    fn at_rest(&self) -> Rect {
        let area = self.area();
        let p = place(area, self.pill);
        around(area, Rect::from_min_size(Pos2::new(p.at.x.min(p.right - WIDTH).max(p.left), p.top), vec2(WIDTH, 0.0)))
    }

    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// The words hear of each of the session's events.
    pub fn event(&mut self, e: &Event) {
        let now = self.now();
        self.words.event(e, now);
    }

    /// Readies the window before it is first shown, so it never takes the
    /// keyboard, and keeps the circle's window above it: the circle, its menu and
    /// its bubble can always be reached.
    fn ready(&mut self, ctx: &egui::Context, id: egui::ViewportId, circle_window: Option<u32>) {
        let Some(d) = &self.display else { return };
        if self.window.is_none() {
            let Some(w) = d.own_window(TITLE) else { return };
            if let Err(err) = x11::make_unfocusable(w) {
                eprintln!("steer: could not keep the trace from taking focus: {err}");
            }
            d.set_input_region(w, &[]);
            self.window = Some(w);
            ctx.send_viewport_cmd_to(id, ViewportCommand::Visible(true));
        }
        // Showing a window clears its input region, and the window manager looks
        // up what a window belongs to when it is told, so both are said again
        // for the first seconds.
        if let (Some(w), true) = (self.window, self.started.elapsed() < Duration::from_secs(4)) {
            d.set_input_region(w, &self.hit);
            if let Some(c) = circle_window {
                d.keep_above(c, w);
            }
        }
    }

    /// One frame of the panel's window.
    fn frame(&mut self, ui: &mut egui::Ui) {
        let now = Instant::now();
        let clock = self.now();
        let ctx = ui.ctx().clone();
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        let area = self.area();
        let place = place(area, self.pill);
        // Another number of columns shows only once the window is where it was
        // asked to be. It is where it says, give or take a pixel.
        let there = ui.input(|i| i.viewport().inner_rect);
        let settled = there.is_none_or(|r| r.min.distance(self.around.min) < 2.0 && (r.size() - self.around.size()).length() < 2.0);
        let tree = self.tree.shows();
        self.tree.below = self.words.measure(ui, tree, dt);
        self.tree.alone = self.words.shown(tree, clock);
        let plan = self.tree.arrange(ui, place, settled, now);
        let to = plan.as_ref().map_or_else(|| self.at_rest(), |p| around(area, p.rect));
        if to.min != self.around.min {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(to.min));
        }
        if to.size() != self.around.size() {
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(to.size()));
        }
        self.around = to;
        self.join = plan.as_ref().map_or(0.0, |p| crate::tree::joined(p.rect, place) * p.shown.clamp(0.0, 1.0) * if p.rect.height() > 2.0 { 1.0 } else { 0.0 });
        let drawn = plan.map(|p| {
            let (rect, tree) = (p.rect.translate(-to.min.to_vec2()), p.tree);
            let over = self.tree.draw(ui, p, to.min, place, now);
            self.words.draw(ui, rect, rect.top() + tree, self.tree.spin, clock, dt);
            over.rect
        });

        let menu = self.tree.menu_rect();
        let hit: Vec<x11::Rect> = drawn
            .into_iter()
            .chain(menu)
            .filter(|r| self.open && r.height() > 0.0)
            .map(|r| x11::Rect { x: r.left().floor() as i32, y: r.top().floor() as i32, width: r.width().ceil() as i32, height: r.height().ceil() as i32 })
            .collect();
        if hit != self.hit {
            if let (Some(w), Some(d)) = (self.window, &self.display) {
                d.set_input_region(w, &hit);
            }
            self.hit = hit;
        }

        if self.tree.moving(now) || self.words.moving(clock) {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if self.tree.turning() || !self.tree.hold && self.words.turning() {
            // Tasks are worked on for minutes, and half the frames turn their
            // small rings as smoothly.
            ctx.request_repaint_after(Duration::from_millis(33));
        }
    }
}

/// Keeps the panel's window, from the pill's own frame: takes in the newest tree
/// and where the pill is, moves on the words, and has the window drawn when
/// anything changed. `voice` is whether the microphone hears the user just now.
/// Returns what the menu on an item was asked to do.
pub fn show(trace: &Arc<Mutex<TraceBox>>, ctx: &egui::Context, model: &Model, pill: Pos2, voice: bool, circle_window: Option<u32>) -> Option<(u32, Act)> {
    let id = egui::ViewportId::from_hash_of("steer-trace");
    let mut b = trace.lock().unwrap();
    let (now, clock) = (Instant::now(), b.now());
    let placed: HashSet<u32> = model.trace.iter().filter_map(|i| i.of).collect();
    let held = b.tree.hold;
    b.words.step(clock, voice, &placed, !model.trace_open);
    b.tree.hold = b.words.talking(clock);
    let (own, handed) = (b.words.own(), b.words.handed());
    b.tree.update(model, &own, &handed, now);
    if model.trace_open != b.open {
        b.open = model.trace_open;
        b.read_areas();
    }
    let moved = pill != b.pill;
    if moved {
        b.pill = pill;
        b.read_areas();
    }
    b.ready(ctx, id, circle_window);
    let changed = b.words.take_changed() || b.tree.take_went() || held != b.tree.hold;
    if let Some(wait) = b.tree.next(model, now) {
        // What an agent is doing is said or changed then, from here.
        ctx.request_repaint_after(wait + Duration::from_millis(5));
    }
    if b.tree.moving(now) || b.words.moving(clock) || moved || changed {
        ctx.request_repaint_of(id);
    }
    if b.words.moving(clock) {
        // The words are moved on from here.
        ctx.request_repaint_after(Duration::from_millis(16));
    }
    let (first, asked, said, page) = (b.first, b.tree.take_asked(), b.tree.take_opened(), b.page.clone());
    drop(b);
    call_page::show(&page, ctx, said);
    let window = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_app_id("steer")
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(false)
        .with_visible(false)
        .with_position(first.min)
        .with_inner_size(first.size());
    let trace = trace.clone();
    ctx.show_viewport_deferred(id, window, move |ui, _| trace.lock().unwrap().frame(ui));
    asked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_hangs_from_the_pill_and_stays_wholly_on_its_screen() {
        let areas = [Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1040.0)), Rect::from_min_size(Pos2::new(1920.0, 0.0), vec2(1704.0, 1025.0))];
        for pill in [Pos2::new(1775.0, 89.0), Pos2::new(2772.0, 35.0), Pos2::new(2030.0, 600.0)] {
            let p = place(area_at(&areas, pill), pill);
            assert_eq!((p.at, p.top), (Pos2::new(pill.x - HALF.x, pill.y + HALF.y + GAP), p.at.y), "right under it, and as wide");
        }
        let low = place(areas[0], Pos2::new(900.0, 1000.0));
        assert_eq!((low.top, low.bottom), (EDGE, 1000.0 - HALF.y - GAP), "over a pill at the bottom");
        for wide in [WIDTH, 1300.0] {
            let p = place(areas[0], Pos2::new(1810.0, 60.0));
            let drawn = Rect::from_min_size(Pos2::new(p.at.x.min(p.right - wide).max(p.left), p.top), vec2(wide, 200.0));
            assert!(areas[0].contains_rect(drawn), "{drawn:?}");
        }
    }
}
