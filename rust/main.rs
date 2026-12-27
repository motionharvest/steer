//! Steer: a small pill near the top of the screen, with the whole session
//! running behind it (listener, voice, intent layer and worker; see
//! `session.rs`). panel.rs draws the circle.
//!
//!   steer                                the circle and a live session
//!   steer --rehearse                     the worker's agent is a stand-in that
//!                                        never touches the desktop
//!   steer --headless                     no circle; session events as JSON lines
//!   steer --source <name>                listen to this PulseAudio/PipeWire source
//!   steer --audio-cmd "<cmd>"            raw s16le 16 kHz mono audio from a command
//!   steer --desktop-cmd "<cmd>"          the same, for the others on a call
//!   steer --call                         a call is under way from the start
//!   steer --script rust/demo.jsonl       the circle alone, drawing scripted events
//!
//! Opening Steer again pulses the circle so it can be found, and starts no second
//! one. The circle's Quit (a right click), Ctrl-C and SIGTERM stop everything, the
//! worker's agent included. With STEER_LOG set, Steer also writes the
//! session's events to stdout as JSON lines.

use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use steer::session::{Config, Session};
use steer::trace_box::{self, TraceBox};
use steer::settings::{self, Settings};
use steer::events::{Event, Model};
use steer::{memory, panel, source, x11};

const HELP: &str = "steer [--rehearse] [--headless] [--source <name>] [--audio-cmd \"<cmd>\"] [--desktop-cmd \"<cmd>\"] [--call] [--script <events.jsonl | ->]";

/// Steer's window: the circle, and room around it for its ring and bubble.
struct Steer {
    model: Model,
    /// The session's events; none as another session begins in its place.
    events: Receiver<Option<Event>>,
    shown: bool,
    /// Set by a second launch of Steer, which asks the running one to show itself.
    show_asked: Arc<AtomicBool>,
    s: panel::Circle,
    /// The window's X id, once known, and the display it is shaped through.
    window: Option<u32>,
    display: Option<x11::Display>,
    /// Where the window's top left is on the desktop; Steer moves it itself.
    at: egui::Pos2,
    /// The pointer and the window when the button last went down on the circle,
    /// where a drag starts from.
    press: Option<((i32, i32), egui::Pos2)>,
    /// While the circle is dragged: the pointer and the window where the drag began.
    drag: Option<((i32, i32), egui::Pos2)>,
    /// The input region last set, so it is set again only when it changes.
    hit: Vec<x11::Rect>,
    /// Showing the window clears its input region, so for the first seconds
    /// after the start the region is set again on every frame.
    started: std::time::Instant,
    monitors: Vec<x11::Rect>,
    /// The running session, which the menu's Show trace speaks to; none for a script.
    session: Arc<Mutex<Option<Arc<Session>>>>,
    /// The trace, in a window of its own.
    trace: Arc<Mutex<TraceBox>>,
    settings: Arc<Mutex<Settings>>,
    /// Starts the session again on what the settings now say; none for a script.
    again: Option<Arc<dyn Fn() + Send + Sync>>,
    /// The settings changed, and Steer starts again once no task is worked on.
    stale: bool,
    /// Something is not set up, so the settings are to open by themselves.
    ask: Arc<AtomicBool>,
}

/// Where the pill's middle was left, kept between runs.
const POSITION_FILE: &str = "pill-position.json";
/// The same from before it was a pill: its window's top left, with the middle there.
const CIRCLE_FILE: (&str, egui::Vec2) = ("s-position.json", egui::vec2(380.0, 35.0));

/// A file that is there while the speaker is off, kept between runs.
const SPEAKER_OFF_FILE: &str = "speaker-off";

fn keep_speaker(on: bool) {
    let dir = memory::state_dir();
    let file = dir.join(SPEAKER_OFF_FILE);
    let kept = match on {
        true => std::fs::remove_file(file).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }),
        false => std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(file, "")),
    };
    if let Err(e) = kept {
        eprintln!("steer: the speaker's switch could not be kept: {e}");
    }
}

/// The window's first place: with the pill where it was left, if that is still
/// on a monitor, else at the top middle of the primary monitor's free area.
fn first_position() -> egui::Pos2 {
    let area = x11::primary_work_area().unwrap_or(x11::Rect { x: 0, y: 0, width: 1920, height: 1080 });
    let default = egui::pos2(area.x as f32 + area.width as f32 / 2.0, area.y as f32 + panel::MIDDLE.y);
    let left = memory::saved_place(POSITION_FILE).map(|(x, y)| egui::pos2(x, y));
    let left = left.or_else(|| memory::saved_place(CIRCLE_FILE.0).map(|(x, y)| egui::pos2(x, y) + CIRCLE_FILE.1));
    let monitors = x11::Display::open().map(|d| d.monitors()).unwrap_or_default();
    let on = left.and_then(|p| Some((p, x11::monitor_at(&monitors, p.x as i32, p.y as i32)?)));
    let middle = on.map_or(default, |(p, m)| {
        // Wholly on it, since the pill is wider than the circle was.
        let m = egui::Rect::from_min_size(egui::pos2(m.x as f32, m.y as f32), egui::vec2(m.width as f32, m.height as f32)).shrink2(panel::HALF);
        p.max(m.min).min(m.max)
    });
    middle - panel::MIDDLE
}

impl Steer {
    /// The bubble opens to the right of the circle, or to its left when the circle
    /// is near its monitor's right edge.
    fn side(&self) -> panel::Side {
        let s = panel::center(self.at);
        match x11::monitor_at(&self.monitors, s.x as i32, s.y as i32) {
            Some(m) if s.x > (m.x + m.width) as f32 - panel::HALF.x - 350.0 => panel::Side::Left,
            _ => panel::Side::Right,
        }
    }

    /// Lets clicks through the whole window but the rectangles the circle takes them in.
    fn shape_input(&mut self, hit: &[egui::Rect]) {
        let rects: Vec<x11::Rect> = hit
            .iter()
            .map(|r| x11::Rect { x: r.min.x.floor() as i32, y: r.min.y.floor() as i32, width: r.width().ceil() as i32, height: r.height().ceil() as i32 })
            .collect();
        if rects == self.hit && self.started.elapsed() > std::time::Duration::from_secs(4) {
            return;
        }
        if let (Some(w), Some(d)) = (self.window, &self.display) {
            d.set_input_region(w, &rects);
            self.hit = rects;
        }
    }

    /// While the circle is dragged the window follows the pointer. The pointer is
    /// read from the desktop, since the window moves under it.
    fn follow_drag(&mut self, ctx: &egui::Context, actions: &panel::Actions) {
        if actions.pressed {
            self.press = self.display.as_ref().and_then(|d| d.pointer()).map(|p| (p, self.at));
        }
        if actions.drag_started {
            self.drag = self.press.or_else(|| self.display.as_ref().and_then(|d| d.pointer()).map(|p| (p, self.at)));
        }
        let Some(((px, py), from)) = self.drag else { return };
        if let Some((x, y)) = self.display.as_ref().and_then(|d| d.pointer()) {
            let to = from + egui::vec2((x - px) as f32, (y - py) as f32);
            if to != self.at {
                self.at = to;
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(to));
            }
        }
        if actions.drag_stopped || !ctx.input(|i| i.pointer.primary_down()) {
            self.drag = None;
            self.monitors = self.display.as_ref().map(|d| d.monitors()).unwrap_or_default();
            let middle = panel::center(self.at);
            memory::save_place(POSITION_FILE, (middle.x, middle.y));
        }
    }
}

impl eframe::App for Steer {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Some(e) => {
                    self.trace.lock().unwrap().event(&e);
                    self.model.apply(e);
                }
                None => {
                    self.model = Model::default();
                    self.trace.lock().unwrap().words = Default::default();
                }
            }
        }
        if !self.shown {
            // The window was created hidden so its no-focus hints were in
            // place before the window manager first saw it mapped.
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            self.shown = true;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.show_asked.swap(false, Ordering::SeqCst) {
            self.s.pulse = Some(std::time::Instant::now());
        }
        let side = self.side();
        let (open, missing) = {
            let mut s = self.settings.lock().unwrap();
            self.stale |= s.take_changed();
            (s.is_open(), s.missing() > 0)
        };
        // A request counts once it has started: until then it is still being made.
        let (count, join) = {
            let b = self.trace.lock().unwrap();
            (self.model.tasks.iter().filter(|t| matches!(t.status.as_str(), "waiting" | "working" | "held") && !b.words.held_back(&t.id)).count(), b.join)
        };
        // The window never has the keyboard and hears no click outside itself,
        // so the desktop is asked what would close the menu.
        if let Some(d) = &self.display {
            let open = self.s.menu_open();
            d.watch_menu(open);
            if open {
                let (escape, press) = d.menu_events();
                let at = ui.input(|i| i.viewport().inner_rect).map_or(self.at, |r| r.min);
                let pointer = d.pointer_pressed().map(|((x, y), down)| (egui::pos2(x as f32, y as f32) - at.to_vec2(), down || press));
                self.s.dismiss(pointer, escape);
            }
        }
        let actions = panel::draw(ui, &self.model, &mut self.s, side, open, missing, count, join);
        let asked = self.ask.swap(false, Ordering::SeqCst) && !open;
        if actions.settings || asked {
            settings::toggle(&self.settings, ui.ctx(), panel::center(self.at) + egui::vec2(0.0, panel::HALF.y));
        }
        settings::show(&self.settings, ui.ctx());
        if self.stale && !self.model.tasks.iter().any(|t| t.status == "working") {
            self.stale = false;
            if let Some(again) = &self.again {
                again();
            }
        }
        if let Some(open) = actions.show_trace {
            let session = self.session.lock().unwrap().clone();
            match session {
                Some(s) => s.show_trace(open),
                None => self.model.trace_open = open,
            }
        }
        if let Some(on) = actions.pause {
            let session = self.session.lock().unwrap().clone();
            match session {
                Some(s) => s.pause(on),
                None => self.model.paused = on,
            }
        }
        if let Some(on) = actions.microphone {
            let session = self.session.lock().unwrap().clone();
            match session {
                Some(s) => s.microphone(on),
                None => self.model.paused = !on,
            }
        }
        if let Some(on) = actions.speaker {
            let session = self.session.lock().unwrap().clone();
            match session {
                Some(s) => s.speaker(on),
                None => steer::scope::SPEAKER.turn(!on),
            }
            keep_speaker(on);
        }
        if actions.not_a_call {
            let session = self.session.lock().unwrap().clone();
            match session {
                Some(s) => s.not_a_call(),
                None => print_line(&serde_json::json!({ "type": "not_a_call" })),
            }
        }
        self.shape_input(&actions.hit);
        if self.started.elapsed() < std::time::Duration::from_secs(4) {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        }
        self.follow_drag(ui.ctx(), &actions);
        // The panel goes by where the pill is, as the desktop may keep its window
        // short of where it was dragged.
        // During a drag it goes by where the pill was just sent, so the two
        // windows move in the same frame.
        let at = ui.input(|i| i.viewport().inner_rect).filter(|_| self.drag.is_none()).map_or(self.at, |r| r.min);
        if let Some((item, act)) = trace_box::show(&self.trace, ui.ctx(), &self.model, panel::center(at), actions.voice, self.window) {
            let session = self.session.lock().unwrap().clone();
            match session {
                Some(s) => s.trace_act(item, act),
                // A script has no tree of its own to change: whoever plays it is told.
                None => print_line(&serde_json::json!({ "type": "trace_act", "item": item, "act": act })),
            }
        }
        if actions.quit {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

fn print_line(e: &serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{e}");
    let _ = out.flush();
}

/// Ctrl-C and SIGTERM stop the session, then the process.
fn stop_on_signals(session: Arc<Mutex<Option<Arc<Session>>>>) {
    let mut signals = Signals::new([SIGINT, SIGTERM]).expect("signal handlers");
    std::thread::spawn(move || {
        if signals.forever().next().is_some() {
            let s = session.lock().unwrap().clone();
            if let Some(s) = s {
                s.stop();
            }
            std::process::exit(0);
        }
    });
}

fn main() -> eframe::Result {
    let mut script = None;
    let mut headless = false;
    let mut on_a_call = false;
    let mut config = Config::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            // For an agent's program, which gets a tool server's key only so.
            "--tool" => {
                eprintln!("{}", steer::tools::become_server(&args.next().unwrap_or_default()));
                std::process::exit(1);
            }
            "--tool-key" => {
                println!("{}", steer::tools::headers(&args.next().unwrap_or_default()));
                return Ok(());
            }
            "--script" => script = args.next(),
            "--headless" => headless = true,
            "--rehearse" => config.rehearse = true,
            "--source" => config.source = args.next(),
            "--audio-cmd" => config.audio_cmd = args.next(),
            "--desktop-cmd" => config.desktop_cmd = args.next(),
            "--call" => on_a_call = true,
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            other => {
                eprintln!("steer: unknown argument {other}\n{HELP}");
                std::process::exit(2);
            }
        }
    }

    // A Steer already running is asked to show itself, and this one ends.
    let show_asked = Arc::new(AtomicBool::new(false));
    let call = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir).join("steer.sock");
    if !headless && script.is_none() {
        if std::os::unix::net::UnixStream::connect(&call).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&call);
        if let Ok(listener) = std::os::unix::net::UnixListener::bind(&call) {
            let show = show_asked.clone();
            std::thread::spawn(move || {
                for _ in listener.incoming() {
                    show.store(true, Ordering::SeqCst);
                }
            });
        }
    }

    steer::scope::SPEAKER.turn(memory::state_dir().join(SPEAKER_OFF_FILE).exists());

    let session: Arc<Mutex<Option<Arc<Session>>>> = Arc::new(Mutex::new(None));
    stop_on_signals(session.clone());

    if headless {
        let s = Arc::new(Session::start(config, Arc::new(|e| print_line(&e))));
        if on_a_call {
            s.call(true);
        }
        *session.lock().unwrap() = Some(s);
        loop {
            std::thread::park();
        }
    }

    let at = first_position();
    let viewport = egui::ViewportBuilder::default()
        .with_title("Steer")
        .with_app_id("steer")
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(false)
        .with_visible(false)
        .with_position(at)
        .with_inner_size(panel::WINDOW);
    let options = eframe::NativeOptions { viewport, ..Default::default() };

    let running = session.clone();
    let shared = session.clone();
    let result = eframe::run_native(
        "Steer",
        options,
        Box::new(move |cc| {
            let window = cc.window_handle().ok().and_then(|handle| match handle.as_raw() {
                RawWindowHandle::Xlib(h) => Some(h.window as u32),
                RawWindowHandle::Xcb(h) => Some(h.window.get()),
                _ => None,
            });
            if let Some(w) = window {
                if let Err(err) = x11::make_unfocusable(w) {
                    eprintln!("steer: could not keep the circle from taking focus: {err}");
                }
            }
            let display = x11::Display::open();
            // Until the first frame shapes it, the window takes no clicks at all.
            if let (Some(w), Some(d)) = (window, &display) {
                d.set_input_region(w, &[]);
            }
            let monitors = display.as_ref().map(|d| d.monitors()).unwrap_or_default();
            panel::install_fonts(&cc.egui_ctx);
            let (tx, rx) = channel();
            let ctx = cc.egui_ctx.clone();
            let (settings, ask): (Arc<Mutex<Settings>>, Arc<AtomicBool>) = Default::default();
            let mut again: Option<Arc<dyn Fn() + Send + Sync>> = None;
            if let Some(path) = script {
                source::spawn(path, move |event| {
                    let _ = tx.send(Some(event));
                    ctx.request_repaint();
                })?;
            } else {
                let log = std::env::var_os("STEER_LOG").is_some();
                let tx = Arc::new(Mutex::new(tx));
                // One session at a time, each on a thread of its own: the one
                // before ends first, and nothing it still tells is shown.
                let current: Arc<Mutex<Arc<AtomicBool>>> = Arc::default();
                let begin: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                    let (tx, ctx, config, running, current) = (tx.clone(), ctx.clone(), config.clone(), running.clone(), current.clone());
                    std::thread::spawn(move || {
                        let mut over = current.lock().unwrap();
                        over.store(true, Ordering::SeqCst);
                        let before = running.lock().unwrap().take();
                        if let Some(s) = before {
                            s.stop();
                            let _ = tx.lock().unwrap().send(None);
                        }
                        let mine = Arc::new(AtomicBool::new(false));
                        *over = mine.clone();
                        let sink = move |e| {
                            if mine.load(Ordering::SeqCst) {
                                return;
                            }
                            if log {
                                print_line(&e);
                            }
                            if let Ok(event) = serde_json::from_value(e) {
                                let _ = tx.lock().unwrap().send(Some(event));
                                ctx.request_repaint();
                            }
                        };
                        let s = Arc::new(Session::start(config, Arc::new(sink)));
                        if on_a_call {
                            s.call(true);
                        }
                        *running.lock().unwrap() = Some(s);
                    });
                });
                begin();
                again = Some(begin);
                let show = ask.clone();
                settings::look(&settings, &cc.egui_ctx, Some(Box::new(move || show.store(true, Ordering::SeqCst))));
            }
            Ok(Box::new(Steer {
                model: Model::default(),
                events: rx,
                shown: false,
                show_asked,
                s: panel::Circle::default(),
                window,
                display,
                at,
                press: None,
                drag: None,
                hit: vec![],
                started: std::time::Instant::now(),
                monitors,
                session: shared,
                trace: Arc::new(Mutex::new(TraceBox::new(panel::center(at)))),
                settings,
                again,
                stale: false,
                ask,
            }))
        }),
    );
    // The window closed: the circle's Quit, or the window manager.
    let s = session.lock().unwrap().take();
    if let Some(s) = s {
        s.stop();
    }
    result
}
