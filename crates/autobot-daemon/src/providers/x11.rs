use crate::providers::DispatchOutcome;
use autobot_protocol::action::ExecutorKind;
use autobot_protocol::ir::{CoordinateSpace, ProviderKind, Rect, SurfaceKind, TriState, UiSurface};
use std::collections::HashSet;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt, ImageFormat, InputFocus, Window,
};
use x11rb::protocol::xtest::ConnectionExt as XTestExt;
use x11rb::rust_connection::RustConnection;

pub struct X11Provider {
    conn: RustConnection,
    root: Window,
    atom_client_list_stacking: Atom,
    atom_active_window: Atom,
    atom_wm_name: Atom,
    atom_wm_pid: Atom,
    atom_utf8_string: Atom,
    xtest_available: bool,
}

impl X11Provider {
    pub fn connect() -> Result<Self, String> {
        let (conn, screen_num) =
            RustConnection::connect(None).map_err(|e| format!("X11 connect failed: {e}"))?;
        let root = conn.setup().roots[screen_num].root;

        let atom_client_list_stacking = intern(&conn, b"_NET_CLIENT_LIST_STACKING")?;
        let atom_active_window = intern(&conn, b"_NET_ACTIVE_WINDOW")?;
        let atom_wm_name = intern(&conn, b"_NET_WM_NAME")?;
        let atom_wm_pid = intern(&conn, b"_NET_WM_PID")?;
        let atom_utf8_string = intern(&conn, b"UTF8_STRING")?;

        let xtest_available = conn
            .xtest_get_version(2, 2)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some();

        Ok(Self {
            conn,
            root,
            atom_client_list_stacking,
            atom_active_window,
            atom_wm_name,
            atom_wm_pid,
            atom_utf8_string,
            xtest_available,
        })
    }

    pub fn xtest_available(&self) -> bool {
        self.xtest_available
    }

    /// Observe active top-level window (_NET_ACTIVE_WINDOW) and actual keyboard focus (GetInputFocus) SEPARATELY.
    pub fn active_and_focused_windows(&self) -> (Option<Window>, Option<Window>) {
        let active = get_u32_prop(&self.conn, self.root, self.atom_active_window)
            .filter(|&w| w != 0);

        let focused_raw = self
            .conn
            .get_input_focus()
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.focus)
            .filter(|&w| w != 0 && w != 1); // 0=None, 1=PointerRoot

        let top_set: HashSet<Window> = self.list_top_level_xids().into_iter().collect();
        let focused_top = focused_raw.and_then(|w| self.resolve_top_level_ancestor(w, &top_set));
        (active, focused_top)
    }

    fn list_top_level_xids(&self) -> Vec<Window> {
        let Ok(cookie) = self.conn.get_property(
            false,
            self.root,
            self.atom_client_list_stacking,
            AtomEnum::WINDOW,
            0,
            1024,
        ) else {
            return Vec::new();
        };
        let Ok(reply) = cookie.reply() else {
            return Vec::new();
        };
        reply
            .value32()
            .map(|iter| iter.collect())
            .unwrap_or_default()
    }

    fn resolve_top_level_ancestor(&self, mut w: Window, top_set: &HashSet<Window>) -> Option<Window> {
        for _ in 0..32 {
            if top_set.contains(&w) {
                return Some(w);
            }
            let Ok(cookie) = self.conn.query_tree(w) else {
                return None;
            };
            let Ok(reply) = cookie.reply() else {
                return None;
            };
            if reply.parent == 0 || reply.parent == self.root || reply.parent == w {
                return Some(w);
            }
            w = reply.parent;
        }
        None
    }

    pub fn enumerate_windows(&self, sequence: u64) -> Vec<UiSurface> {
        let xids = self.list_top_level_xids();
        let (active_win, focused_win) = self.active_and_focused_windows();
        let mut out = Vec::with_capacity(xids.len());

        for xid in xids {
            let title = self.window_title(xid);
            let app_name = self.window_class(xid).unwrap_or_else(|| "unknown".to_string());
            let pid = get_u32_prop(&self.conn, xid, self.atom_wm_pid);
            let bounds = self.window_bounds(xid);

            out.push(UiSurface {
                id: format!("w_0x{:08x}", xid),
                kind: SurfaceKind::Window,
                title,
                app_name,
                pid,
                provider: ProviderKind::X11,
                epoch: 1,
                is_active_window: TriState::from_bool(active_win == Some(xid)),
                has_keyboard_focus: match focused_win {
                    Some(fw) => TriState::from_bool(fw == xid),
                    None => TriState::Unknown,
                },
                url: None,
                bounds,
                stale: false,
                observed_sequence: sequence,
            });
        }
        out
    }

    fn window_title(&self, w: Window) -> String {
        if let Some(s) = get_string_prop(&self.conn, w, self.atom_wm_name, self.atom_utf8_string) {
            if !s.is_empty() {
                return s;
            }
        }
        get_string_prop(&self.conn, w, AtomEnum::WM_NAME.into(), AtomEnum::STRING.into())
            .unwrap_or_default()
    }

    fn window_class(&self, w: Window) -> Option<String> {
        let raw = get_string_prop(
            &self.conn,
            w,
            AtomEnum::WM_CLASS.into(),
            AtomEnum::STRING.into(),
        )?;
        // WM_CLASS is "instance\0class\0"
        let parts: Vec<&str> = raw.split('\0').filter(|p| !p.is_empty()).collect();
        parts.last().or(parts.first()).map(|s| s.to_string())
    }

    pub fn window_bounds(&self, w: Window) -> Option<Rect> {
        let geom = self.conn.get_geometry(w).ok()?.reply().ok()?;
        let trans = self
            .conn
            .translate_coordinates(w, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some(Rect {
            x: trans.dst_x as i32,
            y: trans.dst_y as i32,
            width: geom.width as u32,
            height: geom.height as u32,
            coordinate_space: CoordinateSpace::X11RootPixels,
        })
    }

    /// Capture an on-demand PNG of a window (or cropped region) with optional Set-of-Mark box overlays.
    pub fn capture_png(
        &self,
        surface_xid: Option<Window>,
        crop: Option<Rect>,
        annotations: &[(String, Rect)],
        out_path: &Path,
    ) -> Result<(u32, u32), String> {
        let target_rect = if let Some(r) = crop {
            if r.coordinate_space != CoordinateSpace::X11RootPixels {
                return Err("capture crop must be in X11RootPixels".to_string());
            }
            r
        } else if let Some(xid) = surface_xid {
            self.window_bounds(xid)
                .ok_or_else(|| format!("unable to read bounds for window 0x{xid:x}"))?
        } else {
            let geom = self
                .conn
                .get_geometry(self.root)
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|e| e.to_string())?;
            Rect {
                x: 0,
                y: 0,
                width: geom.width as u32,
                height: geom.height as u32,
                coordinate_space: CoordinateSpace::X11RootPixels,
            }
        };

        let root_geom = self
            .conn
            .get_geometry(self.root)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;

        let x = target_rect.x.clamp(0, root_geom.width as i32 - 1);
        let y = target_rect.y.clamp(0, root_geom.height as i32 - 1);
        let w = (target_rect.width as i32)
            .min(root_geom.width as i32 - x)
            .max(1) as u16;
        let h = (target_rect.height as i32)
            .min(root_geom.height as i32 - y)
            .max(1) as u16;

        let img = self
            .conn
            .get_image(ImageFormat::Z_PIXMAP, self.root, x as i16, y as i16, w, h, u32::MAX)
            .map_err(|e| format!("X11 GetImage failed: {e}"))?
            .reply()
            .map_err(|e| format!("X11 GetImage reply failed: {e}"))?;

        let mut rgba = vec![255u8; (w as usize) * (h as usize) * 4];
        for px in 0..((w as usize) * (h as usize)) {
            let base = px * 4;
            if base + 3 < img.data.len() {
                // X11 ZPixmap on little-endian x86_64 is BGRX
                rgba[base] = img.data[base + 2];
                rgba[base + 1] = img.data[base + 1];
                rgba[base + 2] = img.data[base];
                rgba[base + 3] = 255;
            }
        }

        // Draw crisp 2px red Set-of-Mark bounding boxes + labeled pill badges when annotate=true
        for (label, b) in annotations {
            if b.coordinate_space != CoordinateSpace::X11RootPixels {
                continue;
            }
            if b.right() <= x || b.bottom() <= y || b.x >= x + w as i32 || b.y >= y + h as i32 {
                continue;
            }
            let rx0 = (b.x - x).clamp(0, w as i32 - 1) as usize;
            let ry0 = (b.y - y).clamp(0, h as i32 - 1) as usize;
            let rx1 = (b.right() - x).clamp(0, w as i32 - 1) as usize;
            let ry1 = (b.bottom() - y).clamp(0, h as i32 - 1) as usize;
            draw_rect_outline(&mut rgba, w as usize, h as usize, rx0, ry0, rx1, ry1);
            let short_tag = label.split('@').next().unwrap_or(label);
            draw_label_badge(&mut rgba, w as usize, h as usize, rx0, ry0, short_tag);
        }

        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let file = File::create(out_path).map_err(|e| e.to_string())?;
        let mut encoder = png::Encoder::new(BufWriter::new(file), w as u32, h as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer
            .write_image_data(&rgba)
            .map_err(|e| e.to_string())?;

        Ok((w as u32, h as u32))
    }

    /// Physical XTEST click gated by immediate active-window verification and X11RootPixels check.
    pub fn physical_click(&self, expected_window: Option<Window>, rect: Rect) -> DispatchOutcome {
        if !self.xtest_available {
            return DispatchOutcome::NotDispatched {
                reason: "XTEST extension not available on X server".to_string(),
            };
        }
        if rect.coordinate_space != CoordinateSpace::X11RootPixels {
            return DispatchOutcome::NotDispatched {
                reason: format!(
                    "refusing XTEST click: rect is in {:?}, expected X11RootPixels",
                    rect.coordinate_space
                ),
            };
        }
        if let Some(exp) = expected_window {
            let (active, _) = self.active_and_focused_windows();
            if active != Some(exp) {
                return DispatchOutcome::RejectedFocusMismatch {
                    reason: format!(
                        "expected active window 0x{exp:x}, observed {:?}",
                        active.map(|w| format!("0x{w:x}"))
                    ),
                };
            }
        }
        let (cx, cy) = rect.center();
        if let Err(e) = self.conn.xtest_fake_input(6, 0, 0, self.root, cx as i16, cy as i16, 0) {
            return DispatchOutcome::NotDispatched {
                reason: format!("XTEST motion failed: {e}"),
            };
        }
        // ButtonPress (4) and ButtonRelease (5) for button 1
        if let Err(e) = self.conn.xtest_fake_input(4, 1, 0, self.root, 0, 0, 0) {
            return DispatchOutcome::OutcomeUnknown {
                reason: format!("XTEST button press failed: {e}"),
            };
        }
        if let Err(e) = self.conn.xtest_fake_input(5, 1, 0, self.root, 0, 0, 0) {
            return DispatchOutcome::OutcomeUnknown {
                reason: format!("XTEST button release failed: {e}"),
            };
        }
        let _ = self.conn.flush();
        DispatchOutcome::Acknowledged {
            executor: ExecutorKind::X11Input,
            detail: format!("XTEST physical click dispatched at root ({cx}, {cy})"),
        }
    }

    pub fn focus_window(&self, xid: Window) -> Result<(), String> {
        self.conn
            .set_input_focus(InputFocus::PARENT, xid, x11rb::CURRENT_TIME)
            .map_err(|e| e.to_string())?;
        let _ = self.conn.flush();
        Ok(())
    }
}

pub fn parse_window_surface_id(id: &str) -> Option<Window> {
    let hex = id.strip_prefix("w_0x")?;
    u32::from_str_radix(hex, 16).ok()
}

fn draw_rect_outline(
    rgba: &mut [u8],
    w: usize,
    h: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) {
    let mut set_px = |px: usize, py: usize| {
        if px < w && py < h {
            let i = (py * w + px) * 4;
            rgba[i] = 239;
            rgba[i + 1] = 68;
            rgba[i + 2] = 68;
            rgba[i + 3] = 255;
        }
    };
    for dx in x0..=x1 {
        set_px(dx, y0);
        set_px(dx, y0.saturating_add(1));
        set_px(dx, y1);
        set_px(dx, y1.saturating_sub(1));
    }
    for dy in y0..=y1 {
        set_px(x0, dy);
        set_px(x0.saturating_add(1), dy);
        set_px(x1, dy);
        set_px(x1.saturating_sub(1), dy);
    }
}

/// Draw a high-contrast Set-of-Mark ID badge (`n_1f`) using a built-in 5x7 bitmap font.
fn draw_label_badge(rgba: &mut [u8], w: usize, h: usize, x0: usize, y0: usize, text: &str) {
    let chars: Vec<char> = text.chars().take(10).collect();
    if chars.is_empty() {
        return;
    }
    let pad = 2usize;
    let badge_w = chars.len() * 6 + pad * 2;
    let badge_h = 7 + pad * 2;
    let bx0 = x0.min(w.saturating_sub(badge_w));
    let by0 = y0.min(h.saturating_sub(badge_h));

    // Solid dark-crimson background pill for maximum legibility
    for py in by0..(by0 + badge_h).min(h) {
        for px in bx0..(bx0 + badge_w).min(w) {
            let i = (py * w + px) * 4;
            rgba[i] = 185;
            rgba[i + 1] = 28;
            rgba[i + 2] = 28;
            rgba[i + 3] = 255;
        }
    }

    for (ci, ch) in chars.iter().enumerate() {
        let glyph = glyph_5x7(*ch);
        let gx = bx0 + pad + ci * 6;
        let gy = by0 + pad;
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5 {
                if (bits >> (4 - col)) & 1 == 1 {
                    let px = gx + col;
                    let py = gy + row;
                    if px < w && py < h {
                        let i = (py * w + px) * 4;
                        rgba[i] = 255;
                        rgba[i + 1] = 255;
                        rgba[i + 2] = 255;
                        rgba[i + 3] = 255;
                    }
                }
            }
        }
    }
}

fn glyph_5x7(c: char) -> [u8; 7] {
    match c.to_ascii_lowercase() {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'a' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'b' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'c' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'd' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'e' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'f' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'n' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'v' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        _ => [0x00, 0x0E, 0x11, 0x02, 0x04, 0x00, 0x04],
    }
}

fn intern(conn: &RustConnection, name: &[u8]) -> Result<Atom, String> {
    conn.intern_atom(false, name)
        .map_err(|e| e.to_string())?
        .reply()
        .map(|r| r.atom)
        .map_err(|e| e.to_string())
}

fn get_u32_prop(conn: &RustConnection, win: Window, prop: Atom) -> Option<u32> {
    let reply = conn
        .get_property(false, win, prop, AtomEnum::ANY, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    let x = reply.value32()?.next();
    x
}

fn get_string_prop(conn: &RustConnection, win: Window, prop: Atom, ty: Atom) -> Option<String> {
    let reply = conn
        .get_property(false, win, prop, ty, 0, 4096)
        .ok()?
        .reply()
        .ok()?;
    if reply.value.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&reply.value).into_owned())
}
