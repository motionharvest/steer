//! Which windows the user's own hands have used, and when.
//!
//! A task may have opened a window that the user then goes on with. It is
//! theirs from then on, and is not closed when the task ends. Each press of a
//! key, a button or the wheel counts for the window it goes to; the pointer
//! merely passing over one does not. The gate reads the file this writes
//! (gate/use_linux/tidy.py): one line for each window, `<id> <seconds>`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt, Window};
use x11rb::rust_connection::RustConnection;

/// A click gives its window the focus a moment later.
const AFTER: Duration = Duration::from_millis(400);

pub struct Used(SyncSender<()>);

impl Used {
    pub fn new(file: PathBuf) -> Used {
        let (tx, rx) = sync_channel::<()>(1);
        std::thread::spawn(move || {
            let Ok(screen) = Screen::open() else { return };
            let mut seen: HashMap<Window, f64> = HashMap::new();
            while rx.recv().is_ok() {
                // At once, and again when the press has had its effect.
                for wait in [Duration::ZERO, AFTER] {
                    std::thread::sleep(wait);
                    let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
                    for w in screen.at_hand() {
                        seen.insert(w, at);
                    }
                    let lines: String = seen.iter().map(|(w, at)| format!("{w} {at:.3}\n")).collect();
                    let new = file.with_extension("new");
                    if std::fs::write(&new, lines).is_ok() {
                        let _ = std::fs::rename(&new, &file);
                    }
                }
                if let Err(RecvTimeoutError::Disconnected) = rx.recv_timeout(Duration::ZERO) {
                    return;
                }
            }
        });
        Used(tx)
    }

    /// The user pressed something. Presses that come faster than they are
    /// looked at count as one.
    pub fn press(&self) {
        let _ = self.0.try_send(());
    }
}

struct Screen {
    conn: RustConnection,
    root: Window,
    active: Atom,
    stacking: Atom,
}

impl Screen {
    fn open() -> Result<Screen, Box<dyn std::error::Error>> {
        let (conn, n) = x11rb::connect(None)?;
        let root = conn.setup().roots[n].root;
        let atom = |name: &str| -> Result<Atom, Box<dyn std::error::Error>> { Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom) };
        let (active, stacking) = (atom("_NET_ACTIVE_WINDOW")?, atom("_NET_CLIENT_LIST_STACKING")?);
        Ok(Screen { conn, root, active, stacking })
    }

    fn list(&self, name: Atom) -> Vec<Window> {
        let got = self.conn.get_property(false, self.root, name, AtomEnum::WINDOW, 0, 1024).ok().and_then(|c| c.reply().ok());
        got.and_then(|p| p.value32().map(|v| v.collect())).unwrap_or_default()
    }

    /// The active window, and the one under the pointer.
    fn at_hand(&self) -> Vec<Window> {
        let mut out: Vec<Window> = self.list(self.active).into_iter().filter(|w| *w != 0).collect();
        let Some(p) = self.conn.query_pointer(self.root).ok().and_then(|c| c.reply().ok()) else { return out };
        out.extend(self.list(self.stacking).into_iter().rev().find(|&w| self.holds(w, p.root_x, p.root_y).unwrap_or(false)));
        out
    }

    fn holds(&self, w: Window, x: i16, y: i16) -> Option<bool> {
        use x11rb::protocol::xproto::MapState;
        let g = self.conn.get_geometry(w).ok()?.reply().ok()?;
        let at = self.conn.translate_coordinates(self.root, w, x, y).ok()?.reply().ok()?;
        let shown = self.conn.get_window_attributes(w).ok()?.reply().ok()?.map_state == MapState::VIEWABLE;
        Some(shown && (0..g.width as i32).contains(&(at.dst_x as i32)) && (0..g.height as i32).contains(&(at.dst_y as i32)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a display with a window under the pointer, such as a hidden one:
    /// `USED_FILE=/tmp/used cargo test --lib used -- --ignored`
    #[test]
    #[ignore]
    fn a_press_counts_for_the_window_at_hand() {
        let file = PathBuf::from(std::env::var("USED_FILE").unwrap());
        let used = Used::new(file.clone());
        used.press();
        std::thread::sleep(AFTER * 3);
        assert!(!std::fs::read_to_string(file).unwrap().is_empty());
    }
}
