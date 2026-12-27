//! What Steer asks of the X11 window manager, done directly over the X
//! protocol because the window toolkit does not expose it.
//!
//! The panel must never take the keyboard: the computer-use worker types into
//! other windows while Steer is on screen. Two things keep focus away. The
//! window is created inactive, and its WM_HINTS say it takes no input, so the
//! window manager never gives it focus, even when it is clicked. The window
//! also stays above others, on every workspace, out of the taskbar and pager.

use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, GrabMode, KeyButMask, ModMask, PropMode, Window};
use x11rb::wrapper::ConnectionExt as _;

/// A rectangle on the screen in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// The primary monitor's area left free by panels and docks: the primary
/// monitor's rectangle cut by the desktop's _NET_WORKAREA.
pub fn primary_work_area() -> Option<Rect> {
    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots[screen_num].root;
    let monitor = primary_monitor(&conn, root).unwrap_or(Rect {
        x: 0,
        y: 0,
        width: conn.setup().roots[screen_num].width_in_pixels as i32,
        height: conn.setup().roots[screen_num].height_in_pixels as i32,
    });
    Some(match work_area(&conn, root) {
        Some(work) => intersect(monitor, work).unwrap_or(monitor),
        None => monitor,
    })
}

fn primary_monitor(conn: &impl Connection, root: Window) -> Option<Rect> {
    let output = conn.randr_get_output_primary(root).ok()?.reply().ok()?.output;
    if output == 0 {
        return None;
    }
    let info = conn.randr_get_output_info(output, 0).ok()?.reply().ok()?;
    if info.crtc == 0 {
        return None;
    }
    let crtc = conn.randr_get_crtc_info(info.crtc, 0).ok()?.reply().ok()?;
    Some(Rect { x: crtc.x as i32, y: crtc.y as i32, width: crtc.width as i32, height: crtc.height as i32 })
}

fn work_area(conn: &impl Connection, root: Window) -> Option<Rect> {
    let atom = conn.intern_atom(false, b"_NET_WORKAREA").ok()?.reply().ok()?.atom;
    let reply = conn.get_property(false, root, atom, AtomEnum::CARDINAL, 0, 4).ok()?.reply().ok()?;
    let v: Vec<u32> = reply.value32()?.collect();
    (v.len() >= 4).then(|| Rect { x: v[0] as i32, y: v[1] as i32, width: v[2] as i32, height: v[3] as i32 })
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    (right > x && bottom > y).then(|| Rect { x, y, width: right - x, height: bottom - y })
}

/// Marks `window` as a panel that never takes focus, before it is shown.
/// Sets WM_HINTS input to false and the _NET_WM_STATE the panel keeps.
pub fn make_unfocusable(window: u32) -> Result<(), Box<dyn std::error::Error>> {
    let (conn, screen_num) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen_num].root;
    let atom = |name: &[u8]| -> Result<u32, Box<dyn std::error::Error>> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };

    // WM_HINTS: flags = InputHint (1), input = False. Nine 32-bit fields.
    let hints: [u32; 9] = [1, 0, 0, 0, 0, 0, 0, 0, 0];
    conn.change_property32(PropMode::REPLACE, window, AtomEnum::WM_HINTS, AtomEnum::WM_HINTS, &hints)?;

    // Drop WM_TAKE_FOCUS from WM_PROTOCOLS, so the window manager never asks
    // the window to take focus itself; keep the others, such as delete.
    let protocols = atom(b"WM_PROTOCOLS")?;
    let take_focus = atom(b"WM_TAKE_FOCUS")?;
    if let Ok(reply) = conn.get_property(false, window, protocols, AtomEnum::ATOM, 0, 32)?.reply() {
        if let Some(values) = reply.value32() {
            let kept: Vec<u32> = values.filter(|&a| a != take_focus).collect();
            conn.change_property32(PropMode::REPLACE, window, protocols, AtomEnum::ATOM, &kept)?;
        }
    }

    let states = [
        atom(b"_NET_WM_STATE_ABOVE")?,
        atom(b"_NET_WM_STATE_STICKY")?,
        atom(b"_NET_WM_STATE_SKIP_TASKBAR")?,
        atom(b"_NET_WM_STATE_SKIP_PAGER")?,
    ];
    let net_state = atom(b"_NET_WM_STATE")?;
    // Before the window is mapped the property is read as is.
    conn.change_property32(PropMode::REPLACE, window, net_state, AtomEnum::ATOM, &states)?;
    // On all workspaces.
    let desktop = atom(b"_NET_WM_DESKTOP")?;
    conn.change_property32(PropMode::REPLACE, window, desktop, AtomEnum::CARDINAL, &[0xFFFF_FFFF])?;
    // After it is mapped, the window manager only listens to client messages,
    // so the same states are also requested that way. Harmless if unmapped.
    for state in states {
        let event = ClientMessageEvent::new(32, window, net_state, [1, state, 0, 1, 0]);
        conn.send_event(false, root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, event)?;
    }
    conn.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_area_is_cut_to_the_primary_monitor() {
        let monitor = Rect { x: 1920, y: 0, width: 1704, height: 1065 };
        let work = Rect { x: 0, y: 0, width: 3624, height: 1025 };
        assert_eq!(intersect(monitor, work), Some(Rect { x: 1920, y: 0, width: 1704, height: 1025 }));
    }
}

/// The primary monitor's whole rectangle.
pub fn primary_monitor_rect() -> Option<Rect> {
    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots[screen_num].root;
    primary_monitor(&conn, root)
}

/// The id of the top-level window with this exact title, searched down the tree.
pub fn find_window(title: &str) -> Option<u32> {
    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots[screen_num].root;
    let name = conn.intern_atom(false, b"_NET_WM_NAME").ok()?.reply().ok()?.atom;
    let utf8 = conn.intern_atom(false, b"UTF8_STRING").ok()?.reply().ok()?.atom;
    let mut stack = vec![root];
    while let Some(w) = stack.pop() {
        if let Ok(Ok(r)) = conn.get_property(false, w, name, utf8, 0, 256).map(|c| c.reply()) {
            if r.value == title.as_bytes() {
                return Some(w);
            }
        }
        if let Ok(Ok(tree)) = conn.query_tree(w).map(|c| c.reply()) {
            stack.extend(tree.children);
        }
    }
    None
}

/// Keeps a window that is already shown out of the taskbar and pager, above
/// the others, and never asking for attention. The window manager takes these
/// only as requests once a window is mapped.
pub fn keep_quiet(window: u32) -> Result<(), Box<dyn std::error::Error>> {
    use x11rb::protocol::xproto::{ClientMessageEvent, EventMask};
    let (conn, screen_num) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen_num].root;
    let atom = |name: &[u8]| -> Result<u32, Box<dyn std::error::Error>> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
    let net_state = atom(b"_NET_WM_STATE")?;
    let ask = |action: u32, a: u32, b: u32| -> Result<(), Box<dyn std::error::Error>> {
        let event = ClientMessageEvent::new(32, window, net_state, [action, a, b, 1, 0]);
        conn.send_event(false, root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, event)?;
        Ok(())
    };
    // 1 adds a state, 0 removes it.
    ask(1, atom(b"_NET_WM_STATE_SKIP_TASKBAR")?, atom(b"_NET_WM_STATE_SKIP_PAGER")?)?;
    ask(1, atom(b"_NET_WM_STATE_ABOVE")?, atom(b"_NET_WM_STATE_STICKY")?)?;
    ask(0, atom(b"_NET_WM_STATE_DEMANDS_ATTENTION")?, 0)?;
    conn.flush()?;
    Ok(())
}

/// A top-level window as the window manager lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: u32,
    /// The class part of WM_CLASS, such as `gnome-calculator`.
    pub app: String,
    pub title: String,
}

/// One change to the window list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowChange {
    /// On screen when the watch began.
    Present(WindowInfo),
    Opened(WindowInfo),
    Closed(WindowInfo),
    /// It became the active window.
    Focused(WindowInfo),
    /// Its title changed, such as a browser going to another page.
    Retitled(WindowInfo),
}

/// What changed between two window lists: what opened, what closed, and what
/// was renamed, in that order.
pub fn diff_windows(before: &[WindowInfo], after: &[WindowInfo]) -> Vec<WindowChange> {
    let mut out = vec![];
    for w in after {
        match before.iter().find(|b| b.id == w.id) {
            None => out.push(WindowChange::Opened(w.clone())),
            Some(b) if b.title != w.title => out.push(WindowChange::Retitled(w.clone())),
            Some(_) => {}
        }
    }
    for b in before {
        if !after.iter().any(|w| w.id == b.id) {
            out.push(WindowChange::Closed(b.clone()));
        }
    }
    out
}

struct Atoms {
    client_list: u32,
    active: u32,
    name: u32,
    utf8: u32,
}

fn text_property(conn: &impl Connection, w: Window, prop: u32, kind: u32) -> Option<String> {
    let r = conn.get_property(false, w, prop, kind, 0, 1024).ok()?.reply().ok()?;
    if r.value.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&r.value).into_owned())
}

fn window_info(conn: &impl Connection, a: &Atoms, w: Window) -> WindowInfo {
    let title = text_property(conn, w, a.name, a.utf8)
        .or_else(|| text_property(conn, w, AtomEnum::WM_NAME.into(), AtomEnum::STRING.into()))
        .unwrap_or_default();
    // WM_CLASS holds the instance and the class, each ending in a zero byte.
    let app = text_property(conn, w, AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into())
        .map(|c| c.split('\0').filter(|s| !s.is_empty()).last().unwrap_or("").to_string())
        .unwrap_or_default();
    WindowInfo { id: w, app, title }
}

fn client_ids(conn: &impl Connection, root: Window, a: &Atoms) -> Vec<Window> {
    conn.get_property(false, root, a.client_list, AtomEnum::WINDOW, 0, 4096)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(|v| v.collect()))
        .unwrap_or_default()
}

fn active_id(conn: &impl Connection, root: Window, a: &Atoms) -> Option<Window> {
    let r = conn.get_property(false, root, a.active, AtomEnum::WINDOW, 0, 1).ok()?.reply().ok()?;
    let id = r.value32()?.next();
    id.filter(|w| *w != 0)
}

/// Watches the window manager's list of windows and calls `on` for each
/// change, until `on` returns false or the display goes away. It waits on the
/// X server's own property events, so it costs nothing while nothing changes:
/// the root window's `_NET_CLIENT_LIST` for opens and closes,
/// `_NET_ACTIVE_WINDOW` for focus, and each window's `_NET_WM_NAME` for its
/// title. The windows already open are reported first, as present.
pub fn watch_windows(mut on: impl FnMut(WindowChange) -> bool) -> Result<(), Box<dyn std::error::Error>> {
    use x11rb::protocol::xproto::ChangeWindowAttributesAux;
    use x11rb::protocol::Event as XEvent;
    let (conn, screen_num) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen_num].root;
    let atom = |name: &[u8]| -> Result<u32, Box<dyn std::error::Error>> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
    let a = Atoms { client_list: atom(b"_NET_CLIENT_LIST")?, active: atom(b"_NET_ACTIVE_WINDOW")?, name: atom(b"_NET_WM_NAME")?, utf8: atom(b"UTF8_STRING")? };
    let listen = |w: Window| {
        let _ = conn.change_window_attributes(w, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE));
    };
    listen(root);
    let mut windows: Vec<WindowInfo> = client_ids(&conn, root, &a).into_iter().map(|w| window_info(&conn, &a, w)).collect();
    for w in &windows {
        listen(w.id);
        if !on(WindowChange::Present(w.clone())) {
            return Ok(());
        }
    }
    let mut active = active_id(&conn, root, &a);
    conn.flush()?;
    loop {
        let event = conn.wait_for_event()?;
        let XEvent::PropertyNotify(p) = event else { continue };
        let mut changes = vec![];
        if p.window == root && p.atom == a.client_list {
            let now: Vec<WindowInfo> = client_ids(&conn, root, &a).into_iter().map(|w| window_info(&conn, &a, w)).collect();
            for c in diff_windows(&windows, &now) {
                if let WindowChange::Opened(w) = &c {
                    listen(w.id);
                }
                changes.push(c);
            }
            windows = now;
        } else if p.window == root && p.atom == a.active {
            let now = active_id(&conn, root, &a);
            if now != active {
                active = now;
                if let Some(w) = now.and_then(|id| windows.iter().find(|w| w.id == id)) {
                    changes.push(WindowChange::Focused(w.clone()));
                }
            }
        } else if p.atom == a.name || p.atom == u32::from(AtomEnum::WM_NAME) {
            if let Some(w) = windows.iter_mut().find(|w| w.id == p.window) {
                let title = window_info(&conn, &a, w.id).title;
                if title != w.title {
                    w.title = title;
                    changes.push(WindowChange::Retitled(w.clone()));
                }
            }
        }
        conn.flush()?;
        for c in changes {
            if !on(c) {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    #[test]
    fn the_window_list_diff_names_opens_closes_and_renames() {
        let w = |id, title: &str| WindowInfo { id, app: "app".into(), title: title.into() };
        let changes = diff_windows(&[w(1, "Files"), w(2, "Mail")], &[w(2, "Mail (1)"), w(3, "Calculator")]);
        assert_eq!(changes, vec![WindowChange::Retitled(w(2, "Mail (1)")), WindowChange::Opened(w(3, "Calculator")), WindowChange::Closed(w(1, "Files"))]);
    }
}

/// One open connection to the display, kept by the S for what it asks every
/// frame: where the pointer is, and which part of its window takes clicks.
pub struct Display {
    conn: x11rb::rust_connection::RustConnection,
    root: Window,
    /// The Escape key's code, while it is taken from the desktop for a menu.
    escape: std::cell::Cell<Option<u8>>,
    /// Whether the desktop is watched for what closes a menu.
    watching: std::cell::Cell<bool>,
}

/// Caps Lock and Num Lock, each on or off: a key is taken once for each.
const LOCKS: [u16; 4] = [0, 2, 16, 2 | 16];

impl Display {
    pub fn open() -> Option<Display> {
        let (conn, screen_num) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots[screen_num].root;
        Some(Display { conn, root, escape: Default::default(), watching: Default::default() })
    }

    /// The pointer's position on the whole desktop, and whether one of its
    /// three buttons is held down, whichever window it is over.
    pub fn pointer_pressed(&self) -> Option<((i32, i32), bool)> {
        let r = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        let buttons = u16::from(KeyButMask::BUTTON1 | KeyButMask::BUTTON2 | KeyButMask::BUTTON3);
        Some(((r.root_x as i32, r.root_y as i32), u16::from(r.mask) & buttons != 0))
    }

    /// The pointer's position on the whole desktop.
    pub fn pointer(&self) -> Option<(i32, i32)> {
        Some(self.pointer_pressed()?.0)
    }

    /// Watches the desktop for what closes a menu, while `on`: takes the Escape
    /// key, so a window that never has the keyboard still hears it, and asks
    /// to be told of every button press, whichever window it lands in. Another
    /// program that already took the key keeps it.
    pub fn watch_menu(&self, on: bool) {
        use x11rb::protocol::xinput::{ConnectionExt as _, EventMask as Asked, XIEventMask};
        const ESCAPE: u32 = 0xff1b;
        /// Every pointer and keyboard the desktop has.
        const ALL_MASTERS: u16 = 1;
        if on == self.watching.get() {
            return;
        }
        self.watching.set(on);
        let presses = if on { XIEventMask::RAW_BUTTON_PRESS } else { XIEventMask::from(0u32) };
        let _ = self.conn.xinput_xi_query_version(2, 0).map(|c| c.reply());
        let _ = self.conn.xinput_xi_select_events(self.root, &[Asked { deviceid: ALL_MASTERS, mask: vec![presses] }]);
        if let Some(code) = self.escape.take() {
            self.free_escape(code);
        }
        let _ = self.conn.flush();
        if !on {
            return;
        }
        let setup = self.conn.setup();
        let (first, count) = (setup.min_keycode, setup.max_keycode - setup.min_keycode + 1);
        let Some(map) = self.conn.get_keyboard_mapping(first, count).ok().and_then(|c| c.reply().ok()) else { return };
        let per = map.keysyms_per_keycode.max(1) as usize;
        let Some(i) = map.keysyms.chunks(per).position(|syms| syms.contains(&ESCAPE)) else { return };
        let code = first + i as u8;
        // Escape alone, whatever the two lock keys are at. With another key
        // held it belongs to the desktop, as Alt and Escape do.
        let taken = LOCKS.iter().all(|&locks| self.conn.grab_key(false, self.root, ModMask::from(locks), code, GrabMode::ASYNC, GrabMode::ASYNC).ok().is_some_and(|c| c.check().is_ok()));
        if taken {
            self.escape.set(Some(code));
        } else {
            self.free_escape(code);
        }
    }

    fn free_escape(&self, code: u8) {
        for locks in LOCKS {
            let _ = self.conn.ungrab_key(code, self.root, ModMask::from(locks));
        }
        let _ = self.conn.flush();
    }

    /// What happened since this was last asked, while the menu is watched for:
    /// whether Escape was pressed, and whether a button of the pointer was.
    pub fn menu_events(&self) -> (bool, bool) {
        use x11rb::protocol::Event;
        let (mut escape, mut press) = (false, false);
        while let Ok(Some(event)) = self.conn.poll_for_event() {
            match event {
                Event::KeyPress(k) => escape |= Some(k.detail) == self.escape.get(),
                // Buttons past the third are the wheel.
                Event::XinputRawButtonPress(b) => press |= b.detail <= 3,
                _ => {}
            }
        }
        (escape, press)
    }

    /// Makes only these rectangles of `window` take the pointer; clicks
    /// anywhere else in it fall through to the windows beneath. Uses the
    /// SHAPE extension's input shape.
    pub fn set_input_region(&self, window: u32, rects: &[Rect]) {
        use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
        use x11rb::protocol::xproto::{ClipOrdering, Rectangle};
        let rects: Vec<Rectangle> = rects
            .iter()
            .map(|r| Rectangle { x: r.x as i16, y: r.y as i16, width: r.width.max(0) as u16, height: r.height.max(0) as u16 })
            .collect();
        let _ = self.conn.shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::UNSORTED, window, 0, 0, &rects);
        let _ = self.conn.flush();
    }

    /// This process's own window with this title, which has not been shown
    /// yet: the window manager gives a window it shows another parent.
    pub fn own_window(&self, title: &str) -> Option<u32> {
        let atom = |name: &[u8]| Some(self.conn.intern_atom(false, name).ok()?.reply().ok()?.atom);
        let (name, utf8, pid) = (atom(b"_NET_WM_NAME")?, atom(b"UTF8_STRING")?, atom(b"_NET_WM_PID")?);
        let children = self.conn.query_tree(self.root).ok()?.reply().ok()?.children;
        children.into_iter().find(|&w| {
            text_property(&self.conn, w, name, utf8).as_deref() == Some(title)
                && self
                    .conn
                    .get_property(false, w, pid, AtomEnum::CARDINAL, 0, 1)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .and_then(|r| r.value32()?.next())
                    == Some(std::process::id())
        })
    }

    /// Has the window manager keep `window` above `below`, as it keeps a
    /// dialog above the window it belongs to.
    pub fn keep_above(&self, window: u32, below: u32) {
        let _ = self.conn.change_property32(PropMode::REPLACE, window, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[below]);
        let _ = self.conn.flush();
    }

    /// Every monitor's rectangle left free by panels and docks.
    pub fn work_areas(&self) -> Vec<Rect> {
        let work = work_area(&self.conn, self.root);
        self.monitors().into_iter().map(|m| work.and_then(|w| intersect(m, w)).unwrap_or(m)).collect()
    }

    /// Every monitor's rectangle, from RandR's monitor list.
    pub fn monitors(&self) -> Vec<Rect> {
        let Ok(Ok(reply)) = self.conn.randr_get_monitors(self.root, true).map(|c| c.reply()) else { return vec![] };
        reply.monitors.iter().map(|m| Rect { x: m.x as i32, y: m.y as i32, width: m.width as i32, height: m.height as i32 }).collect()
    }
}

/// The rectangle in `rects` holding the point, or the nearest one to it.
pub fn monitor_at(rects: &[Rect], x: i32, y: i32) -> Option<Rect> {
    let distance = |r: &Rect| {
        let dx = (r.x - x).max(0).max(x - (r.x + r.width - 1));
        let dy = (r.y - y).max(0).max(y - (r.y + r.height - 1));
        dx.max(0) as i64 * dx.max(0) as i64 + dy.max(0) as i64 * dy.max(0) as i64
    };
    rects.iter().copied().min_by_key(distance)
}
