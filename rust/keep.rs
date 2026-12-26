//! Keeps the trace and its tasks across a restart.
//!
//! The tree, whether its box is open, and every task are written to one file
//! in Steer's state folder a moment after they change, so a crash loses at
//! most the last fraction of a second. The file is replaced whole, never
//! written in place, and only the user can read it.
//!
//! When Steer starts, all of it comes back as it was, except that nothing
//! works: what was running or waiting is paused, until the user resumes it or
//! says "go ahead". A task then goes on in the session its agent left. A Steer
//! that was told to stop listening comes back not listening.

use crate::{trace, worker};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

/// How long changes are gathered before they are written.
const GATHER: Duration = Duration::from_millis(150);

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    pub trace: trace::Kept,
    pub tasks: Vec<worker::Kept>,
    /// The user had told Steer to stop listening.
    pub paused: bool,
}

/// Reads what was kept. A file that cannot be read is set aside, not lost.
pub fn read(path: &Path) -> Kept {
    let Ok(text) = std::fs::read_to_string(path) else { return Kept::default() };
    serde_json::from_str(&text).unwrap_or_else(|e| {
        eprintln!("steer: the kept trace could not be read, and is set aside: {e}");
        let _ = std::fs::rename(path, path.with_extension("json.unread"));
        Kept::default()
    })
}

pub(crate) fn write(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(text.as_bytes())?;
    // On the disk before it takes the old one's place, should the power go.
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

#[derive(Default)]
struct State {
    changed: bool,
    done: bool,
}

/// Writes the file whenever something changed.
pub struct Keeper {
    state: Mutex<State>,
    wake: Condvar,
}

impl Keeper {
    pub fn new() -> Arc<Keeper> {
        Arc::new(Keeper { state: Mutex::default(), wake: Condvar::new() })
    }

    /// Something in the tree or its tasks may have changed.
    pub fn changed(&self) {
        self.state.lock().unwrap().changed = true;
        self.wake.notify_all();
    }

    /// Starts writing what `take` gives, after each change.
    pub fn run(self: &Arc<Self>, path: PathBuf, take: impl Fn() -> Option<Kept> + Send + 'static) -> thread::JoinHandle<()> {
        let keeper = self.clone();
        thread::spawn(move || {
            let mut last = String::new();
            loop {
                let mut s = keeper.state.lock().unwrap();
                while !s.changed && !s.done {
                    s = keeper.wake.wait(s).unwrap();
                }
                let done = s.done;
                drop(s);
                if !done {
                    thread::sleep(GATHER);
                }
                keeper.state.lock().unwrap().changed = false;
                let Some(text) = take().and_then(|k| serde_json::to_string(&k).ok()) else { return };
                if text != last {
                    match write(&path, &text) {
                        Ok(()) => last = text,
                        Err(e) => eprintln!("steer: could not keep the trace: {e}"),
                    }
                }
                if done {
                    return;
                }
            }
        })
    }

    /// Writes once more and then no more, so that nothing which happens as
    /// Steer closes is kept.
    pub fn finish(&self) {
        self.state.lock().unwrap().done = true;
        self.wake.notify_all();
    }
}
