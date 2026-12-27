//! The application state machine, ported from the original
//! `src/clock_app.cpp`. It keeps the native panel clock untouched and opens
//! the popover card above it (Windows) — equivalently anchored to a panel
//! clock on X11, or toggled by tray click / shortcut on Wayland where
//! compositor rules forbid global pointer watching.
//!
//! Constants and behaviours carried over: 500 ms steady-hover delay before
//! opening (a passing pointer must not flash the card), up to 1200 ms wait
//! for the first time.ir answer of the day before showing the local
//! fallback, proximity tolerance around the card, click on the clock is
//! left to the desktop's own calendar, and an outside click dismisses any
//! open card at once.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorIcon, Window, WindowId, WindowLevel};

use tiny_skia::{Pixmap, PremultipliedColorU8};

use crate::content::{make_popover_content, PopoverContent};
use crate::hover::{HoverSource, Placement};
use crate::motion::{CardMotion, Phase};
use crate::platform;
use crate::render::{
    render_about, render_popover, AboutTarget, Rect, RenderedCard, TextSys, AUTHOR_URL, CARD_NUMBER,
    TIMEIR_URL,
};
use crate::service::{CalendarService, CalendarSnapshot};
use crate::tray::TrayMsg;
use crate::calendar::Date;

const POLL_INTERVAL: Duration = Duration::from_millis(50);
const HOVER_DELAY: Duration = Duration::from_millis(500);
const DATA_WAIT: Duration = Duration::from_millis(1200);
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
const COPY_FEEDBACK: Duration = Duration::from_millis(1600);

#[derive(Debug, Clone)]
pub enum UserEvent {
    Tray(TrayMsg),
    /// A line received on the control socket (`segah --toggle` etc.).
    Remote(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Hidden,
    Popover,
    About,
}

pub struct App {
    listener: Option<std::os::unix::net::UnixListener>,
    autostart_flag: Arc<AtomicBool>,
    reveal_on_start: bool,
    pending_about: bool,

    window: Option<Arc<Window>>,
    surface: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
    proxy: EventLoopProxy<UserEvent>,
    surface_size: (u32, u32),
    // Kept only to drop the connection politely at exit; used to set the
    // X11 "do not focus" hint on the popover window.
    x11_conn: Option<x11rb::rust_connection::RustConnection>,

    text: Option<TextSys>,
    calendar: CalendarService,
    hover: Option<HoverSource>,

    mode: Mode,
    motion: CardMotion,
    rendered: Option<RenderedCard>,

    content: PopoverContent,
    shown_content: Option<PopoverContent>,
    content_snapshot: CalendarSnapshot,
    content_day: Date,
    content_valid: bool,

    placement: Option<Placement>,
    last_popover_anchor: Option<(Rect, Rect)>,
    last_about_anchor: Option<(Rect, Rect)>,

    hovering: bool,
    hover_since: Option<Instant>,
    click_suppressed: bool,
    prev_buttons: u16,
    last_poll: Instant,

    last_cursor: (f64, f64),
    hover_link: Option<usize>,
    hover_about: bool,
    hover_target: AboutTarget,
    copied: bool,
    copied_until: Option<Instant>,

    shutting_down: bool,
}

impl App {
    pub fn new(
        listener: std::os::unix::net::UnixListener,
        autostart_flag: Arc<AtomicBool>,
        reveal_on_start: bool,
        pending_about: bool,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Self {
        Self {
            listener: Some(listener),
            proxy,
            autostart_flag,
            reveal_on_start,
            pending_about,
            window: None,
            surface: None,
            surface_size: (0, 0),
            x11_conn: None,
            text: None,
            calendar: CalendarService::new(),
            hover: None,
            mode: Mode::Hidden,
            motion: CardMotion::default(),
            rendered: None,
            content: PopoverContent::default(),
            shown_content: None,
            content_snapshot: CalendarSnapshot::default(),
            content_day: Date::default(),
            content_valid: false,
            placement: None,
            last_popover_anchor: None,
            last_about_anchor: None,
            hovering: false,
            hover_since: None,
            click_suppressed: false,
            prev_buttons: 0,
            last_cursor: (0.0, 0.0),
            last_poll: Instant::now(),
            hover_link: None,
            hover_about: false,
            hover_target: AboutTarget::None,
            copied: false,
            copied_until: None,
            shutting_down: false,
        }
    }

    fn scale(&self) -> f32 {
        self.window
            .as_ref()
            .map(|w| w.scale_factor() as f32)
            .unwrap_or(1.0)
    }

    fn primary_monitor_rect(&self) -> Option<Rect> {
        let window = self.window.as_ref()?;
        let monitor = window.primary_monitor()?;
        let size = monitor.size();
        let pos = monitor.position();
        Some(Rect::new(
            pos.x as f32,
            pos.y as f32,
            size.width as f32,
            size.height as f32,
        ))
    }

    fn parse_clock_env(&self) -> Option<Rect> {
        let spec = std::env::var("SEGAH_CLOCK").ok()?;
        let parts: Vec<i32> = spec.split(',').filter_map(|p| p.trim().parse().ok()).collect();
        if parts.len() == 4 && parts[2] > 0 && parts[3] > 0 {
            Some(Rect::new(
                parts[0] as f32,
                parts[1] as f32,
                parts[2] as f32,
                parts[3] as f32,
            ))
        } else {
            None
        }
    }

    /// The anchor used when there is no X11 panel to learn from (Wayland):
    /// the top-centre of the primary monitor on GNOME (where its clock
    /// lives), the bottom-right corner elsewhere — the Windows position.
    fn default_anchor(&self) -> (Rect, Rect) {
        let s = self.scale();
        let monitor = self
            .primary_monitor_rect()
            .unwrap_or(Rect::new(0.0, 0.0, 1280.0, 720.0));
        if let Some(clock) = self.parse_clock_env() {
            return (clock, monitor);
        }
        let desktop = platform::current_desktop();
        let gnome = desktop
            .split([':', '_'])
            .any(|part| part.eq_ignore_ascii_case("GNOME"));
        let h = 36.0 * s;
        let clock = if gnome {
            let w = 180.0 * s;
            Rect::new(monitor.x + (monitor.w - w) / 2.0, monitor.y, w, h)
        } else {
            let w = 130.0 * s;
            Rect::new(monitor.right() - w - 8.0 * s, monitor.bottom() - h, w, h)
        };
        (clock, monitor)
    }

    fn preferred_anchor(&self) -> (Rect, Rect) {
        if let Some(p) = &self.placement {
            return (p.clock, p.monitor);
        }
        if let Some(hover) = &self.hover {
            if let Some(p) = hover.placements().first() {
                return (p.clock, p.monitor);
            }
        }
        self.default_anchor()
    }

    fn set_x11_focus_hint(&self, take_focus: bool) {
        let (Some(conn), Some(window)) = (&self.x11_conn, &self.window) else {
            return;
        };
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{ConnectionExt as _, PropMode};
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let xcb_window = match handle.as_raw() {
            RawWindowHandle::Xcb(xcb) => xcb.window.get(),
            _ => return,
        };
        let Ok(cookie) = conn.intern_atom(false, b"WM_HINTS") else {
            return;
        };
        let Ok(reply) = cookie.reply() else { return };
        let atom = reply.atom;
        // WM_HINTS: flags(InputHint=1), input, then 7 unused longs.
        let mut data = [0u8; 36];
        data[0..4].copy_from_slice(&1u32.to_le_bytes());
        data[4..8].copy_from_slice(&(if take_focus { 1u32 } else { 0u32 }).to_le_bytes());
        let _ = conn.change_property(
            PropMode::REPLACE,
            xcb_window,
            atom,
            atom,
            32,
            (data.len() / 4) as u32,
            &data,
        );
    }

    fn apply_card(&mut self, card: RenderedCard) {
        let (w, h) = card.window_size;
        let (x, y) = card.window_pos;
        self.rendered = Some(card);
        if let (Some(surface), Some(window)) = (&mut self.surface, &self.window) {
            if self.surface_size != (w, h) {
                let _ = surface.resize(
                    std::num::NonZeroU32::new(w).unwrap_or(std::num::NonZeroU32::new(1).unwrap()),
                    std::num::NonZeroU32::new(h).unwrap_or(std::num::NonZeroU32::new(1).unwrap()),
                );
                self.surface_size = (w, h);
            }
            let _ = window.request_inner_size(PhysicalSize::new(w, h));
            window.set_outer_position(PhysicalPosition::new(x, y));
            if window.is_visible() != Some(true) {
                window.set_visible(true);
            }
        }
    }

    fn present(&mut self) {
        let alpha = self.motion.alpha();
        let dy = self.motion.offset().round() as i32;
        let (Some(surface), Some(rendered)) = (&mut self.surface, &self.rendered) else {
            return;
        };
        let (w, h) = rendered.window_size;
        if self.surface_size != (w, h) {
            let _ = surface.resize(
                std::num::NonZeroU32::new(w).unwrap_or(std::num::NonZeroU32::new(1).unwrap()),
                std::num::NonZeroU32::new(h).unwrap_or(std::num::NonZeroU32::new(1).unwrap()),
            );
            self.surface_size = (w, h);
        }
        let frame: Pixmap = if alpha >= 0.999 && dy == 0 {
            rendered.pixmap.clone()
        } else {
            composite(&rendered.pixmap, alpha, dy)
        };
        let Ok(mut buffer) = surface.buffer_mut() else {
            return;
        };
        let pixels = frame.pixels();
        if buffer.len() != pixels.len() {
            return;
        }
        for (dst, src) in buffer.iter_mut().zip(pixels.iter()) {
            *dst = ((src.alpha() as u32) << 24) | ((src.red() as u32) << 16) | ((src.green() as u32) << 8) | src.blue() as u32;
        }
        let _ = buffer.present();
    }

    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn refresh_content(&mut self) -> bool {
        let snapshot = self.calendar.snapshot();
        let today = platform::local_today();
        if self.content_valid && self.content_day == today && self.content_snapshot == snapshot {
            return false;
        }
        self.content = make_popover_content(&snapshot);
        self.content_snapshot = snapshot;
        self.content_day = today;
        self.content_valid = true;
        true
    }

    fn show_popover(&mut self, clock: Rect, monitor: Rect, animate: bool) {
        self.last_popover_anchor = Some((clock, monitor));
        let scale = self.scale();
        let (rendered, above) = {
            let Some(ts) = &mut self.text else { return };
            let rendered = render_popover(
                ts,
                &self.content,
                clock,
                monitor,
                scale,
                self.hover_link,
                self.hover_about,
            );
            let above = rendered.above;
            (rendered, above)
        };
        self.mode = Mode::Popover;
        self.shown_content = Some(self.content.clone());
        self.apply_card(rendered);
        self.set_x11_focus_hint(false);
        if animate {
            let slide = (6.0 * self.scale()).round().max(4.0);
            self.motion.begin_show(
                slide,
                if above { 1.0 } else { -1.0 },
                Duration::from_millis(125),
            );
        } else {
            self.motion.mark_shown();
        }
        self.request_redraw();
    }

    fn update_popover(&mut self) {
        let Some((clock, monitor)) = self.last_popover_anchor else {
            return;
        };
        if self.hover_link.is_some_and(|i| {
            self.rendered.as_ref().is_none_or(|r| i >= r.links.len())
        }) {
            self.hover_link = None;
        }
        let scale = self.scale();
        let rendered = {
            let Some(ts) = &mut self.text else { return };
            render_popover(
                ts,
                &self.content,
                clock,
                monitor,
                scale,
                self.hover_link,
                self.hover_about,
            )
        };
        self.shown_content = Some(self.content.clone());
        self.apply_card(rendered);
        self.request_redraw();
    }

    fn hide_popover_animated(&mut self) {
        if self.mode != Mode::Popover || !self.motion.is_visible() {
            return;
        }
        if self.motion.alpha() <= 0.001 {
            self.hide_all_now();
            return;
        }
        let above = self.rendered.as_ref().map(|r| r.above).unwrap_or(true);
        let slide = (6.0 * self.scale()).round().max(4.0);
        self.motion.begin_hide(
            slide,
            if above { 1.0 } else { -1.0 },
            Duration::from_millis(85),
        );
        self.request_redraw();
    }

    fn hide_all_now(&mut self) {
        self.motion.hide_now();
        self.mode = Mode::Hidden;
        self.hover_link = None;
        self.hover_about = false;
        self.hover_target = AboutTarget::None;
        if let Some(window) = &self.window {
            window.set_visible(false);
        }
    }

    fn reset_hover(&mut self) {
        self.hover_since = None;
        self.hovering = false;
        self.shown_content = None;
        self.hide_popover_animated();
    }

    fn show_about(&mut self) {
        // The About card owns the screen; the popover leaves at once.
        self.hovering = false;
        self.hover_since = None;
        self.shown_content = None;
        let (clock, monitor) = self
            .last_popover_anchor
            .unwrap_or_else(|| self.preferred_anchor());
        self.last_about_anchor = Some((clock, monitor));
        self.copied = false;
        self.copied_until = None;
        self.hover_target = AboutTarget::None;
        self.rerender_about();
        self.mode = Mode::About;
        self.set_x11_focus_hint(true);
        if let Some(window) = &self.window {
            window.focus_window();
        }
        self.motion
            .begin_show(8.0, 1.0, Duration::from_millis(170));
        self.request_redraw();
    }

    fn rerender_about(&mut self) {
        let Some((clock, monitor)) = self.last_about_anchor else {
            return;
        };
        let scale = self.scale();
        let rendered = {
            let Some(ts) = &mut self.text else { return };
            render_about(
                ts,
                clock,
                monitor,
                scale,
                self.hover_target,
                self.copied,
            )
        };
        self.apply_card(rendered);
    }

    fn card_screen_rect(&self) -> Option<Rect> {
        let rendered = self.rendered.as_ref()?;
        let window = self.window.as_ref()?;
        let pos = window.outer_position().ok()?;
        Some(Rect::new(
            pos.x as f32 + rendered.body.x,
            pos.y as f32 + rendered.body.y,
            rendered.body.w,
            rendered.body.h,
        ))
    }

    fn show_popover_at_preferred(&mut self) {
        self.refresh_content();
        let (clock, monitor) = self.preferred_anchor();
        self.hovering = true;
        self.show_popover(clock, monitor, true);
    }

    fn toggle_popover(&mut self) {
        match self.mode {
            Mode::Popover => self.hide_popover_animated(),
            Mode::About => self.hide_all_now(),
            Mode::Hidden => self.show_popover_at_preferred(),
        }
    }

    fn handle_tray(&mut self, msg: TrayMsg, target: &ActiveEventLoop) {
        match msg {
            TrayMsg::Activate(x, y) => {
                if self.mode != Mode::Hidden {
                    self.hide_all_now();
                    self.hovering = false;
                    self.hover_since = None;
                    self.shown_content = None;
                } else if x == 0 && y == 0 {
                    self.show_popover_at_preferred();
                } else {
                    // Anchor the arrow at the click point, like a clock there.
                    self.refresh_content();
                    let s = self.scale();
                    let clock = Rect::new(x as f32 - 45.0 * s, y as f32 - 18.0 * s, 90.0 * s, 36.0 * s);
                    let monitor = self.monitor_containing(x as f32, y as f32);
                    self.hovering = true;
                    self.show_popover(clock, monitor, true);
                }
            }
            TrayMsg::TogglePopover => self.toggle_popover(),
            TrayMsg::ShowAbout => self.show_about(),
            TrayMsg::ToggleAutostart => {
                let enabled = !platform::autostart_enabled();
                platform::set_autostart(enabled);
                self.autostart_flag
                    .store(platform::autostart_enabled(), Ordering::SeqCst);
            }
            TrayMsg::Exit => self.begin_shutdown(target),
        }
    }

    fn monitor_containing(&self, x: f32, y: f32) -> Rect {
        if let Some(hover) = &self.hover {
            for p in hover.placements() {
                if p.monitor.contains(x, y) {
                    return p.monitor;
                }
            }
        }
        // Multi-monitor Wayland: fall back to the primary monitor.
        self.primary_monitor_rect()
            .unwrap_or(Rect::new(0.0, 0.0, 1280.0, 720.0))
    }

    fn handle_remote(&mut self, cmd: &str, target: &ActiveEventLoop) {
        match cmd {
            "toggle" => self.toggle_popover(),
            "show" => {
                if self.mode == Mode::About {
                    self.hide_all_now();
                }
                if self.mode != Mode::Popover {
                    self.show_popover_at_preferred();
                }
            }
            "hide" => {
                self.hovering = false;
                self.hover_since = None;
                self.shown_content = None;
                if self.mode == Mode::About {
                    self.hide_all_now();
                } else {
                    self.hide_popover_animated();
                }
            }
            "about" => self.show_about(),
            "exit" => self.begin_shutdown(target),
            _ => {}
        }
    }

    fn begin_shutdown(&mut self, target: &ActiveEventLoop) {
        if self.shutting_down {
            return;
        }
        self.shutting_down = true;
        self.calendar.stop();
        target.exit();
    }

    /// One 50 ms poll tick of the X11 hover state machine (see module docs).
    fn poll_hover(&mut self) {
        let Some((px, py, mask)) = self.hover.as_mut().and_then(|h| h.pointer()) else {
            return;
        };
        let placements: Vec<Placement> = self
            .hover
            .as_ref()
            .map(|h| h.placements().to_vec())
        .unwrap_or_default();
        if placements.is_empty() {
            return;
        }
        let pxf = px as f32;
        let pyf = py as f32;

        // A fresh button press outside every card dismisses them at once —
        // the X11 equivalent of the Windows low-level mouse hook.
        let buttons = mask & 0x0700;
        let pressed_edge = buttons != 0 && self.prev_buttons & 0x0700 == 0;
        self.prev_buttons = buttons;
        if pressed_edge && self.mode != Mode::Hidden {
            let inside = self
                .card_screen_rect()
                .is_some_and(|r| r.contains(pxf, pyf));
            if !inside {
                self.click_suppressed = true;
                self.reveal_on_start = false;
                self.hovering = false;
                self.hover_since = None;
                self.shown_content = None;
                self.hide_all_now();
                return;
            }
        }

        // The active placement is the panel whose clock is under the cursor;
        // otherwise keep the previous one while its panel still exists.
        let mut under_cursor: Option<Placement> = None;
        for candidate in &placements {
            let hit = candidate.clock.inflated(1.0);
            if hit.contains(pxf, pyf) {
                under_cursor = Some(candidate.clone());
                break;
            }
        }
        if let Some(p) = &under_cursor {
            self.placement = Some(p.clone());
        } else if let Some(current) = &self.placement {
            let still_there = placements.iter().any(|p| {
                (p.clock.x - current.clock.x).abs() < 1.0
                    && (p.clock.y - current.clock.y).abs() < 1.0
            });
            if still_there {
                self.placement = placements
                    .iter()
                    .find(|p| {
                        (p.clock.x - current.clock.x).abs() < 1.0
                            && (p.clock.y - current.clock.y).abs() < 1.0
                    })
                    .cloned();
            } else {
                self.placement = placements.first().cloned();
            }
        } else {
            self.placement = placements.first().cloned();
        }
        let Some(placement) = self.placement.clone() else {
            return;
        };

        // While the About card is up, the popover stays away.
        if self.mode == Mode::About {
            return;
        }

        // First run after install: keep the popover up until an outside
        // click (handled above) or a hover over the clock takes over.
        let over_clock = under_cursor.is_some();
        if self.reveal_on_start {
            if over_clock {
                self.reveal_on_start = false;
            } else {
                if self.mode != Mode::Popover {
                    self.hovering = true;
                    self.show_popover(placement.clock, placement.monitor, true);
                }
                return;
            }
        }

        let scale = self.scale();
        let proximity = (34.0 * scale).round().max(10.0);
        let over_popover = self.mode == Mode::Popover
            && self
                .card_screen_rect()
                .is_some_and(|r| r.inflated(proximity).contains(pxf, pyf));
        if !over_clock && !over_popover {
            self.click_suppressed = false;
            self.reset_hover();
            return;
        }

        // A click on the clock belongs to the desktop's own calendar flyout;
        // don't cover it with our popover. Wait for the pointer to leave.
        if over_clock {
            if buttons != 0 {
                self.click_suppressed = true;
                self.reset_hover();
                return;
            }
            if self.click_suppressed {
                self.reset_hover();
                return;
            }
        }

        let now = Instant::now();
        if self.hover_since.is_none() {
            self.hover_since = Some(now);
        }
        let hover_since = self.hover_since.unwrap();

        // A passing pointer must not flash the card.
        if self.mode != Mode::Popover && now.duration_since(hover_since) < HOVER_DELAY {
            return;
        }
        // Don't open with the local fallback while the first answer of the
        // day is on its way; if it takes longer, show the fallback anyway.
        if self.mode != Mode::Popover
            && !self.content.from_api
            && self.calendar.is_pending()
            && now.duration_since(hover_since) < DATA_WAIT
        {
            return;
        }

        if !self.hovering {
            self.hovering = true;
            if self.mode != Mode::Popover {
                self.show_popover(placement.clock, placement.monitor, true);
            }
            return;
        }
        if self.mode != Mode::Popover {
            self.show_popover(placement.clock, placement.monitor, true);
            return;
        }
        if self.shown_content.as_ref() != Some(&self.content) {
            self.update_popover();
        }
    }

    fn on_cursor_moved(&mut self, pos: (f64, f64)) {
        self.last_cursor = pos;
        let (x, y) = (pos.0 as f32, pos.1 as f32);
        match self.mode {
            Mode::Popover => {
                let Some(rendered) = &self.rendered else { return };
                let mut link = None;
                for (i, l) in rendered.links.iter().enumerate() {
                    if l.rect.contains(x, y) {
                        link = Some(i);
                        break;
                    }
                }
                let about = rendered
                    .about_rect
                    .is_some_and(|r| r.contains(x, y));
                if link != self.hover_link || about != self.hover_about {
                    self.hover_link = link;
                    self.hover_about = about;
                    self.update_popover();
                }
                if let Some(window) = &self.window {
                    window.set_cursor_icon(if link.is_some() || about {
                        CursorIcon::Pointer
                    } else {
                        CursorIcon::Default
                    });
                }
            }
            Mode::About => {
                let Some(rendered) = &self.rendered else { return };
                let target = if rendered.copy_rect.contains(x, y) {
                    AboutTarget::Copy
                } else if rendered.timeir_rect.contains(x, y) && rendered.timeir_rect.w > 0.0 {
                    AboutTarget::TimeIr
                } else if rendered.author_rect.contains(x, y) && rendered.author_rect.w > 0.0 {
                    AboutTarget::Author
                } else {
                    AboutTarget::None
                };
                if target != self.hover_target {
                    self.hover_target = target;
                    self.rerender_about();
                    self.request_redraw();
                }
                if let Some(window) = &self.window {
                    window.set_cursor_icon(if target != AboutTarget::None {
                        CursorIcon::Pointer
                    } else {
                        CursorIcon::Default
                    });
                }
            }
            Mode::Hidden => {}
        }
    }

    fn on_click(&mut self, pos: (f64, f64)) {
        let (x, y) = (pos.0 as f32, pos.1 as f32);
        match self.mode {
            Mode::Popover => {
                let Some(rendered) = &self.rendered else { return };
                if rendered.about_rect.is_some_and(|r| r.contains(x, y)) {
                    self.show_about();
                    return;
                }
                for link in &rendered.links {
                    if link.rect.contains(x, y) {
                        let url = if link.url.is_empty() {
                            platform::google_search_url(&link.text)
                        } else {
                            link.url.clone()
                        };
                        platform::open_url(&url);
                        return;
                    }
                }
            }
            Mode::About => {
                let Some(rendered) = &self.rendered else { return };
                if rendered.copy_rect.contains(x, y) {
                    if platform::copy_to_clipboard(CARD_NUMBER) {
                        self.copied = true;
                        self.copied_until = Some(Instant::now() + COPY_FEEDBACK);
                        self.rerender_about();
                        self.request_redraw();
                    }
                } else if rendered.timeir_rect.w > 0.0 && rendered.timeir_rect.contains(x, y) {
                    platform::open_url(TIMEIR_URL);
                } else if rendered.author_rect.w > 0.0 && rendered.author_rect.contains(x, y) {
                    platform::open_url(AUTHOR_URL);
                }
            }
            Mode::Hidden => {}
        }
    }
}

fn composite(src: &Pixmap, alpha: f32, dy: i32) -> Pixmap {
    let (w, h) = (src.width(), src.height());
    let mut out = Pixmap::new(w, h).expect("frame pixmap");
    let ga = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    let src_pixels = src.pixels();
    let dst = out.pixels_mut();
    for y in 0..h as i32 {
        let sy = y - dy;
        if sy < 0 || sy >= h as i32 {
            continue;
        }
        let src_row = sy as usize * w as usize;
        let dst_row = y as usize * w as usize;
        for x in 0..w as usize {
            let s = src_pixels[src_row + x];
            if s.alpha() == 0 || ga == 0 {
                continue;
            }
            dst[dst_row + x] = PremultipliedColorU8::from_rgba(
                (s.red() as u32 * ga / 255) as u8,
                (s.green() as u32 * ga / 255) as u8,
                (s.blue() as u32 * ga / 255) as u8,
                (s.alpha() as u32 * ga / 255) as u8,
            )
            .unwrap_or(PremultipliedColorU8::TRANSPARENT);
        }
    }
    out
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, target: &ActiveEventLoop) {
        if self.window.is_some() || self.shutting_down {
            return;
        }
        let window_attributes = Window::default_attributes()
            .with_title("Segah")
            .with_decorations(false)
            .with_transparent(true)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_resizable(false)
            .with_visible(false)
            .with_inner_size(LogicalSize::new(360.0, 240.0));
        let window = match target.create_window(window_attributes) {
            Ok(window) => Arc::new(window),
            Err(err) => {
                eprintln!("segah: could not create the window: {err}");
                target.exit();
                return;
            }
        };
        self.window = Some(window.clone());

        // softbuffer 0.4: the Context owns a display handle and the Surface
        // borrows the Context. Leak the Context once (it lives as long as
        // the window, i.e. forever for this daemon) so the Surface has a
        // stable context to point at.
        let context = match softbuffer::Context::new(window.clone()) {
            Ok(context) => context,
            Err(err) => {
                eprintln!("segah: could not create the drawing context: {err}");
                target.exit();
                return;
            }
        };
        let context: &'static softbuffer::Context<Arc<Window>> = Box::leak(Box::new(context));
        match softbuffer::Surface::new(context, window.clone()) {
            Ok(surface) => self.surface = Some(surface),
            Err(err) => {
                // e.g. an X11 server without a 32-bit ARGB visual: nothing
                // sensible to draw into, so exit cleanly instead of dying.
                eprintln!("segah: could not create the drawing surface: {err}");
                target.exit();
                return;
            }
        }

        self.text = Some(TextSys::new());

        // X11 helpers: hover source + a plain connection for the focus hint.
        self.hover = HoverSource::connect();
        if self.hover.is_some() {
            self.x11_conn = x11rb::connect(None).ok().map(|(conn, _)| conn);
            self.placement = self
                .hover
                .as_ref()
                .and_then(|h| h.placements().first().cloned());
        }

        // Tray icon: messages are bridged onto the event loop.
        let proxy = self.proxy.clone();
        if std::env::var_os("SEGAH_NO_TRAY").is_none() {
            let (tx, rx) = std::sync::mpsc::channel::<TrayMsg>();
            let _ = crate::tray::spawn(tx, Arc::clone(&self.autostart_flag));
            let proxy2 = proxy.clone();
            std::thread::spawn(move || {
                while let Ok(msg) = rx.recv() {
                    let _ = proxy2.send_event(UserEvent::Tray(msg));
                }
            });
        }

        // Control socket: `segah --toggle` and friends land here.
        if let Some(listener) = self.listener.take() {
            let proxy3 = proxy.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if let Ok(mut stream) = stream {
                        use std::io::{BufRead, BufReader};
                        let mut line = String::new();
                        let mut reader = BufReader::new(&mut stream);
                        if reader.read_line(&mut line).is_ok() {
                            let _ = proxy3.send_event(UserEvent::Remote(line.trim().to_string()));
                        }
                    }
                }
            });
        }

        self.calendar.start();
        self.calendar.request_today();
        let _ = self.refresh_content();
        self.last_poll = Instant::now() - POLL_INTERVAL;

        if self.pending_about {
            self.pending_about = false;
            self.show_about();
        } else if self.reveal_on_start {
            self.show_popover_at_preferred();
        }
        target.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + POLL_INTERVAL,
        ));
    }

    fn user_event(&mut self, target: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Tray(msg) => self.handle_tray(msg, target),
            UserEvent::Remote(cmd) => self.handle_remote(&cmd, target),
        }
    }

    fn window_event(
        &mut self,
        _target: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let is_ours = self
            .window
            .as_ref()
            .is_some_and(|w| w.id() == window_id);
        if !is_ours {
            return;
        }
        match event {
            WindowEvent::RedrawRequested => self.present(),
            WindowEvent::Resized(size) => {
                let (w, h) = (size.width, size.height);
                if (w, h) != self.surface_size && w > 0 && h > 0 {
                    if let Some(surface) = &mut self.surface {
                        let _ = surface.resize(
                            std::num::NonZeroU32::new(w).unwrap_or(std::num::NonZeroU32::new(1).unwrap()),
                            std::num::NonZeroU32::new(h).unwrap_or(std::num::NonZeroU32::new(1).unwrap()),
                        );
                        self.surface_size = (w, h);
                    }
                    self.request_redraw();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.on_cursor_moved((position.x, position.y));
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                // Button events carry no position; motion events always
                // precede them, so hit-test at the last known position.
                let pos = self.last_cursor;
                self.on_click(pos);
            }
            WindowEvent::KeyboardInput { event: key, .. } => {
                if key.state == ElementState::Pressed
                    && key.physical_key == PhysicalKey::Code(KeyCode::Escape)
                {
                    match self.mode {
                        Mode::About => self.hide_all_now(),
                        Mode::Popover => self.reset_hover(),
                        Mode::Hidden => {}
                    }
                }
            }
            WindowEvent::Focused(false) => {
                // The About card hides when it loses activation, like the
                // original. The popover never takes focus on X11 (hint
                // above); on Wayland losing it means the user clicked away.
                if self.mode == Mode::About {
                    self.hide_all_now();
                } else if self.mode == Mode::Popover && platform::is_wayland() {
                    self.hovering = false;
                    self.hover_since = None;
                    self.shown_content = None;
                    self.hide_popover_animated();
                }
            }
            WindowEvent::CloseRequested => {
                self.hide_all_now();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, target: &ActiveEventLoop) {
        if self.shutting_down {
            return;
        }
        let now = Instant::now();
        let mut needs_redraw = false;

        if self.motion.is_animating() {
            let finished = self.motion.tick();
            needs_redraw = true;
            if finished && self.motion.phase() == Phase::Hidden && self.mode == Mode::Popover {
                self.hide_all_now();
            }
        }
        if self.copied
            && self
                .copied_until
                .is_some_and(|t| now >= t)
        {
            self.copied = false;
            self.copied_until = None;
            if self.mode == Mode::About {
                self.rerender_about();
                needs_redraw = true;
            }
        }

        self.calendar.request_today();
        if self.refresh_content() && self.mode == Mode::Popover {
            self.update_popover();
        }

        if self.hover.is_some() && now.duration_since(self.last_poll) >= POLL_INTERVAL {
            self.last_poll = now;
            self.poll_hover();
        }

        if needs_redraw {
            self.request_redraw();
        }

        // Sleep until the nearest timer comes due; never busy-spin.
        let mut next: Option<Instant> = None;
        let mut consider = |t: Instant| {
            next = Some(match next {
                Some(current) => current.min(t),
                None => t,
            });
        };
        if let Some(t) = self.motion.next_frame_at() {
            consider(t);
        }
        if let Some(t) = self.copied_until {
            if self.mode == Mode::About {
                consider(t);
            }
        }
        if self.hover.is_some() {
            consider(self.last_poll + POLL_INTERVAL);
        }
        target.set_control_flow(match next {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }

    fn exiting(&mut self, _target: &ActiveEventLoop) {
        self.calendar.stop();
    }
}
