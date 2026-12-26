//! Shows an orange pointer while Steer's agent drives the mouse or keyboard,
//! and the user's own pointer again afterwards.
//!
//! The orange pointer is the user's own cursor theme's arrow, recoloured:
//! the picture is read from the theme's Xcursor file, and its dark pixels
//! become orange while its light outline stays light. While it shows, the
//! real pointer is hidden (the XFIXES extension's HideCursor) and a small
//! window holding the orange arrow follows the pointer, above every other
//! window and taking no clicks, so every click still lands where the pointer
//! is. X brings the real pointer back by itself when Steer's connection
//! closes, so a Steer that ends while it is orange leaves nothing behind.
//!
//! The arrow window is on the screen, so a screenshot would show it. Captures
//! first ask Steer to hide what it draws (see quiet.rs), and the arrow is
//! taken off the screen until the capture is done.

use std::collections::HashSet;
use std::path::PathBuf;
use x11rb::connection::Connection;
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// The orange that replaces the theme's black: #ff8a1f.
pub const ORANGE: [u8; 3] = [0xff, 0x8a, 0x1f];

/// The names a theme may give its arrow, the first the theme has is read.
const NAMES: [&[&str]; 1] = [&["left_ptr", "default", "arrow", "top_left_arrow", "left_arrow"]];

/// One cursor picture: premultiplied ARGB pixels, row by row, and its hot spot.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub xhot: u32,
    pub yhot: u32,
    pub pixels: Vec<u32>,
}

/// Reads the picture closest to `size` from an Xcursor file. An animated
/// cursor's first frame is taken.
pub fn parse_xcursor(bytes: &[u8], size: u32) -> Option<Image> {
    let u32_at = |at: usize| -> Option<u32> { bytes.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])) };
    if bytes.get(0..4)? != b"Xcur" {
        return None;
    }
    let header = u32_at(4)? as usize;
    let ntoc = u32_at(12)? as usize;
    const IMAGE: u32 = 0xfffd_0002;
    let mut best: Option<(u32, usize)> = None;
    for i in 0..ntoc.min(1024) {
        let at = header + i * 12;
        let (kind, nominal, pos) = (u32_at(at)?, u32_at(at + 4)?, u32_at(at + 8)? as usize);
        if kind != IMAGE {
            continue;
        }
        let distance = nominal.abs_diff(size);
        if best.is_none_or(|(d, _)| distance < d) {
            best = Some((distance, pos));
        }
    }
    let (_, pos) = best?;
    let (width, height, xhot, yhot) = (u32_at(pos + 16)?, u32_at(pos + 20)?, u32_at(pos + 24)?, u32_at(pos + 28)?);
    if width == 0 || height == 0 || width > 512 || height > 512 {
        return None;
    }
    let start = pos + u32_at(pos)? as usize;
    let pixels = (0..(width * height) as usize).map(|i| u32_at(start + i * 4)).collect::<Option<Vec<_>>>()?;
    Some(Image { width, height, xhot, yhot, pixels })
}

/// The picture with dark recoloured to `to`: each pixel's colour moves from
/// `to` at black to white at white by its brightness, so a black fill becomes
/// orange, a white outline stays white, and the soft edges between blend.
pub fn recolor(image: &Image, to: [u8; 3]) -> Image {
    let pixels = image
        .pixels
        .iter()
        .map(|&p| {
            let a = (p >> 24) & 0xff;
            if a == 0 {
                return 0;
            }
            // Undo the premultiplication to read the pixel's own brightness.
            let channel = |shift: u32| (((p >> shift) & 0xff) * 255 / a).min(255) as f32 / 255.0;
            let light = 0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0);
            let mixed = |c: u8| c as f32 + (255.0 - c as f32) * light;
            let pre = |v: f32| ((v * a as f32 / 255.0).round() as u32).min(a);
            (a << 24) | (pre(mixed(to[0])) << 16) | (pre(mixed(to[1])) << 8) | pre(mixed(to[2]))
        })
        .collect();
    Image { pixels, ..image.clone() }
}

/// The folders cursor themes are looked for in, as libXcursor looks.
fn icon_dirs() -> Vec<PathBuf> {
    if let Ok(path) = std::env::var("XCURSOR_PATH") {
        return path.split(':').filter(|p| !p.is_empty()).map(|p| PathBuf::from(shellish_home(p))).collect();
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let data = std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| format!("{home}/.local/share"));
    vec![
        PathBuf::from(format!("{data}/icons")),
        PathBuf::from(format!("{home}/.icons")),
        PathBuf::from("/usr/share/icons"),
        PathBuf::from("/usr/share/pixmaps"),
    ]
}

fn shellish_home(p: &str) -> String {
    match p.strip_prefix("~/") {
        Some(rest) => format!("{}/{rest}", std::env::var("HOME").unwrap_or_default()),
        None => p.to_string(),
    }
}

/// The file for cursor `name` in `theme`, following the themes it inherits.
fn find_file(dirs: &[PathBuf], theme: &str, name: &str, seen: &mut HashSet<String>) -> Option<PathBuf> {
    if !seen.insert(theme.to_string()) || seen.len() > 8 {
        return None;
    }
    for dir in dirs {
        let file = dir.join(theme).join("cursors").join(name);
        if file.is_file() {
            return Some(file);
        }
    }
    for dir in dirs {
        let Ok(index) = std::fs::read_to_string(dir.join(theme).join("index.theme")) else { continue };
        for line in index.lines() {
            if let Some(list) = line.trim().strip_prefix("Inherits") {
                let list = list.trim_start().trim_start_matches('=');
                for parent in list.split([',', ';']).map(str::trim).filter(|s| !s.is_empty()) {
                    if let Some(f) = find_file(dirs, parent, name, seen) {
                        return Some(f);
                    }
                }
            }
        }
    }
    None
}

/// A value from the X resource database on the root window, such as `Xcursor.theme`.
fn x_resource(conn: &RustConnection, root: u32, key: &str) -> Option<String> {
    let reply = conn.get_property(false, root, x11rb::protocol::xproto::AtomEnum::RESOURCE_MANAGER, x11rb::protocol::xproto::AtomEnum::STRING, 0, 1 << 16).ok()?.reply().ok()?;
    let text = String::from_utf8_lossy(&reply.value).into_owned();
    text.lines().find_map(|l| l.strip_prefix(key).and_then(|r| r.trim_start().strip_prefix(':')).map(|v| v.trim().to_string()))
}

/// A desktop setting through `gsettings`, quotes taken off.
fn gsetting(schema: &str, key: &str) -> Option<String> {
    let out = std::process::Command::new("gsettings").args(["get", schema, key]).output().ok()?;
    let v = String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').to_string();
    (out.status.success() && !v.is_empty()).then_some(v)
}

/// The cursor theme and size the desktop uses: the environment, then the X
/// resources, then the desktop's own settings (Cinnamon's, then GNOME's).
fn theme_and_size(conn: &RustConnection, root: u32) -> (String, u32) {
    let theme = std::env::var("XCURSOR_THEME")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| x_resource(conn, root, "Xcursor.theme"))
        .or_else(|| gsetting("org.cinnamon.desktop.interface", "cursor-theme"))
        .or_else(|| gsetting("org.gnome.desktop.interface", "cursor-theme"))
        .unwrap_or_else(|| "default".into());
    let size = std::env::var("XCURSOR_SIZE")
        .ok()
        .and_then(|s| s.parse().ok())
        .or_else(|| x_resource(conn, root, "Xcursor.size").and_then(|s| s.parse().ok()))
        .or_else(|| gsetting("org.cinnamon.desktop.interface", "cursor-size").and_then(|s| s.parse().ok()))
        .or_else(|| gsetting("org.gnome.desktop.interface", "cursor-size").and_then(|s| s.parse().ok()))
        .unwrap_or(24);
    (theme, size)
}

/// The orange arrow that stands in for the pointer while Steer drives it.
pub struct Pointer {
    conn: RustConnection,
    root: u32,
    /// A small window holding the orange arrow, which takes no clicks.
    window: u32,
    hot: (i32, i32),
    /// The arrow is on screen in place of the pointer.
    shown: bool,
    /// Where the arrow's hot spot was last put.
    at: (i32, i32),
    raised_at: std::time::Instant,
}

impl Pointer {
    /// Reads the theme's arrow and makes the orange arrow's window, unmapped.
    /// None when the display, the extensions, a 32-bit visual or the theme's
    /// arrow is missing.
    pub fn new() -> Option<Pointer> {
        use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
        use x11rb::protocol::xproto::{ClipOrdering, ColormapAlloc, CreateWindowAux, WindowClass};
        let (conn, screen_num) = x11rb::connect(None).ok()?;
        let screen = conn.setup().roots[screen_num].clone();
        let root = screen.root;
        conn.xfixes_query_version(4, 0).ok()?.reply().ok()?;
        let (theme, size) = theme_and_size(&conn, root);
        let dirs = icon_dirs();
        let image = NAMES[0].iter().find_map(|n| {
            let file = find_file(&dirs, &theme, n, &mut HashSet::new())?;
            parse_xcursor(&std::fs::read(file).ok()?, size)
        })?;
        let image = recolor(&image, ORANGE);
        // A 32-bit TrueColor visual, so the arrow's soft edges blend with
        // what is under it.
        let visual = screen
            .allowed_depths
            .iter()
            .filter(|d| d.depth == 32)
            .flat_map(|d| d.visuals.iter())
            .find(|v| v.class == x11rb::protocol::xproto::VisualClass::TRUE_COLOR)?
            .visual_id;
        let colormap = conn.generate_id().ok()?;
        conn.create_colormap(ColormapAlloc::NONE, colormap, root, visual).ok()?;
        let pixmap = conn.generate_id().ok()?;
        conn.create_pixmap(32, pixmap, root, image.width as u16, image.height as u16).ok()?;
        let gc = conn.generate_id().ok()?;
        conn.create_gc(gc, pixmap, &Default::default()).ok()?;
        let data: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_ne_bytes()).collect();
        conn.put_image(ImageFormat::Z_PIXMAP, pixmap, gc, image.width as u16, image.height as u16, 0, 0, 0, 32, &data).ok()?;
        let _ = conn.free_gc(gc);
        let window = conn.generate_id().ok()?;
        let aux = CreateWindowAux::new()
            .background_pixmap(pixmap)
            .border_pixel(0)
            .override_redirect(1)
            .colormap(colormap);
        conn.create_window(32, window, root, 0, 0, image.width as u16, image.height as u16, 0, WindowClass::INPUT_OUTPUT, visual, &aux).ok()?;
        // No input region: every click goes to the window under the hot spot.
        conn.shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::UNSORTED, window, 0, 0, &[]).ok()?;
        let name = b"Steer pointer";
        let _ = conn.change_property8(x11rb::protocol::xproto::PropMode::REPLACE, window, x11rb::protocol::xproto::AtomEnum::WM_NAME, x11rb::protocol::xproto::AtomEnum::STRING, name);
        conn.flush().ok()?;
        Some(Pointer {
            conn,
            root,
            window,
            hot: (image.xhot as i32, image.yhot as i32),
            shown: false,
            at: (i32::MIN, i32::MIN),
            raised_at: std::time::Instant::now(),
        })
    }

    /// Shows the orange arrow in place of the pointer, or the pointer again.
    /// The real pointer is hidden with XFIXES while the arrow shows; the X
    /// server shows it again by itself if Steer ends without saying so.
    pub fn set(&mut self, orange: bool) {
        if orange == self.shown {
            return;
        }
        self.shown = orange;
        if orange {
            self.at = (i32::MIN, i32::MIN);
            self.follow();
            let _ = self.conn.map_window(self.window);
            self.raise();
            let _ = self.conn.xfixes_hide_cursor(self.root);
        } else {
            let _ = self.conn.unmap_window(self.window);
            let _ = self.conn.xfixes_show_cursor(self.root);
        }
        let _ = self.conn.flush();
    }

    /// Puts the arrow where the pointer is now. Kept above every window,
    /// raised again each half second in case another rose over it.
    pub fn follow(&mut self) {
        let Ok(Ok(p)) = self.conn.query_pointer(self.root).map(|c| c.reply()) else { return };
        let at = (p.root_x as i32, p.root_y as i32);
        if at != self.at {
            self.at = at;
            let aux = x11rb::protocol::xproto::ConfigureWindowAux::new().x(at.0 - self.hot.0).y(at.1 - self.hot.1);
            let _ = self.conn.configure_window(self.window, &aux);
        }
        if self.raised_at.elapsed() > std::time::Duration::from_millis(500) {
            self.raise();
        }
        let _ = self.conn.flush();
    }

    fn raise(&mut self) {
        let aux = x11rb::protocol::xproto::ConfigureWindowAux::new().stack_mode(x11rb::protocol::xproto::StackMode::ABOVE);
        let _ = self.conn.configure_window(self.window, &aux);
        self.raised_at = std::time::Instant::now();
    }

    /// The arrow is on screen.
    pub fn shown(&self) -> bool {
        self.shown
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        self.set(false);
        let _ = self.conn.destroy_window(self.window);
        let _ = self.conn.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(sizes: &[(u32, u32)]) -> Vec<u8> {
        // An Xcursor file with one solid image per (nominal size, pixel value).
        let mut out = b"Xcur".to_vec();
        let n = sizes.len() as u32;
        for v in [16u32, 0x1_0000, n] {
            out.extend(v.to_le_bytes());
        }
        let mut pos = 16 + 12 * n;
        let mut chunks = vec![];
        for &(size, value) in sizes {
            out.extend(0xfffd_0002u32.to_le_bytes());
            out.extend(size.to_le_bytes());
            out.extend(pos.to_le_bytes());
            let mut c = vec![];
            for v in [36u32, 0xfffd_0002, size, 1, 2, 2, 1, 0, 0] {
                c.extend(v.to_le_bytes());
            }
            for _ in 0..4 {
                c.extend(value.to_le_bytes());
            }
            pos += c.len() as u32;
            chunks.push(c);
        }
        for c in chunks {
            out.extend(c);
        }
        out
    }

    #[test]
    fn the_picture_nearest_the_size_is_read() {
        let bytes = file(&[(24, 0xff00_0000), (48, 0xffff_ffff)]);
        let small = parse_xcursor(&bytes, 24).unwrap();
        assert_eq!((small.width, small.height, small.xhot), (2, 2, 1));
        assert_eq!(small.pixels, vec![0xff00_0000; 4]);
        assert_eq!(parse_xcursor(&bytes, 40).unwrap().pixels, vec![0xffff_ffff; 4]);
        assert!(parse_xcursor(b"nope", 24).is_none());
    }

    #[test]
    fn black_turns_orange_and_white_stays_white() {
        let image = Image { width: 3, height: 1, xhot: 0, yhot: 0, pixels: vec![0xff00_0000, 0xffff_ffff, 0] };
        let out = recolor(&image, ORANGE);
        assert_eq!(out.pixels[0], 0xffff_8a1f);
        assert_eq!(out.pixels[1], 0xffff_ffff);
        assert_eq!(out.pixels[2], 0);
        // Half-transparent black stays premultiplied: half of orange.
        let half = recolor(&Image { pixels: vec![0x8000_0000], width: 1, ..image }, ORANGE);
        assert_eq!(half.pixels[0] >> 24, 0x80);
        assert_eq!((half.pixels[0] >> 16) & 0xff, 0x80);
    }
}
