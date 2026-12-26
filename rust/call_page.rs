//! A call's transcript in a window of its own, opened from the trace at the
//! place where something was said, which is marked and in the middle.
//!
//! An ordinary window: it has a title bar, takes the keyboard, and stays until
//! it is closed there or with Escape. Another place opened while it is there
//! is shown in it.

use crate::events::Said;
use crate::panel::color::{ACCENT, LINE_STRONG, MUTED, SURFACE, TEXT};
use crate::panel::{bold, fade, sans};
use crate::transcript::{time_of_day, Transcript, Who};
use eframe::egui::{self, vec2, Align, CornerRadius, Frame, Label, Layout, Margin, RichText, ScrollArea, Shape};
use std::sync::{Arc, Mutex};

const TITLE: &str = "Call transcript";
/// The column the times stand in.
const TIMES: f32 = 62.0;

#[derive(Default)]
pub struct CallPage {
    shown: Option<Shown>,
}

struct Shown {
    line: u32,
    /// Brings the line to the middle, until it has been laid out twice: the
    /// first time gives the lines above it their heights.
    find: u8,
    /// What could not be shown, or each line: its number, time, who, whether
    /// that is the user, and the words.
    lines: Result<Vec<(u32, String, String, bool, String)>, String>,
}

impl CallPage {
    fn open(&mut self, said: &Said) {
        // Read each time, since a voice may have been named since.
        let lines = match Transcript::open(&said.call) {
            Ok(t) => Ok(t.lines().into_iter().map(|l| (l.id, time_of_day(l.at), t.label(l.who), l.who == Who::Me, l.text)).collect()),
            Err(_) => Err("This transcript is no longer there.".to_string()),
        };
        self.shown = Some(Shown { line: said.line, find: 2, lines });
    }

    fn frame(&mut self, ui: &mut egui::Ui) {
        if ui.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)) {
            self.shown = None;
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
        }
        let Some(s) = &mut self.shown else { return };
        ui.painter().rect_filled(ui.max_rect(), CornerRadius::ZERO, SURFACE);
        ui.visuals_mut().override_text_color = Some(TEXT);
        ui.visuals_mut().selection.bg_fill = fade(ACCENT, 0.35);
        ui.visuals_mut().widgets.inactive.bg_fill = LINE_STRONG;
        let lines = match &s.lines {
            Ok(lines) => lines,
            Err(e) => {
                ui.centered_and_justified(|ui| ui.label(RichText::new(e).font(sans(14.0)).color(MUTED)));
                return;
            }
        };
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            Frame::NONE.inner_margin(Margin::symmetric(12, 12)).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                for (id, time, who, me, text) in lines {
                    let its = *id == s.line;
                    let behind = ui.painter().add(Shape::Noop);
                    let row = Frame::NONE.inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                            ui.allocate_ui_with_layout(vec2(TIMES, 18.0), Layout::left_to_right(Align::Min), |ui| {
                                ui.set_min_width(TIMES);
                                ui.label(RichText::new(time).font(sans(11.0)).color(MUTED));
                            });
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                ui.label(RichText::new(who).font(bold(12.0)).color(if *me { ACCENT } else { MUTED }));
                                ui.add(Label::new(RichText::new(text).font(sans(14.0))).wrap().selectable(true));
                            });
                        });
                    });
                    if its {
                        let rect = row.response.rect;
                        ui.painter().set(behind, egui::epaint::RectShape::filled(rect, CornerRadius::same(6), fade(ACCENT, 0.16)));
                        ui.painter().rect_filled(egui::Rect::from_min_size(rect.min, vec2(3.0, rect.height())), CornerRadius::same(2), ACCENT);
                        if s.find > 0 {
                            s.find -= 1;
                            ui.scroll_to_rect_animation(rect, Some(Align::Center), egui::style::ScrollAnimation::none());
                            ui.ctx().request_repaint();
                        }
                    }
                }
            });
        });
    }
}

/// Keeps the window, from the circle's own frame: opens it at `said` when that
/// was just clicked, and has it drawn while it is open.
pub fn show(page: &Arc<Mutex<CallPage>>, ctx: &egui::Context, said: Option<Said>) {
    let id = egui::ViewportId::from_hash_of("steer-call");
    let mut p = page.lock().unwrap();
    if let Some(said) = &said {
        let there = p.shown.is_some();
        p.open(said);
        if there {
            ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
            ctx.request_repaint_of(id);
        }
    }
    if p.shown.is_none() {
        return;
    }
    drop(p);
    let window = egui::ViewportBuilder::default().with_title(TITLE).with_app_id("steer").with_inner_size(vec2(520.0, 640.0)).with_min_inner_size(vec2(300.0, 240.0));
    let page = page.clone();
    ctx.show_viewport_deferred(id, window, move |ui, _| page.lock().unwrap().frame(ui));
}
