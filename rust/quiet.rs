//! Steer's stand-in for use-linux's overlay: it draws nothing, and turns the
//! pointer orange while an agent's command drives the real mouse or keyboard.
//!
//! Every use-linux command an agent runs goes through the gate's quiet.py,
//! which sends the tool's overlay events here instead of to use-linux's own
//! overlay (see gate/use_linux/quiet.py). The events are JSON lines over a
//! Unix socket, one connection for each command's process. This listener
//! reads them for one thing: whether the command drives input. A command
//! does when it sends a `status` for an input command, or a `click`, `drag`
//! or `scroll` mark, without the `background` flag that use-linux sets on
//! steps it does through the accessibility tree instead. From that moment
//! until the command's process ends, plus a short linger so a batch of quick
//! commands reads as one, the pointer is orange.
//!
//! It also hears the user's own hands on the mouse and keyboard (see
//! shake.rs) and tells the [`Presence`], whose mark makes the commands pause.
//!
//! Shaking the real mouse while a command drives input, or within
//! a moment (`shake::AFTER`) of one that the first movement paused, takes the mouse
//! back: the arrow goes at once, a mark file tells the commands still running
//! to send no more input (quiet.py checks it before each input event), and
//! the worker is told, so it stops the working tasks.
//! Input that releases a button or key still goes through, so nothing is
//! left held down.
//!
//! A capture asks the overlay to hide and waits for the answer. The orange
//! arrow is the one thing Steer draws over the screen, so the answer goes
//! back once the arrow is off the screen, or at once when it is not showing;
//! the arrow comes back when the capture says "show" or its command ends.

use crate::pointer::Pointer;
use crate::shake::{self, TakeBack};
use crate::still::Presence;
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// use-linux commands that take the mouse or keyboard, or the focus, from the user.
const INPUT_COMMANDS: [&str; 10] = ["click", "drag", "scroll", "move", "key", "type", "set-value", "file-dialog", "focus", "ready"];

/// The pointer stays orange this long after the last input command ends.
pub const LINGER: Duration = Duration::from_millis(450);

/// Whether one overlay event means the command is driving input now.
pub fn drives_input(event: &Value) -> bool {
    if event["background"].as_bool() == Some(true) {
        return false;
    }
    match event["kind"].as_str() {
        Some("click" | "drag" | "scroll") => true,
        Some("status") => event["command"].as_str().is_some_and(|c| INPUT_COMMANDS.contains(&c)),
        _ => false,
    }
}

/// What the command threads and the pointer thread share.
#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    /// How many commands are driving input right now.
    driving: AtomicUsize,
    /// How many captures are waiting for, or holding, a screen with no arrow.
    hiding: AtomicUsize,
    /// The orange arrow is on the screen now.
    arrow_shown: AtomicBool,
    /// The user shook the mouse to take it back; cleared once no command
    /// drives input any more.
    taken_back: AtomicBool,
}

/// What the worker is told when the user takes the mouse back.
pub type OnTakeBack = Arc<dyn Fn() + Send + Sync>;

/// The mark file that tells running commands the user took the mouse back.
pub fn yield_path(socket: &Path) -> PathBuf {
    let mut p = socket.as_os_str().to_owned();
    p.push(".yield");
    PathBuf::from(p)
}

/// The running listener. Dropping it stops it and puts the pointer back.
pub struct Quiet {
    path: PathBuf,
    shared: Arc<Shared>,
    /// The thread that colours the pointer; joined at the drop, so the
    /// pointer is back to its own colour before the drop returns.
    painter: Option<std::thread::JoinHandle<()>>,
}

impl Quiet {
    /// Listens at `path`. With `pointer` false the pointer is never changed,
    /// as in a rehearsal, where no agent touches the desktop, and the user's
    /// hands are not heard.
    pub fn start(path: &Path, pointer: bool, presence: Option<Arc<Presence>>, on_take_back: Option<OnTakeBack>) -> std::io::Result<Quiet> {
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)?;
        let shared = Arc::new(Shared::default());
        {
            let shared = shared.clone();
            std::thread::spawn(move || {
                for conn in listener.incoming() {
                    if shared.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(conn) = conn {
                        let shared = shared.clone();
                        std::thread::spawn(move || serve(conn, &shared));
                    }
                }
            });
        }
        let _ = std::fs::remove_file(yield_path(path));
        let painter = pointer.then(|| {
            let (shared, marker) = (shared.clone(), yield_path(path));
            std::thread::spawn(move || paint(&shared, &marker))
        });
        if pointer {
            let (shared, marker) = (shared.clone(), yield_path(path));
            std::thread::spawn(move || {
                let mut take_back = TakeBack::default();
                let result = shake::watch(|hand| {
                    if shared.stop.load(Ordering::SeqCst) {
                        return false;
                    }
                    // Read before the mark can end the command.
                    let driving = shared.driving.load(Ordering::SeqCst) > 0;
                    if let Some(p) = &presence {
                        p.hand(hand);
                    }
                    if take_back.feed(hand, driving, Instant::now()) && !shared.taken_back.load(Ordering::SeqCst) {
                        shared.taken_back.store(true, Ordering::SeqCst);
                        let _ = std::fs::write(&marker, "the user took back the mouse");
                        if let Some(f) = &on_take_back {
                            f();
                        }
                    }
                    true
                });
                if let Err(e) = result {
                    eprintln!("steer: the user's own mouse and keyboard cannot be heard here: {e}");
                }
            });
        }
        Ok(Quiet { path: path.to_path_buf(), shared, painter })
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.path); // wakes the accept loop so it ends
        let _ = std::fs::remove_file(&self.path);
        if let Some(p) = self.painter.take() {
            let _ = p.join();
        }
    }
}

/// Reads one command's events until its process closes the connection.
fn serve(conn: UnixStream, shared: &Shared) {
    let Ok(mut reply) = conn.try_clone() else { return };
    let (mut counted, mut hiding) = (false, false);
    for line in BufReader::new(conn).lines() {
        let Ok(line) = line else { break };
        let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
        match event["kind"].as_str() {
            Some("hide") => {
                if !hiding {
                    hiding = true;
                    shared.hiding.fetch_add(1, Ordering::SeqCst);
                }
                if event["reply"] == true {
                    wait_for_no_arrow(shared);
                    let _ = reply.write_all(b"{\"ok\": true, \"kind\": \"hide\"}\n");
                }
            }
            Some("show") if hiding => {
                hiding = false;
                shared.hiding.fetch_sub(1, Ordering::SeqCst);
            }
            _ => {}
        }
        if !counted && drives_input(&event) {
            counted = true;
            shared.driving.fetch_add(1, Ordering::SeqCst);
        }
    }
    if counted {
        shared.driving.fetch_sub(1, Ordering::SeqCst);
    }
    if hiding {
        shared.hiding.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Waits, at most a fifth of a second, until the arrow is off the screen. An
/// arrow that was showing gets a little longer, for the compositor to draw
/// the screen without it.
fn wait_for_no_arrow(shared: &Shared) {
    if !shared.arrow_shown.load(Ordering::SeqCst) {
        return;
    }
    let until = Instant::now() + Duration::from_millis(200);
    while shared.arrow_shown.load(Ordering::SeqCst) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(3));
    }
    std::thread::sleep(ARROW_GONE);
}

/// After the arrow is taken off, the compositor's next frame.
const ARROW_GONE: Duration = Duration::from_millis(40);

/// Keeps the orange arrow in step with the commands: shown while one drives
/// input and no capture is under way, following the pointer every 8
/// milliseconds; otherwise gone, looked at again every 30.
fn paint(shared: &Shared, marker: &Path) {
    let Some(mut pointer) = Pointer::new() else {
        eprintln!("steer: the pointer cannot turn orange here (no XFIXES, 32-bit visual or cursor theme)");
        return;
    };
    let mut last_driving: Option<Instant> = None;
    while !shared.stop.load(Ordering::SeqCst) {
        let now = Instant::now();
        if shared.driving.load(Ordering::SeqCst) > 0 {
            last_driving = Some(now);
        } else if shared.taken_back.swap(false, Ordering::SeqCst) {
            // The commands that were driving have ended: the next may drive again.
            let _ = std::fs::remove_file(marker);
        }
        let orange = last_driving.is_some_and(|t| now - t < LINGER)
            && shared.hiding.load(Ordering::SeqCst) == 0
            && !shared.taken_back.load(Ordering::SeqCst);
        pointer.set(orange);
        shared.arrow_shown.store(pointer.shown(), Ordering::SeqCst);
        if orange {
            pointer.follow();
        }
        std::thread::sleep(Duration::from_millis(if orange { 8 } else { 30 }));
    }
    pointer.set(false);
    shared.arrow_shown.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn input_steps_drive_and_background_or_looking_steps_do_not() {
        assert!(drives_input(&json!({"kind": "status", "command": "click"})));
        assert!(drives_input(&json!({"kind": "status", "command": "type", "step": 2, "steps": 3})));
        assert!(drives_input(&json!({"kind": "scroll", "at": {"x": 1, "y": 2}, "direction": "down"})));
        assert!(!drives_input(&json!({"kind": "status", "command": "click", "background": true})));
        assert!(!drives_input(&json!({"kind": "status", "command": "screenshot"})));
        assert!(!drives_input(&json!({"kind": "status", "command": "find"})));
        assert!(!drives_input(&json!({"kind": "ocr", "boxes": []})));
        assert!(!drives_input(&json!({"kind": "capture", "rect": {}})));
    }

    #[test]
    fn a_capture_is_answered_at_once() {
        let path = std::env::temp_dir().join(format!("steer-quiet-test-{}.sock", std::process::id()));
        let _quiet = Quiet::start(&path, false, None, None).unwrap();
        let mut conn = UnixStream::connect(&path).unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        conn.write_all(b"{\"kind\": \"hide\", \"reply\": true}\n").unwrap();
        let mut answer = String::new();
        BufReader::new(conn.try_clone().unwrap()).read_line(&mut answer).unwrap();
        assert!(answer.contains("\"ok\": true"));
    }
}
