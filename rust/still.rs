//! Whether the person is using the computer or talking.
//!
//! While they talk, or move the mouse, click or type themselves, Steer does
//! nothing on their screen. [`Presence`] hears of each such act and keeps a
//! file, the mark, in place from the first of them until they have been quiet
//! and still for the quiet time. Every desktop command an agent runs stops at
//! that mark (see `gate/use_linux/__main__.py`), and the worker is told when
//! the mark goes, so the tasks it rested go on (see `worker.rs`).
//!
//! A command that acts without the mouse and keyboard, in a window they are not
//! using, stops only while they talk (see `gate/use_linux/beside.py`). A second
//! mark stands for that.
//!
//! Which key was pressed and what was said are never kept: only when.

use crate::used::Used;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The quiet time until a caller gives another (see [`Presence::talking`]).
pub const QUIET: Duration = Duration::from_secs(5);
/// Movement below this, in the mouse's own units and with no longer rest than
/// [`REST`] in between, is a knock on the desk and no use of the mouse.
const KNOCK: f64 = 4.0;
const REST: Duration = Duration::from_millis(500);
/// A button or key held longer than this without any other act was let go
/// unseen, as when its device was unplugged.
const HELD: Duration = Duration::from_secs(60);

/// One act of the person's hands. Keys and buttons are told apart by a number
/// that means nothing else here.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hand {
    Moved(f64, f64),
    Down(u64),
    Up(u64),
}

struct State {
    quiet: Duration,
    /// The last act, and the last one of their hands.
    last: Option<Instant>,
    hands: Option<SystemTime>,
    held: HashMap<u64, Instant>,
    moved: (f64, Option<Instant>),
    here: bool,
    /// When they last talked, in the way of `last`, while the second mark stands.
    talked: Option<Instant>,
}

impl State {
    /// How much longer they must be quiet and still; none once they have been.
    fn left(&mut self, now: Instant) -> Option<Duration> {
        self.held.retain(|_, since| now.duration_since(*since) < HELD);
        if !self.held.is_empty() {
            return Some(self.quiet);
        }
        self.quiet.checked_sub(now.duration_since(self.last?)).filter(|d| !d.is_zero())
    }
}

/// Watches for the person, and keeps the mark while they are there.
pub struct Presence {
    state: Mutex<State>,
    changed: Condvar,
    mark: PathBuf,
    talk: PathBuf,
    hands: PathBuf,
    used: Used,
}

impl Presence {
    /// Keeps its files in `dir`. `still` is called each time the person has
    /// become quiet and still, after the mark is gone.
    pub fn new(dir: &Path, still: impl Fn() + Send + 'static) -> Arc<Presence> {
        for left in ["person", "talking"] {
            let _ = std::fs::remove_file(dir.join(left)); // by a Steer that ended in the middle
        }
        let p = Arc::new(Presence {
            state: Mutex::new(State { quiet: QUIET, last: None, hands: None, held: HashMap::new(), moved: (0.0, None), here: false, talked: None }),
            changed: Condvar::new(),
            mark: dir.join("person"),
            talk: dir.join("talking"),
            hands: dir.join("hands"),
            used: Used::new(dir.join("used")),
        });
        let weak = Arc::downgrade(&p);
        thread::spawn(move || {
            while let Some(p) = weak.upgrade() {
                if p.step() {
                    still();
                }
            }
        });
        p
    }

    /// The file that stands while the person is there, for the gate. It holds
    /// Steer's process id, so no command waits on a Steer that has ended.
    pub fn mark(&self) -> &Path {
        &self.mark
    }

    /// The file that stands while they talk, whatever their hands do.
    pub fn talk(&self) -> &Path {
        &self.talk
    }

    /// The file that says when their hands last used each window.
    pub fn used(&self) -> PathBuf {
        self.hands.with_file_name("used")
    }

    /// The file with when their hands last did something, for the gate.
    pub fn hands(&self) -> &Path {
        &self.hands
    }

    /// True while they are talking or using the computer, and until they have
    /// been quiet and still for the quiet time.
    pub fn here(&self) -> bool {
        self.state.lock().unwrap().here
    }

    /// They are talking. `quiet` is the quiet time from now on.
    pub fn talking(&self, quiet: Duration) {
        let mut s = self.state.lock().unwrap();
        s.quiet = quiet;
        self.speak(&mut s, Instant::now());
        self.stir(&mut s, Instant::now());
    }

    /// They said something, and may be done `wait` from now. `quiet` is the
    /// quiet time from now on, which their hands still have to rest for.
    pub fn said(&self, quiet: Duration, wait: Duration) {
        self.state.lock().unwrap().quiet = quiet;
        self.voice(wait);
    }

    /// Something sounds like their voice, before any words are known: they are
    /// there for `hold`, unless they talk or do something meanwhile.
    pub fn voice(&self, hold: Duration) {
        let mut s = self.state.lock().unwrap();
        let now = Instant::now();
        let hold = hold.min(s.quiet);
        // As if they had last talked so long ago that `hold` of the quiet time is left.
        let Some(then) = now.checked_sub(s.quiet - hold) else { return };
        self.speak(&mut s, then);
        if s.left(now).is_none_or(|left| left < hold) {
            self.stir(&mut s, then);
        }
    }

    /// They said "go ahead", which ends the quiet time now. A key or button
    /// they still hold down keeps them there.
    pub fn go_ahead(&self) {
        let mut s = self.state.lock().unwrap();
        s.last = None;
        self.hush(&mut s);
    }

    /// Their hands did something.
    pub fn hand(&self, h: Hand) {
        let now = Instant::now();
        let mut s = self.state.lock().unwrap();
        match h {
            Hand::Moved(dx, dy) => {
                let going = s.moved.1.is_some_and(|t| now.duration_since(t) < REST);
                let far = if going { s.moved.0 } else { 0.0 } + dx.abs() + dy.abs();
                s.moved = (far, Some(now));
                if far < KNOCK {
                    return;
                }
            }
            Hand::Down(k) => {
                s.held.insert(k, now);
                self.used.press();
            }
            Hand::Up(k) => {
                s.held.remove(&k);
            }
        }
        s.hands = Some(SystemTime::now());
        self.stir(&mut s, now);
    }

    /// Puts a mark there before it returns, so nothing begins after it. It
    /// appears whole, so no command reads it empty.
    fn put(mark: &Path) {
        let new = mark.with_extension("new");
        let _ = std::fs::write(&new, std::process::id().to_string());
        let _ = std::fs::rename(&new, mark);
    }

    fn speak(&self, s: &mut State, now: Instant) {
        if s.talked.is_none() {
            Self::put(&self.talk);
        }
        s.talked = s.talked.max(Some(now));
    }

    fn hush(&self, s: &mut State) {
        if s.talked.take().is_some() {
            let _ = std::fs::remove_file(&self.talk);
        }
    }

    fn stir(&self, s: &mut State, now: Instant) {
        s.last = Some(now);
        if !s.here {
            Self::put(&self.mark);
            s.here = true;
            self.changed.notify_all();
        }
    }

    /// Waits for the next moment something may change. True when they have
    /// just become quiet and still.
    fn step(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        if !s.here {
            // Woken now and then, so the thread ends with its Presence.
            let _ = self.changed.wait_timeout(s, Duration::from_secs(1)).unwrap();
            return false;
        }
        if s.talked.is_some_and(|t| t.elapsed() >= s.quiet) {
            self.hush(&mut s);
        }
        if let Some(left) = s.left(Instant::now()) {
            drop(s);
            thread::sleep(left.min(Duration::from_millis(100)));
            return false;
        }
        // When their hands last did something is written first: a command let
        // through by the mark's going must know whether the screen is still
        // the one it was planned on.
        if let Some(at) = s.hands.take() {
            let at = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
            let _ = std::fs::write(&self.hands, format!("{at:.3}"));
        }
        self.hush(&mut s);
        let _ = std::fs::remove_file(&self.mark);
        s.here = false;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const SHORT: Duration = Duration::from_millis(300);

    fn presence(name: &str) -> (Arc<Presence>, Arc<AtomicUsize>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("steer-still-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let stills = Arc::new(AtomicUsize::new(0));
        let n = stills.clone();
        let p = Presence::new(&dir, move || {
            n.fetch_add(1, Ordering::SeqCst);
        });
        p.state.lock().unwrap().quiet = SHORT;
        (p, stills, dir)
    }

    fn nap(ms: u64) {
        thread::sleep(Duration::from_millis(ms));
    }

    #[test]
    fn go_ahead_ends_the_quiet_time_until_they_talk_again() {
        let dir = std::env::temp_dir().join(format!("steer-go-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = Presence::new(&dir, || {});
        let soon = |here: bool| {
            let t = Instant::now();
            while p.here() != here && t.elapsed() < Duration::from_secs(2) {
                thread::sleep(Duration::from_millis(5));
            }
            p.here() == here
        };
        p.talking(Duration::from_secs(60));
        assert!(p.here());
        p.go_ahead();
        assert!(soon(false), "they are done at once");
        p.talking(Duration::from_secs(60));
        assert!(p.here(), "and there again as they go on");
        p.hand(Hand::Down(1));
        p.go_ahead();
        thread::sleep(Duration::from_millis(250));
        assert!(p.here(), "a key they hold keeps them there");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn talking_holds_the_mark_until_the_quiet_time_has_passed() {
        let (p, stills, _dir) = presence("talk");
        assert!(!p.here() && !p.mark().exists());
        for _ in 0..4 {
            p.talking(SHORT);
            assert!(p.mark().exists(), "the mark is there at once");
            nap(150);
        }
        assert!(p.here(), "words keep coming, so he is still talking");
        nap(450);
        assert!(!p.here() && !p.mark().exists());
        assert_eq!(stills.load(Ordering::SeqCst), 1);
        assert!(!p.hands().exists(), "talk alone leaves the screen as it was");
    }

    #[test]
    fn hands_hold_it_too_and_a_held_button_holds_it_throughout() {
        let (p, stills, _dir) = presence("hands");
        p.hand(Hand::Down(1));
        nap(700);
        assert!(p.here(), "a button held down is a hand at work");
        p.hand(Hand::Up(1));
        nap(150);
        assert!(p.here());
        nap(450);
        assert!(!p.here());
        assert_eq!(stills.load(Ordering::SeqCst), 1);
        let at: f64 = std::fs::read_to_string(p.hands()).unwrap().parse().unwrap();
        let ago = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() - at;
        assert!((0.3..1.0).contains(&ago), "the last act, not the end of the wait: {ago}");
    }

    #[test]
    fn their_voice_has_a_mark_of_its_own_that_their_hands_do_not_hold() {
        let (p, _, _dir) = presence("voice");
        p.hand(Hand::Down(1));
        assert!(p.mark().exists() && !p.talk().exists(), "hands alone");
        p.voice(Duration::from_millis(100));
        assert!(p.talk().exists(), "a voice is heard while their hands are at work");
        nap(250);
        assert!(!p.talk().exists() && p.mark().exists(), "the voice ended, the hands did not");
        p.talking(SHORT);
        assert!(p.talk().exists());
        p.go_ahead();
        assert!(!p.talk().exists());
    }

    #[test]
    fn a_knock_on_the_desk_is_no_use_of_the_mouse() {
        let (p, _, _dir) = presence("knock");
        p.hand(Hand::Moved(1.0, 0.0));
        p.hand(Hand::Moved(0.0, -1.0));
        assert!(!p.here());
        nap(600);
        p.hand(Hand::Moved(1.0, 1.0));
        assert!(!p.here(), "a rest in between starts the count again");
        p.hand(Hand::Moved(2.0, 1.0));
        assert!(p.here());
    }
}
