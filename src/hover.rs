//! X11-only hover support: finds the desktop panel(s) and infers where the
//! clock sits on them, and reports the pointer position.
//!
//! The Windows build located the taskbar clock exactly (UI Automation). No
//! such API exists on Linux, and Wayland deliberately offers no global
//! pointer access at all, so the behaviour is:
//!
//! * X11 (any desktop): poll the pointer (one `QueryPointer` round-trip per
//!   tick) and watch the clock area inferred from the panel, found through
//!   the standard `_NET_WM_STRUT_PARTIAL` property that every EWMH panel
//!   (GNOME Shell, KWin/KDE, XFCE, Cinnamon, MATE, ...) publishes. The clock
//!   area is the panel's right end, except on GNOME whose top-bar clock is
//!   centred. Override with `SEGAH_CLOCK=x,y,w,h` for exotic layouts.
//! * Wayland: this module stays disconnected; the popover is toggled by
//!   tray click, the `--toggle` command (bind it to a shortcut), and shown
//!   on demand instead of on hover.

use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, GetPropertyReply};
use x11rb::rust_connection::RustConnection;

use crate::platform;
use crate::render::Rect;

const PANEL_REFRESH: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug)]
struct Panel {
    rect: Rect,
    edge: Edge,
}

#[derive(Clone, Debug)]
pub struct Placement {
    pub clock: Rect,
    pub monitor: Rect,
}

pub struct HoverSource {
    conn: RustConnection,
    root: u32,
    root_w: i32,
    root_h: i32,
    atom_client_list: u32,
    atom_strut_partial: u32,
    atom_strut: u32,
    panels: Vec<Panel>,
    placements: Vec<Placement>,
    monitors: Vec<Rect>,
    last_refresh: Instant,
}

/// The `SEGAH_CLOCK=x,y,w,h` override, in physical pixels.
pub fn clock_override() -> Option<Rect> {
    parse_clock_spec(&std::env::var("SEGAH_CLOCK").ok()?)
}

fn parse_clock_spec(spec: &str) -> Option<Rect> {
    let parts = spec
        .split(',')
        .map(|p| p.trim().parse::<i32>().ok())
        .collect::<Option<Vec<_>>>()?;
    match parts[..] {
        [x, y, w, h] if w > 0 && h > 0 => Some(Rect::new(x as f32, y as f32, w as f32, h as f32)),
        _ => None,
    }
}

fn parse_u32_property(reply: &GetPropertyReply) -> Vec<u32> {
    if reply.format != 32 {
        if reply.format == 16 {
            return reply
                .value
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]) as u32)
                .collect();
        }
        return Vec::new();
    }
    reply
        .value
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

impl HoverSource {
    /// Connects to the X server when this is an X11 session. Returns `None`
    /// on Wayland sessions (including XWayland's DISPLAY) and whenever the
    /// connection fails, so callers can simply do without hover.
    pub fn connect() -> Option<Self> {
        if platform::is_wayland() {
            return None;
        }
        if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
            return None;
        }
        let (conn, screen_num) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots[screen_num].root;
        let (root_w, root_h) = {
            let setup_root = &conn.setup().roots[screen_num];
            (
                setup_root.width_in_pixels as i32,
                setup_root.height_in_pixels as i32,
            )
        };
        // Create missing atoms: the panel may start after Segah does.
        let atom = |name: &[u8]| -> u32 {
            conn.intern_atom(false, name)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| r.atom)
                .unwrap_or(0)
        };
        let atom_client_list = atom(b"_NET_CLIENT_LIST");
        let atom_strut_partial = atom(b"_NET_WM_STRUT_PARTIAL");
        let atom_strut = atom(b"_NET_WM_STRUT");
        let mut source = Self {
            conn,
            root,
            root_w,
            root_h,
            atom_client_list,
            atom_strut_partial,
            atom_strut,
            panels: Vec::new(),
            placements: Vec::new(),
            monitors: Vec::new(),
            last_refresh: Instant::now() - PANEL_REFRESH,
        };
        source.refresh_monitors();
        source.refresh_panels();
        // Kept even without a panel: at login it may not be up yet, and
        // `pointer` looks again every second.
        Some(source)
    }

    fn refresh_monitors(&mut self) {
        let mut monitors = Vec::new();
        if let Some(reply) = self
            .conn
            .randr_get_screen_resources_current(self.root)
            .ok()
            .and_then(|c| c.reply().ok())
        {
            for crtc in reply.crtcs {
                if let Some(info) = self
                    .conn
                    .randr_get_crtc_info(crtc, 0)
                    .ok()
                    .and_then(|c| c.reply().ok())
                {
                    if info.width > 0 && info.height > 0 {
                        monitors.push(Rect::new(
                            info.x as f32,
                            info.y as f32,
                            info.width as f32,
                            info.height as f32,
                        ));
                    }
                }
            }
        }
        if monitors.is_empty() {
            monitors.push(Rect::new(
                0.0,
                0.0,
                self.root_w.max(1) as f32,
                self.root_h.max(1) as f32,
            ));
        }
        self.monitors = monitors;
    }

    fn monitor_containing(&self, x: f32, y: f32) -> Rect {
        self.monitors
            .iter()
            .find(|m| m.contains(x, y))
            .copied()
            .unwrap_or(Rect::new(0.0, 0.0, self.root_w as f32, self.root_h as f32))
    }

    fn property_u32s(&self, window: u32, atom: u32, max_units: u32) -> Vec<u32> {
        if atom == 0 {
            return Vec::new();
        }
        match self
            .conn
            .get_property(false, window, atom, AtomEnum::CARDINAL, 0, max_units)
            .ok()
            .and_then(|c| c.reply().ok())
        {
            Some(reply) => parse_u32_property(&reply),
            None => Vec::new(),
        }
    }

    fn refresh_panels(&mut self) {
        self.last_refresh = Instant::now();
        let mut panels: Vec<Panel> = Vec::new();

        if let Some(clock) = clock_override() {
            let monitor = self.monitor_containing(clock.x + clock.w / 2.0, clock.y + clock.h / 2.0);
            self.placements = vec![Placement { clock, monitor }];
            return;
        }

        let clients = self.property_u32s(self.root, self.atom_client_list, 256);
        for window in clients {
            for strut in [
                self.property_u32s(window, self.atom_strut_partial, 16),
                self.property_u32s(window, self.atom_strut, 16),
            ] {
                if strut.len() < 4 {
                    continue;
                }
                let (left, right, top, bottom) = (strut[0], strut[1], strut[2], strut[3]);
                // _NET_WM_STRUT_PARTIAL continues with start/end pairs:
                // left (4, 5), right (6, 7), top (8, 9), bottom (10, 11).
                // Plain _NET_WM_STRUT lacks them: use the whole edge.
                let get = |i: usize| -> i32 { strut.get(i).copied().unwrap_or(0) as i32 };
                if top > 0 && top <= 96 {
                    let sx = get(8);
                    let ex = get(9);
                    let (x, w) = if ex > sx && sx >= 0 {
                        (sx as f32, (ex - sx + 1) as f32)
                    } else {
                        (0.0, self.root_w as f32)
                    };
                    let mon = self.monitor_containing(x + w / 2.0, top as f32 / 2.0);
                    add_panel(
                        &mut panels,
                        Rect::new(mon.x + (x - mon.x).max(0.0), mon.y, w, top as f32),
                        Edge::Top,
                        self.root_w as f32,
                        self.root_h as f32,
                    );
                }
                if bottom > 0 && bottom <= 96 {
                    let sx = get(10);
                    let ex = get(11);
                    let (x, w) = if ex > sx && sx >= 0 {
                        (sx as f32, (ex - sx + 1) as f32)
                    } else {
                        (0.0, self.root_w as f32)
                    };
                    let mon = self
                        .monitor_containing(x + w / 2.0, self.root_h as f32 - bottom as f32 / 2.0);
                    add_panel(
                        &mut panels,
                        Rect::new(
                            mon.x + (x - mon.x).max(0.0),
                            mon.bottom() - bottom as f32,
                            w,
                            bottom as f32,
                        ),
                        Edge::Bottom,
                        self.root_w as f32,
                        self.root_h as f32,
                    );
                }
                if left > 0 && left <= 96 {
                    pointer_push_vertical(
                        &mut panels,
                        left as f32,
                        get(4),
                        get(5),
                        self,
                        Edge::Left,
                    );
                }
                if right > 0 && right <= 96 {
                    pointer_push_vertical(
                        &mut panels,
                        right as f32,
                        get(6),
                        get(7),
                        self,
                        Edge::Right,
                    );
                }
                break; // strut_partial used when present; don't also read _STRUT
            }
        }

        self.placements = panels
            .iter()
            .map(|panel| {
                let clock = clock_rect_for_panel(panel, &platform::current_desktop());
                let monitor =
                    self.monitor_containing(clock.x + clock.w / 2.0, clock.y + clock.h / 2.0);
                Placement { clock, monitor }
            })
            .collect();
        self.panels = panels;
    }

    pub fn placements(&self) -> &[Placement] {
        &self.placements
    }

    /// Current pointer position (root coordinates) and button mask.
    /// Refreshes panel detection at most once a second.
    pub fn pointer(&mut self) -> Option<(i32, i32, u16)> {
        if self.last_refresh.elapsed() >= PANEL_REFRESH {
            self.refresh_panels();
        }
        let reply = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        Some((reply.root_x as i32, reply.root_y as i32, reply.mask.into()))
    }
}

fn add_panel(panels: &mut Vec<Panel>, rect: Rect, edge: Edge, root_w: f32, root_h: f32) {
    let (long_ok, thick_ok) = match edge {
        Edge::Top | Edge::Bottom => (
            rect.w >= 80.0 && rect.w <= root_w + 4.0,
            rect.h >= 16.0 && rect.h <= 96.0,
        ),
        Edge::Left | Edge::Right => (
            rect.h >= 80.0 && rect.h <= root_h + 4.0,
            rect.w >= 16.0 && rect.w <= 96.0,
        ),
    };
    if !long_ok || !thick_ok {
        return;
    }
    if panels.iter().any(|p| {
        p.edge == edge
            && (p.rect.x - rect.x).abs() < 2.0
            && (p.rect.y - rect.y).abs() < 2.0
            && (p.rect.w - rect.w).abs() < 2.0
            && (p.rect.h - rect.h).abs() < 2.0
    }) {
        return;
    }
    panels.push(Panel { rect, edge });
}

fn pointer_push_vertical(
    panels: &mut Vec<Panel>,
    thickness: f32,
    start: i32,
    end: i32,
    source: &HoverSource,
    edge: Edge,
) {
    let (y, h) = if end > start && start >= 0 {
        (start as f32, (end - start + 1) as f32)
    } else {
        (0.0, source.root_h as f32)
    };
    let mon = source.monitor_containing(source.root_w as f32 / 2.0, y + h / 2.0);
    let x = match edge {
        Edge::Left => mon.x,
        Edge::Right => mon.right() - thickness,
        _ => mon.x,
    };
    let rect = Rect::new(x, mon.y + (y - mon.y).max(0.0), thickness, h);
    add_panel(
        panels,
        rect,
        edge,
        source.root_w as f32,
        source.root_h as f32,
    );
}

/// Where the clock lives on a panel: GNOME's top bar carries its clock in
/// the centre; KWin/Xfce/Cinnamon/MATE and the Windows taskbar carry theirs
/// at the right end; side panels at the bottom end.
fn clock_rect_for_panel(panel: &Panel, desktop: &str) -> Rect {
    let r = panel.rect;
    let gnome = desktop
        .split([':', '_'])
        .any(|part| part.eq_ignore_ascii_case("GNOME"));
    match panel.edge {
        Edge::Top if gnome => {
            let w = 180.0f32.min(r.w);
            Rect::new(r.x + (r.w - w) / 2.0, r.y, w, r.h)
        }
        Edge::Top => {
            let w = 130.0f32.min(r.w);
            Rect::new(r.right() - w - 8.0, r.y, w, r.h)
        }
        Edge::Bottom => {
            let w = 130.0f32.min(r.w);
            Rect::new(r.right() - w - 8.0, r.y, w, r.h)
        }
        Edge::Left | Edge::Right => {
            let h = 120.0f32.min(r.h);
            Rect::new(r.x, r.bottom() - h - 8.0, r.w, h)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_spec() {
        let rect = parse_clock_spec("10, 0,180,36").unwrap();
        assert_eq!((rect.x, rect.w, rect.h), (10.0, 180.0, 36.0));
        for bad in ["", "1,2,3", "1,2,0,4", "1,x,2,3,4", "1,2,3,4,5"] {
            assert!(parse_clock_spec(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn gnome_clock_is_centred_and_others_sit_right() {
        let panel = Panel {
            rect: Rect::new(0.0, 0.0, 1920.0, 32.0),
            edge: Edge::Top,
        };
        assert_eq!(clock_rect_for_panel(&panel, "GNOME").x, 870.0);
        assert_eq!(clock_rect_for_panel(&panel, "XFCE").x, 1782.0);
    }
}
