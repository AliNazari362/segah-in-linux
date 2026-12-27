//! The fade/slide entrance and exit every card shares, ported from the
//! original `src/graphics/card_motion.cpp`: a cubic ease-out drives both the
//! opacity and the vertical offset. The owning window supplies the frame
//! timing (winit redraw requests); this type only computes values.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Hidden,
    Showing,
    Shown,
    Hiding,
}

pub struct CardMotion {
    phase: Phase,
    started: Option<Instant>,
    hide_start_alpha: f32,
    slide_distance: f32,
    /// Sign applied to the slide offset: +1 slides downward, -1 upward,
    /// matching whether the card sits above or below its anchor.
    direction: f32,
    show_duration: Duration,
    hide_duration: Duration,
    alpha: f32,
    offset: f32,
}

impl Default for CardMotion {
    fn default() -> Self {
        Self {
            phase: Phase::Hidden,
            started: None,
            hide_start_alpha: 1.0,
            slide_distance: 6.0,
            direction: 1.0,
            show_duration: Duration::from_millis(125),
            hide_duration: Duration::from_millis(85),
            alpha: 0.0,
            offset: 0.0,
        }
    }
}

impl CardMotion {
    pub fn begin_show(&mut self, slide_distance: f32, direction: f32, duration: Duration) {
        self.phase = Phase::Showing;
        self.started = Some(Instant::now());
        self.slide_distance = slide_distance;
        self.direction = direction;
        self.show_duration = duration;
        self.alpha = 0.0;
        self.offset = slide_distance;
    }

    pub fn begin_hide(&mut self, slide_distance: f32, direction: f32, duration: Duration) {
        self.hide_start_alpha = self.alpha;
        self.slide_distance = slide_distance;
        self.direction = direction;
        self.hide_duration = duration;
        self.phase = Phase::Hiding;
        self.started = Some(Instant::now());
    }

    /// Jumps straight to the fully-shown state (used when a card must
    /// appear without its entrance animation).
    pub fn mark_shown(&mut self) {
        self.phase = Phase::Shown;
        self.started = None;
        self.alpha = 1.0;
        self.offset = 0.0;
    }

    pub fn hide_now(&mut self) {
        self.phase = Phase::Hidden;
        self.started = None;
        self.alpha = 0.0;
        self.offset = 0.0;
    }

    pub fn is_visible(&self) -> bool {
        self.phase != Phase::Hidden
    }

    pub fn is_animating(&self) -> bool {
        matches!(self.phase, Phase::Showing | Phase::Hiding)
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn alpha(&self) -> f32 {
        self.alpha
    }

    /// Signed vertical offset in device pixels (direction already applied).
    pub fn offset(&self) -> f32 {
        self.direction * self.offset
    }

    /// Advances the transition by the elapsed wall-clock time. Returns true
    /// on the tick that finishes it.
    pub fn tick(&mut self) -> bool {
        if !self.is_animating() {
            return false;
        }
        let Some(started) = self.started else {
            return false;
        };
        let duration = match self.phase {
            Phase::Showing => self.show_duration,
            _ => self.hide_duration,
        };
        let elapsed = started.elapsed();
        let t = (elapsed.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);

        if self.phase == Phase::Showing {
            self.alpha = eased as f32;
            self.offset = ((1.0 - eased) * self.slide_distance as f64) as f32;
        } else {
            self.alpha = (self.hide_start_alpha as f64 * (1.0 - eased)) as f32;
            self.offset = (eased * self.slide_distance as f64 * 0.6) as f32;
        }

        if t >= 1.0 {
            self.phase = match self.phase {
                Phase::Showing => Phase::Shown,
                _ => Phase::Hidden,
            };
            if self.phase == Phase::Shown {
                self.alpha = 1.0;
                self.offset = 0.0;
            } else {
                self.alpha = 0.0;
                self.offset = 0.0;
            }
            self.started = None;
            true
        } else {
            false
        }
    }

    /// When the next animation frame is due, for scheduling redraws.
    pub fn next_frame_at(&self) -> Option<Instant> {
        if self.is_animating() {
            Some(Instant::now() + Duration::from_millis(16))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_finishes_after_duration() {
        let mut m = CardMotion::default();
        assert!(!m.is_visible());
        m.begin_show(6.0, 1.0, Duration::from_millis(5));
        assert!(m.is_visible() && m.is_animating());
        assert_eq!(m.alpha(), 0.0);
        std::thread::sleep(Duration::from_millis(8));
        assert!(m.tick());
        assert_eq!(m.phase(), Phase::Shown);
        assert_eq!(m.alpha(), 1.0);
        assert_eq!(m.offset(), 0.0);
    }

    #[test]
    fn hide_then_hidden() {
        let mut m = CardMotion::default();
        m.begin_show(6.0, -1.0, Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(3));
        assert!(m.tick());
        m.begin_hide(6.0, -1.0, Duration::from_millis(5));
        assert_eq!(m.phase(), Phase::Hiding);
        std::thread::sleep(Duration::from_millis(8));
        assert!(m.tick());
        assert_eq!(m.phase(), Phase::Hidden);
        assert!(!m.is_visible());
    }
}
