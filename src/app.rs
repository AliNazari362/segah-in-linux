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
use winit::platform::x11::WindowAttributesExtX11;
use winit::window::{CursorIcon, Window, WindowId, WindowLevel};

use tiny_skia::{Pixmap, PremultipliedColorU8};

use crate::calendar::Date;
use crate::content::{make_popover_content, PopoverContent};
use crate::hover::{HoverSource, Placement};
use crate::motion::{CardMotion, Phase};
use crate::platform;
use crate::present::Presenter;
use crate::render::{
    render_about, render_popover, AboutTarget, Rect, RenderedCard, TextSys, AUTHOR_URL,
    CARD_NUMBER, TIMEIR_URL,
};
use crate::service::{CalendarService, CalendarSnapshot};
use crate::tray::TrayMsg;

const POLL_INTERVAL: Duration = Duration::from_millis(50);
const HOVER_DELAY: Duration = Duration::from_millis(500);
const DATA_WAIT: Duration = Duration::from_millis(1200);
/// Wake-up interval while a card is open or a download is running, so that
/// new data reaches the screen without any input event.
const ACTIVE_INTERVAL: Duration = Duration::from_millis(250);
/// Wake-up interval when idle, to notice a new day.
const IDLE_INTERVAL: Duration = Duration::from_secs(60);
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
    presenter: Option<Presenter>,
    proxy: EventLoopProxy<UserEvent>,

    text: Option<TextSys>,
    calendar: CalendarService,
    hover: Option<HoverSource>,
    tray: Option<crate::tray::TrayHandle>,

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

    /// Whether the open card has held keyboard focus. Mutter reports a focus
    /// loss while mapping a window, which must not count as a dismissal.
    focused: bool,
    /// The popover was opened by command or tray rather than by hovering, so
    /// the pointer being elsewhere must not close it.
    pinned: bool,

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
            presenter: None,
            text: None,
            calendar: CalendarService::new(),
            hover: None,
            tray: None,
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
            focused: false,
            pinned: false,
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

    /// The anchor used when there is no X11 panel to learn from (Wayland):
    /// the top-centre of the primary monitor on GNOME (where its clock
    /// lives), the bottom-right corner elsewhere — the Windows position.
    fn default_anchor(&self) -> (Rect, Rect) {
        let s = self.scale();
        let monitor = self
            .primary_monitor_rect()
            .unwrap_or(Rect::new(0.0, 0.0, 1280.0, 720.0));
        if let Some(clock) = crate::hover::clock_override() {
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

    fn set_accepts_focus(&self, accepts: bool) {
        if let Some(presenter) = &self.presenter {
            presenter.set_accepts_focus(accepts);
        }
    }

    fn apply_card(&mut self, card: RenderedCard) {
        let (w, h) = card.window_size;
        let (x, y) = card.window_pos;
        self.rendered = Some(card);
        if let Some(window) = &self.window {
            let _ = window.request_inner_size(PhysicalSize::new(w, h));
            window.set_outer_position(PhysicalPosition::new(x, y));
            if window.is_visible() != Some(true) {
                window.set_visible(true);
                // Some window managers place a window themselves when it is
                // first mapped, so ask again.
                window.set_outer_position(PhysicalPosition::new(x, y));
            }
        }
    }

    fn present(&mut self) {
        let alpha = self.motion.alpha();
        let dy = self.motion.offset().round() as i32;
        let (Some(presenter), Some(rendered)) = (&self.presenter, &self.rendered) else {
            return;
        };
        if alpha >= 0.999 && dy == 0 {
            presenter.present(&rendered.pixmap);
        } else {
            presenter.present(&composite(&rendered.pixmap, alpha, dy));
        }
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
        self.set_accepts_focus(self.hover.is_none());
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
        if self
            .hover_link
            .is_some_and(|i| self.rendered.as_ref().is_none_or(|r| i >= r.links.len()))
        {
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
        self.pinned = false;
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
        self.focused = false;
        self.pinned = false;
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
        self.set_accepts_focus(true);
        if let Some(window) = &self.window {
            window.focus_window();
        }
        self.motion.begin_show(8.0, 1.0, Duration::from_millis(170));
        self.request_redraw();
    }

    fn rerender_about(&mut self) {
        let Some((clock, monitor)) = self.last_about_anchor else {
            return;
        };
        let scale = self.scale();
        let rendered = {
            let Some(ts) = &mut self.text else { return };
            render_about(ts, clock, monitor, scale, self.hover_target, self.copied)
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
        self.pinned = true;
        self.show_popover(clock, monitor, true);
    }

    /// True while the popover is up and not already on its way out.
    fn popover_is_open(&self) -> bool {
        self.mode == Mode::Popover && self.motion.phase() != Phase::Hiding
    }

    fn toggle_popover(&mut self) {
        match self.mode {
            Mode::Popover if self.popover_is_open() => self.hide_popover_animated(),
            Mode::Popover => self.show_popover_at_preferred(),
            Mode::About => self.hide_all_now(),
            Mode::Hidden => self.show_popover_at_preferred(),
        }
    }

    fn handle_tray(&mut self, msg: TrayMsg, target: &ActiveEventLoop) {
        match msg {
            TrayMsg::Activate(x, y) => {
                if self.popover_is_open() || self.mode == Mode::About {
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
                    let clock =
                        Rect::new(x as f32 - 45.0 * s, y as f32 - 18.0 * s, 90.0 * s, 36.0 * s);
                    let monitor = self.monitor_containing(x as f32, y as f32);
                    self.hovering = true;
                    self.pinned = true;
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
                if let Some(tray) = &self.tray {
                    // Redraws the menu so the checkmark follows.
                    tray.update(|_| {});
                }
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
                if !self.popover_is_open() {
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

        // Hovering the clock hands a pinned card back to the hover rules.
        if self.pinned {
            if !over_clock {
                return;
            }
            self.pinned = false;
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
                let Some(rendered) = &self.rendered else {
                    return;
                };
                let mut link = None;
                for (i, l) in rendered.links.iter().enumerate() {
                    if l.rect.contains(x, y) {
                        link = Some(i);
                        break;
                    }
                }
                let about = rendered.about_rect.is_some_and(|r| r.contains(x, y));
                if link != self.hover_link || about != self.hover_about {
                    self.hover_link = link;
                    self.hover_about = about;
                    self.update_popover();
                }
                if let Some(window) = &self.window {
                    window.set_cursor(if link.is_some() || about {
                        CursorIcon::Pointer
                    } else {
                        CursorIcon::Default
                    });
                }
            }
            Mode::About => {
                let Some(rendered) = &self.rendered else {
                    return;
                };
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
                    window.set_cursor(if target != AboutTarget::None {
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
                let Some(rendered) = &self.rendered else {
                    return;
                };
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
                let Some(rendered) = &self.rendered else {
                    return;
                };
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

fn window_id(window: &Window) -> Option<u32> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok(),
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        _ => None,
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
            // WM_CLASS, so GNOME matches the window to segah.desktop.
            .with_name("segah", "segah")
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

        let presenter = match window_id(&window).map(Presenter::new) {
            Some(Ok(presenter)) => presenter,
            Some(Err(err)) => {
                eprintln!("segah: could not set up drawing: {err}");
                target.exit();
                return;
            }
            None => {
                eprintln!("segah: the window is not an X11 window");
                target.exit();
                return;
            }
        };
        self.presenter = Some(presenter);

        self.text = Some(TextSys::new());

        // X11 helpers: hover source + a plain connection for the focus hint.
        self.hover = HoverSource::connect();
        if self.hover.is_some() {
            self.placement = self
                .hover
                .as_ref()
                .and_then(|h| h.placements().first().cloned());
        }

        // Tray icon: messages are bridged onto the event loop.
        let proxy = self.proxy.clone();
        if std::env::var_os("SEGAH_NO_TRAY").is_none() {
            let (tx, rx) = std::sync::mpsc::channel::<TrayMsg>();
            self.tray = Some(crate::tray::spawn(tx, Arc::clone(&self.autostart_flag)));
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
                for mut stream in listener.incoming().flatten() {
                    use std::io::{BufRead, BufReader, Read};
                    let mut line = String::new();
                    // A silent or endless client must not stall the others.
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                    let mut reader = BufReader::new((&mut stream).take(64));
                    if reader.read_line(&mut line).is_ok() {
                        let _ = proxy3.send_event(UserEvent::Remote(line.trim().to_string()));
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
        target.set_control_flow(ControlFlow::WaitUntil(Instant::now() + POLL_INTERVAL));
    }

    fn user_event(&mut self, target: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Tray(msg) => self.handle_tray(msg, target),
            UserEvent::Remote(cmd) => self.handle_remote(&cmd, target),
        }
    }

    fn window_event(&mut self, _target: &ActiveEventLoop, window_id: WindowId, event: WindowEvent) {
        let is_ours = self.window.as_ref().is_some_and(|w| w.id() == window_id);
        if !is_ours {
            return;
        }
        match event {
            WindowEvent::RedrawRequested => self.present(),
            WindowEvent::Resized(_) => self.request_redraw(),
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
            WindowEvent::Focused(true) => self.focused = true,
            WindowEvent::Focused(false) if self.focused => {
                self.focused = false;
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
        if self.copied && self.copied_until.is_some_and(|t| now >= t) {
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
        if self.mode != Mode::Hidden || self.calendar.is_pending() {
            consider(now + ACTIVE_INTERVAL);
        }
        consider(now + IDLE_INTERVAL);
        if let Some(t) = next {
            target.set_control_flow(ControlFlow::WaitUntil(t));
        }
    }

    fn exiting(&mut self, _target: &ActiveEventLoop) {
        self.calendar.stop();
    }
}
