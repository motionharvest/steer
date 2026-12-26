//! Hears the user's own hands on the mouse and keyboard, and tells when they
//! shake the mouse to take it back from Steer.
//!
//! Steer's agent moves, clicks and types through the XTEST extension, which X
//! reports as devices of its own, "Virtual core XTEST pointer" and "... XTEST
//! keyboard". The user's mouse, touchpad and keyboard are different devices.
//! XInput 2 reports every device's raw input, with the device it came from,
//! so `watch` passes on what every device but XTEST's does: what the user's
//! hands do, never the agent.
//!
//! A shake is the pointer going back and forth: `Shake` counts how often the
//! sideways or up-and-down direction reverses after a real stroke, and three
//! reversals within a second are a shake. A single nudge or a long glide
//! across the screen is not.

use crate::still::Hand;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::Event;

/// A stroke must travel this far, in the device's raw units, before turning
/// back counts as a reversal.
const STROKE: f64 = 25.0;
/// This many reversals...
const REVERSALS: usize = 3;
/// ...within this long are a shake.
const WINDOW: Duration = Duration::from_millis(1000);

/// One axis's travel: the direction it is going and how far it has gone.
#[derive(Default)]
struct Axis {
    sign: i8,
    run: f64,
}

impl Axis {
    /// Adds motion; true when it turned back after a full stroke.
    fn feed(&mut self, d: f64) -> bool {
        if d == 0.0 {
            return false;
        }
        let sign = if d > 0.0 { 1 } else { -1 };
        if sign == self.sign {
            self.run += d.abs();
            return false;
        }
        let reversed = self.sign != 0 && self.run >= STROKE;
        self.sign = sign;
        self.run = d.abs();
        reversed
    }
}

/// Tells a shake from other motion.
#[derive(Default)]
pub struct Shake {
    x: Axis,
    y: Axis,
    reversals: Vec<Instant>,
}

impl Shake {
    /// Adds one motion of the user's device; true when it completes a shake,
    /// after which it starts counting afresh.
    pub fn feed(&mut self, dx: f64, dy: f64, at: Instant) -> bool {
        if self.x.feed(dx) || self.y.feed(dy) {
            self.reversals.push(at);
        }
        self.reversals.retain(|t| at.duration_since(*t) <= WINDOW);
        if self.reversals.len() >= REVERSALS {
            *self = Shake::default();
            return true;
        }
        false
    }
}

/// A shake still takes the mouse back this long after the hand last met an
/// input command at work, since the shake's own first movement pauses it.
const AFTER: Duration = Duration::from_millis(1500);

/// Tells when a shake takes the mouse back from Steer.
#[derive(Default)]
pub struct TakeBack {
    /// When the hand last did something while a command drove input.
    drove: Option<Instant>,
    shake: Shake,
}

impl TakeBack {
    /// Adds one act of the user's hand; true when it completes a shake.
    /// `driving` says whether a command drives input now.
    pub fn feed(&mut self, hand: Hand, driving: bool, at: Instant) -> bool {
        if driving {
            self.drove = Some(at);
        }
        let Hand::Moved(dx, dy) = hand else { return false };
        if self.drove.is_none_or(|t| at.duration_since(t) > AFTER) {
            self.shake = Shake::default();
            return false;
        }
        self.shake.feed(dx, dy, at)
    }
}

/// Calls `on_hand` with each raw motion, button and key of every device but
/// XTEST's, until it returns false or the display goes away.
pub fn watch(mut on_hand: impl FnMut(Hand) -> bool) -> Result<(), Box<dyn std::error::Error>> {
    let (conn, screen_num) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen_num].root;
    conn.xinput_xi_query_version(2, 2)?.reply()?;
    let devices = conn.xinput_xi_query_device(xinput::Device::ALL)?.reply()?;
    let xtest: Vec<u16> = devices
        .infos
        .iter()
        .filter(|d| String::from_utf8_lossy(&d.name).contains("XTEST"))
        .map(|d| d.deviceid)
        .collect();
    let raw = xinput::XIEventMask::RAW_MOTION
        | xinput::XIEventMask::RAW_BUTTON_PRESS
        | xinput::XIEventMask::RAW_BUTTON_RELEASE
        | xinput::XIEventMask::RAW_KEY_PRESS
        | xinput::XIEventMask::RAW_KEY_RELEASE;
    let mask = xinput::EventMask { deviceid: xinput::Device::ALL.into(), mask: vec![raw] };
    conn.xinput_xi_select_events(root, &[mask])?;
    conn.flush()?;
    loop {
        // A button or key is numbered with its device, buttons apart from keys.
        let id = |kind: u64, device: u16, detail: u32| kind << 48 | (device as u64) << 32 | detail as u64;
        let e = match conn.wait_for_event()? {
            Event::XinputRawMotion(e) => e,
            other => {
                let (device, hand) = match other {
                    Event::XinputRawButtonPress(e) => (e.sourceid, Hand::Down(id(1, e.sourceid, e.detail))),
                    Event::XinputRawButtonRelease(e) => (e.sourceid, Hand::Up(id(1, e.sourceid, e.detail))),
                    Event::XinputRawKeyPress(e) => (e.sourceid, Hand::Down(id(2, e.sourceid, e.detail))),
                    Event::XinputRawKeyRelease(e) => (e.sourceid, Hand::Up(id(2, e.sourceid, e.detail))),
                    _ => continue,
                };
                if !xtest.contains(&device) && !on_hand(hand) {
                    return Ok(());
                }
                continue;
            }
        };
        if xtest.contains(&e.sourceid) {
            continue;
        }
        // The raw values come in axis order for the axes the mask names;
        // axis 0 is sideways and axis 1 up and down.
        let mut values = e.axisvalues_raw.iter().map(|v| v.integral as f64 + v.frac as f64 / 4_294_967_296.0);
        let has = |axis: u32| e.valuator_mask.first().is_some_and(|m| m & (1 << axis) != 0);
        let dx = if has(0) { values.next().unwrap_or(0.0) } else { 0.0 };
        let dy = if has(1) { values.next().unwrap_or(0.0) } else { 0.0 };
        if !on_hand(Hand::Moved(dx, dy)) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shake_of(moves: &[(f64, f64)], every_ms: u64) -> bool {
        let start = Instant::now();
        let mut s = Shake::default();
        moves.iter().enumerate().any(|(i, (dx, dy))| s.feed(*dx, *dy, start + Duration::from_millis(every_ms * i as u64)))
    }

    #[test]
    fn back_and_forth_is_a_shake() {
        let mut moves = vec![];
        for k in 0..4 {
            let d = if k % 2 == 0 { 10.0 } else { -10.0 };
            moves.extend([(d, 0.0); 4]);
        }
        assert!(shake_of(&moves, 15));
    }

    #[test]
    fn a_shake_takes_the_mouse_back_though_its_first_movement_paused_the_command() {
        let start = Instant::now();
        let shaken = |driving_until: usize| {
            let mut t = TakeBack::default();
            t.feed(Hand::Down(1), driving_until > 0, start);
            (0..24).any(|i| {
                let dx = if i / 4 % 2 == 0 { 15.0 } else { -15.0 };
                t.feed(Hand::Moved(dx, 0.0), i < driving_until, start + Duration::from_millis(15 * i as u64))
            })
        };
        assert!(shaken(1), "the command ended at the first movement");
        assert!(!shaken(0), "no command was at work");
    }

    #[test]
    fn a_glide_a_nudge_or_a_slow_wiggle_is_not() {
        assert!(!shake_of(&[(10.0, 2.0); 40], 15), "one long stroke");
        assert!(!shake_of(&[(3.0, 0.0), (-3.0, 0.0), (3.0, 0.0), (-3.0, 0.0), (3.0, 0.0)], 15), "tiny jitters");
        let mut slow = vec![];
        for k in 0..4 {
            let d = if k % 2 == 0 { 10.0 } else { -10.0 };
            slow.extend([(d, 0.0); 4]);
        }
        assert!(!shake_of(&slow, 200), "too slow to be a shake");
    }
}
