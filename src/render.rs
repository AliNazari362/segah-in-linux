//! Drawing of the two cards (date popover and About), ported measurements-
//! first from the original Direct2D code in `src/ui/tooltip_window.cpp` and
//! `src/ui/about_window.cpp`.
//!
//! Everything is drawn in device pixels on a tiny-skia pixmap owned by the
//! window; coordinates here follow the original formulas with `s` the scale
//! factor (1.0 == 96 DPI), so at scale 1 the Linux card is pixel-identical
//! to the Windows one. Text shaping/layout is cosmic-text (HarfBuzz based),
//! using the same embedded Vazirmatn UI font as the Windows build.

use cosmic_text::{
    Attrs, Buffer, Color as TextColor, Family, FontSystem, LayoutGlyph, Metrics, Shaping,
    SwashCache, Wrap,
};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point,
    PremultipliedColorU8, Rect as SkRect, Shader, SpreadMode, Stroke, Transform,
};

use crate::calendar::{format_date, to_persian_digits};
use crate::content::PopoverContent;

// ---------------------------------------------------------------------------
// Colours (identical to the Windows build).
// ---------------------------------------------------------------------------

pub const BORDER: (u8, u8, u8) = (221, 211, 196);
pub const TEXT: (u8, u8, u8) = (37, 33, 28);
pub const OCCASION: (u8, u8, u8) = (63, 57, 49);
pub const HOLIDAY_RED: (u8, u8, u8) = (190, 43, 43);
pub const SEPARATOR: (u8, u8, u8) = (231, 223, 211);
pub const LINK_BROWN: (u8, u8, u8) = (150, 94, 42);
pub const DAY_NUMBER: (u8, u8, u8) = (168, 128, 80);
pub const GRADIENT_TOP: (u8, u8, u8) = (255, 253, 248);
pub const GRADIENT_BOTTOM: (u8, u8, u8) = (246, 240, 229);
pub const MUTED: (u8, u8, u8) = (122, 110, 93);
pub const CHIP_BG: (u8, u8, u8) = (255, 252, 246);
pub const CHIP_BORDER: (u8, u8, u8) = (236, 227, 213);
pub const CHECK_GREEN: (u8, u8, u8) = (45, 120, 78);

/// Vazirmatn's natural line height ((ascent 2100 + descent 1100) / 2048 em).
const NATURAL_LINE_FACTOR: f32 = 1.56;
/// The occasions used a proportional line spacing of 1.05 in DirectWrite,
/// i.e. 1.05x the font's natural line height.
const OCCASION_LINE_FACTOR: f32 = 1.05 * NATURAL_LINE_FACTOR;

const OFFLINE_NOTE: &str =
    "داده‌های time.ir دریافت نشده است؛ تاریخ‌ها تقریبی و با دقت کمتر محاسبه شده‌اند.";
const HOLIDAY_NOTE: &str = "امروز تعطیل است";
const ABOUT_ROW_TEXT: &str = "درباره سه‌گاه";

#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
    pub fn inflated(&self, by: f32) -> Rect {
        Rect::new(
            self.x - by,
            self.y - by,
            self.w + 2.0 * by,
            self.h + 2.0 * by,
        )
    }
}

#[derive(Clone, Debug)]
pub struct LinkHit {
    pub rect: Rect,
    pub url: String,
    pub text: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AboutTarget {
    None,
    Copy,
    TimeIr,
    Author,
}

/// One rendered card: the pixmap plus everything the window needs to place
/// it and to hit-test pointer events (all in device pixels, window-local).
pub struct RenderedCard {
    pub pixmap: Pixmap,
    pub window_size: (u32, u32),
    pub window_pos: (i32, i32),
    pub body: Rect,
    pub above: bool,
    pub links: Vec<LinkHit>,
    pub about_rect: Option<Rect>,
    pub copy_rect: Rect,
    pub timeir_rect: Rect,
    pub author_rect: Rect,
}

impl RenderedCard {
    fn blank(w: u32, h: u32) -> Self {
        Self {
            pixmap: Pixmap::new(w.max(1), h.max(1)).unwrap(),
            window_size: (w.max(1), h.max(1)),
            window_pos: (0, 0),
            body: Rect::new(0.0, 0.0, 0.0, 0.0),
            above: true,
            links: Vec::new(),
            about_rect: None,
            copy_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
            timeir_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
            author_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
        }
    }
}

// ---------------------------------------------------------------------------
// Text: measurement and drawing on top of cosmic-text.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
pub struct Measured {
    pub width: f32,
    pub height: f32,
    /// Y of the first line's baseline relative to the block top.
    pub first_baseline: f32,
}

pub struct TextSys {
    font_system: FontSystem,
    cache: SwashCache,
    family: String,
}

const EMBEDDED_FONT: &[u8] = include_bytes!("../resources/vazirmatn-ui-regular.ttf");

impl TextSys {
    pub fn new() -> Self {
        let mut font_system = FontSystem::new();
        font_system.db_mut().load_font_data(EMBEDDED_FONT.to_vec());
        Self {
            font_system,
            cache: SwashCache::new(),
            family: font_family_name(EMBEDDED_FONT),
        }
    }

    fn make_buffer(
        &mut self,
        text: &str,
        size: f32,
        line_factor: f32,
        wrap_width: Option<f32>,
        color: (u8, u8, u8),
    ) -> Buffer {
        let mut buffer = Buffer::new(
            &mut self.font_system,
            Metrics::new(size, size * line_factor),
        );
        let width = wrap_width.unwrap_or(4096.0);
        buffer.set_size(&mut self.font_system, Some(width), Some(4096.0));
        buffer.set_wrap(
            &mut self.font_system,
            if wrap_width.is_some() {
                Wrap::Word
            } else {
                Wrap::None
            },
        );
        let attrs = Attrs::new()
            .family(Family::Name(&self.family))
            .color(TextColor::rgb(color.0, color.1, color.2));
        buffer.set_text(&mut self.font_system, text, attrs, Shaping::Advanced);
        buffer
    }

    /// Measures `text` at `size` device px. With `wrap_width` the text wraps
    /// at that width and the returned width is the widest line.
    pub fn measure(
        &mut self,
        text: &str,
        size: f32,
        line_factor: f32,
        wrap_width: Option<f32>,
    ) -> Measured {
        if text.is_empty() {
            return Measured::default();
        }
        let buffer = self.make_buffer(text, size, line_factor, wrap_width, TEXT);
        let mut width = 0f32;
        let mut lines = 0u32;
        let mut first_baseline = size * 0.8;
        for run in buffer.layout_runs() {
            lines += 1;
            if lines == 1 {
                // LayoutRun::line_y is the y offset of the baseline.
                first_baseline = run.line_y;
            }
            width = width.max(run.line_w);
        }
        Measured {
            width,
            height: lines as f32 * size * line_factor,
            first_baseline,
        }
    }

    /// Draws a block of text with its left edge at `origin`. With
    /// `wrap_width = Some(w)` the text wraps at `w`, and `align_right` keeps
    /// every line flush with the right side of that box.
    ///
    /// The layout engine right-aligns right-to-left paragraphs inside the
    /// buffer width, so glyph positions are not relative to the text itself.
    /// Each line is therefore normalised by its leftmost glyph before it is
    /// painted; without this, Persian text lands outside the card.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_block(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        size: f32,
        line_factor: f32,
        color: (u8, u8, u8),
        origin: (f32, f32),
        wrap_width: Option<f32>,
        align_right: bool,
    ) -> Measured {
        if text.is_empty() {
            return Measured::default();
        }
        let buffer = self.make_buffer(text, size, line_factor, wrap_width, color);
        let text_color = TextColor::rgb(color.0, color.1, color.2);
        let mut measured = Measured::default();
        let mut lines = 0u32;
        for run in buffer.layout_runs() {
            if lines == 0 {
                measured.first_baseline = run.line_y;
            }
            lines += 1;
            let (left, width) = run_extent(run.glyphs);
            measured.width = measured.width.max(width);
            let target = match wrap_width {
                Some(box_width) if align_right => origin.0 + box_width - width,
                _ => origin.0,
            };
            let offset = (target - left, origin.1 + run.line_y);
            for glyph in run.glyphs {
                let physical = glyph.physical(offset, 1.0);
                self.cache.with_pixels(
                    &mut self.font_system,
                    physical.cache_key,
                    text_color,
                    |x, y, c| blend_pixel(pixmap, physical.x + x, physical.y + y, 1, 1, c),
                );
            }
        }
        measured.height = lines as f32 * size * line_factor;
        measured
    }

    /// Rectangle (relative to the block origin) covered by `needle` inside
    /// `text`, for hit-testing inline links. `None` if not found. Glyph
    /// positions come back line-relative, so for a right-aligned wrapped
    /// block the line's shift inside its box is added back.
    pub fn text_range_rect(
        &mut self,
        text: &str,
        needle: &str,
        size: f32,
        line_factor: f32,
        wrap_width: Option<f32>,
        align_right: bool,
    ) -> Option<Rect> {
        let byte_start = text.find(needle)?;
        let byte_end = byte_start + needle.len();
        let rtl = text
            .chars()
            .find(|c| c.is_alphabetic())
            .is_some_and(|c| ('\u{0590}'..='\u{08FF}').contains(&c));
        let buffer = self.make_buffer(text, size, line_factor, wrap_width, TEXT);
        let mut min_x = f32::MAX;
        let mut max_x = 0f32;
        let mut line_y = 0f32;
        for run in buffer.layout_runs() {
            let (left, width) = run_extent(run.glyphs);
            let shift = match wrap_width {
                Some(box_width) if align_right && rtl => (box_width - width).max(0.0),
                _ => 0.0,
            };
            for glyph in run.glyphs {
                if glyph.start >= byte_start && glyph.start < byte_end {
                    min_x = min_x.min(glyph.x - left + shift);
                    max_x = max_x.max(glyph.x + glyph.w - left + shift);
                    line_y = run.line_top;
                }
            }
        }
        if min_x == f32::MAX {
            return None;
        }
        Some(Rect::new(
            min_x,
            line_y,
            (max_x - min_x).max(1.0),
            size * line_factor,
        ))
    }
}

/// Leftmost position and total width of the glyphs on one laid-out line.
fn run_extent(glyphs: &[LayoutGlyph]) -> (f32, f32) {
    let left = glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
    let right = glyphs.iter().map(|g| g.x + g.w).fold(f32::MIN, f32::max);
    if left > right {
        (0.0, 0.0)
    } else {
        (left, right - left)
    }
}

fn blend_pixel(pixmap: &mut Pixmap, x: i32, y: i32, w: u32, h: u32, c: TextColor) {
    let alpha = c.a() as u32;
    if alpha == 0 {
        return;
    }
    let (sw, sh) = (pixmap.width(), pixmap.height());
    let inv = 255 - alpha;
    for dy in 0..h {
        for dx in 0..w {
            let px = x + dx as i32;
            let py = y + dy as i32;
            if px < 0 || py < 0 || px as u32 >= sw || py as u32 >= sh {
                continue;
            }
            let idx = py as usize * sw as usize + px as usize;
            let pixels = pixmap.pixels_mut();
            if idx >= pixels.len() {
                continue;
            }
            // `c` carries the text colour; its alpha is the glyph coverage.
            // Blend source-over in premultiplied space.
            let dst = pixels[idx];
            if let Some(out) = PremultipliedColorU8::from_rgba(
                ((c.r() as u32 * alpha) / 255 + dst.red() as u32 * inv / 255) as u8,
                ((c.g() as u32 * alpha) / 255 + dst.green() as u32 * inv / 255) as u8,
                ((c.b() as u32 * alpha) / 255 + dst.blue() as u32 * inv / 255) as u8,
                (alpha + dst.alpha() as u32 * inv / 255) as u8,
            ) {
                pixels[idx] = out;
            }
        }
    }
}

/// Extracts the font family name from a TTF/CFF font's `name` table
/// (preferring nameID 16, then 1), so the embedded font can be selected by
/// family without hardcoding whatever name the binary happens to carry.
fn font_family_name(data: &[u8]) -> String {
    fn u16be(data: &[u8], at: usize) -> Option<u16> {
        data.get(at..at + 2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
    }
    fn u32be(data: &[u8], at: usize) -> Option<u32> {
        data.get(at..at + 4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    let Some(num_tables) = u16be(data, 4) else {
        return "Vazirmatn UI".to_string();
    };
    let mut name_off = None;
    for i in 0..num_tables as usize {
        let rec = 12 + i * 16;
        if data.get(rec..rec + 4) == Some(b"name") {
            name_off = u32be(data, rec + 8).map(|v| v as usize);
            break;
        }
    }
    let Some(off) = name_off else {
        return "Vazirmatn UI".to_string();
    };
    let Some(count) = u16be(data, off + 2) else {
        return "Vazirmatn UI".to_string();
    };
    let Some(string_off) = u16be(data, off + 4).map(|v| off + v as usize) else {
        return "Vazirmatn UI".to_string();
    };
    let mut best: Option<(u8, String)> = None;
    for i in 0..count as usize {
        let rec = off + 6 + i * 12;
        let (Some(platform), Some(_enc), Some(lang), Some(name_id), Some(length), Some(storage)) = (
            u16be(data, rec),
            u16be(data, rec + 2),
            u16be(data, rec + 4),
            u16be(data, rec + 6),
            u16be(data, rec + 8),
            u16be(data, rec + 10),
        ) else {
            continue;
        };
        if name_id != 1 && name_id != 16 {
            continue;
        }
        let start = string_off + storage as usize;
        let Some(bytes) = data.get(start..start + length as usize) else {
            continue;
        };
        let text = if platform == 3 || platform == 0 {
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&units)
        } else {
            bytes.iter().map(|&b| b as char).collect()
        };
        if text.trim().is_empty() {
            continue;
        }
        // Preference: (3, *, 0x409, 16) > (3, *, *, 16) > (3,*,*,1) > any 16 > any 1.
        let score = match (platform, name_id, lang) {
            (3, 16, 0x409) => 0,
            (3, 16, _) => 1,
            (3, 1, _) => 2,
            (_, 16, _) => 3,
            _ => 4,
        };
        if best.as_ref().is_none_or(|(s, _)| score < *s) {
            best = Some((score, text));
        }
    }
    best.map(|(_, t)| t)
        .unwrap_or_else(|| "Vazirmatn UI".to_string())
}

// ---------------------------------------------------------------------------
// tiny-skia helpers.
// ---------------------------------------------------------------------------

fn solid_paint(color: (u8, u8, u8)) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.0, color.1, color.2, 255);
    paint.anti_alias = true;
    paint
}

fn card_gradient_paint(rect: Rect) -> Paint<'static> {
    let shader = LinearGradient::new(
        Point::from_xy(rect.x, rect.y),
        Point::from_xy(rect.x, rect.bottom()),
        vec![
            GradientStop::new(
                0.0,
                Color::from_rgba8(GRADIENT_TOP.0, GRADIENT_TOP.1, GRADIENT_TOP.2, 255),
            ),
            GradientStop::new(
                1.0,
                Color::from_rgba8(GRADIENT_BOTTOM.0, GRADIENT_BOTTOM.1, GRADIENT_BOTTOM.2, 255),
            ),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    )
    .unwrap_or_else(|| {
        Shader::SolidColor(Color::from_rgba8(
            GRADIENT_BOTTOM.0,
            GRADIENT_BOTTOM.1,
            GRADIENT_BOTTOM.2,
            255,
        ))
    });
    Paint {
        anti_alias: true,
        shader,
        ..Default::default()
    }
}

fn rounded_rect_path(rect: Rect, radius: f32) -> Option<Path> {
    let r = radius.min(rect.w / 2.0).min(rect.h / 2.0).max(0.0);
    let k = 0.552_284_8 * r;
    let (x0, y0) = (rect.x, rect.y);
    let (x1, y1) = (rect.right(), rect.bottom());
    let mut b = PathBuilder::new();
    b.move_to(x0 + r, y0);
    b.line_to(x1 - r, y0);
    b.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);
    b.line_to(x1, y1 - r);
    b.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    b.line_to(x0 + r, y1);
    b.cubic_to(x0 + r - k, y1, x0, y1 - r + k, x0, y1 - r);
    b.line_to(x0, y0 + r);
    b.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
    b.close();
    b.finish()
}

fn fill_path(pixmap: &mut Pixmap, path: &Path, paint: &Paint) {
    pixmap.fill_path(path, paint, FillRule::Winding, Transform::identity(), None);
}

fn stroke_path(pixmap: &mut Pixmap, path: &Path, paint: &Paint, width: f32) {
    let stroke = Stroke {
        width,
        ..Default::default()
    };
    pixmap.stroke_path(path, paint, &stroke, Transform::identity(), None);
}

fn fill_rect(pixmap: &mut Pixmap, rect: Rect, paint: &Paint) {
    if let Some(r) = SkRect::from_xywh(rect.x, rect.y, rect.w.max(0.0), rect.h.max(0.0)) {
        pixmap.fill_rect(r, paint, Transform::identity(), None);
    }
}

fn hline(pixmap: &mut Pixmap, x1: f32, x2: f32, y: f32, color: (u8, u8, u8)) {
    fill_rect(
        pixmap,
        Rect::new(x1, y, (x2 - x1).max(0.0), 1.0),
        &solid_paint(color),
    );
}

fn line(pixmap: &mut Pixmap, p1: (f32, f32), p2: (f32, f32), paint: &Paint, width: f32) {
    let mut b = PathBuilder::new();
    b.move_to(p1.0, p1.1);
    b.line_to(p2.0, p2.1);
    if let Some(path) = b.finish() {
        stroke_path(pixmap, &path, paint, width);
    }
}

fn disc(pixmap: &mut Pixmap, center: (f32, f32), radius: f32, paint: &Paint) {
    let mut b = PathBuilder::new();
    b.push_circle(center.0, center.1, radius);
    if let Some(path) = b.finish() {
        fill_path(pixmap, &path, paint);
    }
}

fn scaled(value: f32, s: f32, min: f32) -> f32 {
    (value * s).round().max(min)
}

// ---------------------------------------------------------------------------
// The date popover.
// ---------------------------------------------------------------------------

struct DateRow {
    date: String,
    month: String,
}

struct EventLayout {
    text: String,
    url: String,
    holiday: bool,
    height: f32,
    first_line_center: f32,
}

/// Renders the popover for `content`, anchored to the clock rectangle
/// (physical pixels) inside the monitor rectangle (physical pixels).
/// `scale` is the window scale factor. All measurements are the original's,
/// with the same DPI scaling.
pub fn render_popover(
    ts: &mut TextSys,
    content: &PopoverContent,
    clock: Rect,
    monitor: Rect,
    scale: f32,
    hovered_link: Option<usize>,
    hovered_about: bool,
) -> RenderedCard {
    let s = scale.max(0.5);
    let margin = scaled(12.0, s, 8.0);
    let padding = scaled(15.0, s, 11.0);
    let minimum_body_width = scaled(248.0, s, 220.0);
    let row_height = scaled(29.0, s, 21.0);
    let arrow_width = scaled(14.0, s, 10.0);
    let arrow_height = scaled(8.0, s, 6.0);
    let radius = scaled(15.0, s, 9.0);
    let gap = scaled(6.0, s, 4.0);
    let separator_gap = scaled(6.0, s, 4.0);
    let mut header_height = scaled(26.0, s, 19.0);
    let header_gap = scaled(7.0, s, 4.0);
    let holiday_height = scaled(21.0, s, 16.0);
    let holiday_gap = scaled(3.0, s, 2.0);
    let bullet_space = scaled(13.0, s, 9.0);
    let note_gap = scaled(7.0, s, 4.0);
    let event_gap = scaled(3.0, s, 2.0);
    let about_height = scaled(26.0, s, 20.0);
    let about_gap = scaled(14.0, s, 8.0);
    let about_top_gap = scaled(7.0, s, 4.0);
    let about_bottom_gap = scaled(12.0, s, 6.0);

    let mut rows: Vec<DateRow> = vec![
        DateRow {
            date: to_persian_digits(&format_date(&content.jalali)),
            month: content.jalali_month_name.clone(),
        },
        DateRow {
            date: to_persian_digits(&format_date(&content.gregorian)),
            month: content.gregorian_month_name.clone(),
        },
    ];
    if content.has_hijri {
        rows.push(DateRow {
            date: to_persian_digits(&format_date(&content.hijri)),
            month: content.hijri_month_name.clone(),
        });
    }

    let date_size = 16.0 * s;
    let month_size = 16.0 * s;
    let weekday_size = 18.0 * s;
    let occasion_size = 12.0 * s;
    let holiday_size = 12.5 * s;
    let about_size = 12.5 * s;
    let day_number_size = 54.0 * s;
    let note_size = 11.5 * s;

    // The header box is exactly as tall as the weekday line.
    if !content.weekday.is_empty() {
        let m = ts.measure(&content.weekday, weekday_size, NATURAL_LINE_FACTOR, None);
        if m.height > 0.0 {
            header_height = m.height.ceil();
        }
    }

    let events: Vec<&crate::service::Occasion> = content
        .occasions
        .iter()
        .filter(|o| !o.text.is_empty())
        .collect();
    let monitor_w = monitor.w;
    let maximum_body_width = (minimum_body_width.max(scaled(340.0, s, 1.0)))
        .min((monitor_w - margin * 4.0).max(minimum_body_width));
    let body_width = maximum_body_width;

    // Without today's answer from time.ir the dates come from the local
    // conversion, which is only approximate; the card says so above the
    // events instead of presenting the fallback as the site's data.
    let mut note_height = 0.0f32;
    if !content.from_api {
        let m = ts.measure(
            OFFLINE_NOTE,
            note_size,
            NATURAL_LINE_FACTOR,
            Some(body_width - padding * 2.0),
        );
        if m.height > 0.0 {
            note_height = (m.height + 1.0).ceil();
        }
    }

    let mut event_layouts: Vec<EventLayout> = Vec::new();
    let mut events_height = 0.0f32;
    for occasion in &events {
        let m = ts.measure(
            &occasion.text,
            occasion_size,
            OCCASION_LINE_FACTOR,
            Some(body_width - padding * 2.0 - bullet_space),
        );
        // A proportional baseline of 0 would let the first glyphs overlap
        // the separator above them; mirroring the original, the first line
        // centre sits a little above its baseline.
        let first_line_center = (m.first_baseline - 4.2 * s).max(4.0);
        let height = if m.height > 0.0 {
            (m.height + 1.0).ceil()
        } else {
            scaled(24.0, s, 20.0)
        };
        events_height += height;
        event_layouts.push(EventLayout {
            text: occasion.text.clone(),
            url: occasion.url.clone(),
            holiday: occasion.holiday,
            height,
            first_line_center,
        });
    }
    if event_layouts.len() > 1 {
        events_height += event_gap * (event_layouts.len() - 1) as f32;
    }

    let mut content_height = header_height + header_gap + rows.len() as f32 * row_height;
    if content.holiday {
        content_height += holiday_gap + holiday_height;
    }
    if note_height > 0.0 {
        content_height += note_gap + note_height;
    }
    if !event_layouts.is_empty() {
        // The events sit between the separator and the footer with the same
        // padding above and below them as the rest of the card.
        content_height += separator_gap + 1.0 + padding + events_height;
    }
    // The About row closes the card, with breathing room around it.
    content_height += about_gap + 1.0 + about_top_gap + about_height + about_bottom_gap;
    let mut body_height = padding + content_height;
    body_height = body_height.max(padding * 2.0 + row_height);

    let body_left = margin;
    let width = (body_width + margin * 2.0).round() as u32;
    let above_height = margin + body_height + arrow_height + margin;
    let above_target_y = clock.y - gap - (margin + body_height + arrow_height);
    let below_height = margin + arrow_height + body_height + margin;
    let mut above = true;
    if above_target_y < monitor.y + 2.0 {
        above = false;
    }
    if !above {
        let below_target_y = clock.bottom() + gap - margin;
        if below_target_y + below_height > monitor.bottom() - 2.0 {
            above = true;
        }
    }

    let clock_center = (clock.x + clock.right()) / 2.0;
    let minimum_x = monitor.x + 2.0;
    let maximum_x = (monitor.right() - width as f32 - 2.0).max(minimum_x);
    let target_x = (clock_center - width as f32 / 2.0).clamp(minimum_x, maximum_x);
    let (body_top, target_y) = if above {
        (margin, above_target_y.max(monitor.y + 2.0))
    } else {
        (margin + arrow_height, clock.bottom() + gap - margin)
    };
    let left_arrow_limit = body_left + radius + arrow_width / 2.0;
    let right_arrow_limit = body_left + body_width - radius - arrow_width / 2.0;
    let arrow_center = (clock_center - target_x).clamp(left_arrow_limit, right_arrow_limit);

    let window_height = (if above { above_height } else { below_height }).round() as u32;
    let mut card = RenderedCard::blank(width, window_height);
    card.window_pos = (target_x.round() as i32, target_y.round() as i32);
    card.window_size = (width, window_height);
    card.above = above;
    let body_rect = Rect::new(body_left, body_top, body_width, body_height);
    card.body = body_rect;

    let pixmap = &mut card.pixmap;
    let body_path = rounded_rect_path(body_rect, radius);
    if let Some(path) = &body_path {
        fill_path(pixmap, path, &card_gradient_paint(body_rect));
        stroke_path(pixmap, path, &solid_paint(BORDER), 1.0);
    }

    // Arrow: fill starts a pixel inside the body so it does not paint over
    // the border seam; the slanted edges continue the border line.
    let base_y = if above {
        body_rect.bottom() - 1.0
    } else {
        body_rect.y + 1.0
    };
    let tip_y = if above {
        body_rect.bottom() + arrow_height
    } else {
        body_rect.y - arrow_height
    };
    let arrow_color = if above { GRADIENT_BOTTOM } else { GRADIENT_TOP };
    {
        let mut b = PathBuilder::new();
        b.move_to(arrow_center - arrow_width / 2.0, base_y);
        b.line_to(arrow_center + arrow_width / 2.0, base_y);
        b.line_to(arrow_center, tip_y);
        b.close();
        if let Some(path) = b.finish() {
            fill_path(pixmap, &path, &solid_paint(arrow_color));
        }
        let border = solid_paint(BORDER);
        line(
            pixmap,
            (arrow_center - arrow_width / 2.0, base_y),
            (arrow_center, tip_y),
            &border,
            1.0,
        );
        line(
            pixmap,
            (arrow_center + arrow_width / 2.0, base_y),
            (arrow_center, tip_y),
            &border,
            1.0,
        );
    }

    let right = body_left + body_width - padding;
    let left = body_left + padding;

    // The day number lives in the free column on the left, so the weekday
    // and the date rows start where that column ends. The column is measured
    // from the number itself: a one-digit day takes a narrower column.
    let day_text = to_persian_digits(&content.jalali.day.to_string());
    let day_measured = ts.measure(&day_text, day_number_size, NATURAL_LINE_FACTOR, None);
    let day_text_width = if day_measured.width > 0.0 {
        day_measured.width.ceil()
    } else {
        24.0 * s
    };
    let day_text_height = day_measured.height.ceil();
    let day_column_gap = (6.0 * s).max(3.0);
    let day_column_width = day_text_width + day_column_gap;
    let content_left = left + day_column_width;
    let date_column_width = 90.0 * s;
    let column_gap = 8.0 * s;
    let month_column_width =
        (body_width - padding * 2.0 - day_column_width - date_column_width - column_gap).max(1.0);
    let date_left = right - date_column_width;
    let month_right = date_left - column_gap;
    let _month_left = month_right - month_column_width;

    let block_top = body_top + padding;
    let mut row_top = block_top;

    // Pre-measure the right-aligned single-line texts.
    let weekday_width = if content.weekday.is_empty() {
        0.0
    } else {
        ts.measure(&content.weekday, weekday_size, NATURAL_LINE_FACTOR, None)
            .width
    };
    let date_widths: Vec<f32> = rows
        .iter()
        .map(|r| {
            ts.measure(&r.date, date_size, NATURAL_LINE_FACTOR, None)
                .width
        })
        .collect();
    let month_widths: Vec<f32> = rows
        .iter()
        .map(|r| {
            ts.measure(&r.month, month_size, NATURAL_LINE_FACTOR, None)
                .width
        })
        .collect();

    if !content.weekday.is_empty() {
        let color = if content.holiday { HOLIDAY_RED } else { TEXT };
        ts.draw_block(
            pixmap,
            &content.weekday,
            weekday_size,
            NATURAL_LINE_FACTOR,
            color,
            (right - weekday_width, row_top),
            None,
            true,
        );
    }
    row_top += header_height;
    if content.holiday {
        row_top += holiday_gap;
        let m = ts.measure(HOLIDAY_NOTE, holiday_size, NATURAL_LINE_FACTOR, None);
        ts.draw_block(
            pixmap,
            HOLIDAY_NOTE,
            holiday_size,
            NATURAL_LINE_FACTOR,
            HOLIDAY_RED,
            (right - m.width, row_top),
            None,
            true,
        );
        row_top += holiday_height;
    }
    row_top += header_gap;
    for (i, row) in rows.iter().enumerate() {
        ts.draw_block(
            pixmap,
            &row.date,
            date_size,
            NATURAL_LINE_FACTOR,
            TEXT,
            (right - date_widths[i], row_top),
            None,
            true,
        );
        ts.draw_block(
            pixmap,
            &row.month,
            month_size,
            NATURAL_LINE_FACTOR,
            TEXT,
            (month_right - month_widths[i], row_top),
            None,
            true,
        );
        row_top += row_height;
    }

    // The offline warning closes the date block, right under the last row.
    if note_height > 0.0 {
        row_top += note_gap;
        ts.draw_block(
            pixmap,
            OFFLINE_NOTE,
            note_size,
            NATURAL_LINE_FACTOR,
            LINK_BROWN,
            (left, row_top),
            Some(body_width - padding * 2.0),
            true,
        );
        row_top += note_height;
    }

    // The day number is centred in the free band on the left: from the card
    // padding to the leftmost glyph of the header and date rows.
    let mut text_left_edge = right;
    if weekday_width > 0.0 {
        text_left_edge = text_left_edge.min(right - weekday_width);
    }
    for i in 0..rows.len() {
        if date_widths[i] > 0.0 {
            text_left_edge = text_left_edge.min(right - date_widths[i]);
        }
        if month_widths[i] > 0.0 {
            text_left_edge = text_left_edge.min(month_right - month_widths[i]);
        }
    }
    text_left_edge = text_left_edge.max(content_left);
    let day_band_width = day_text_width.max(text_left_edge - day_column_gap - left);
    {
        let color = if content.holiday {
            HOLIDAY_RED
        } else {
            DAY_NUMBER
        };
        let day_top = block_top + ((row_top - block_top - day_text_height) * 0.5).max(0.0);
        let day_x = left + (day_band_width - day_text_width) / 2.0;
        ts.draw_block(
            pixmap,
            &day_text,
            day_number_size,
            NATURAL_LINE_FACTOR,
            color,
            (day_x, day_top),
            None,
            false,
        );
    }

    // Events, each with its bullet; every event is clickable.
    let mut links: Vec<LinkHit> = Vec::new();
    if !event_layouts.is_empty() {
        row_top += separator_gap;
        hline(pixmap, left, right, row_top, SEPARATOR);
        row_top += 1.0 + padding;
        for (index, event) in event_layouts.iter().enumerate() {
            let hovered = hovered_link == Some(index);
            let color = if event.holiday || hovered {
                HOLIDAY_RED
            } else {
                OCCASION
            };
            ts.draw_block(
                pixmap,
                &event.text,
                occasion_size,
                OCCASION_LINE_FACTOR,
                color,
                (left, row_top),
                Some(body_width - padding * 2.0 - bullet_space),
                true,
            );
            let bullet_radius = (1.9 * s).max(1.5);
            let bullet_x = right - bullet_radius - 2.0 * s;
            disc(
                pixmap,
                (bullet_x, row_top + event.first_line_center),
                bullet_radius,
                &solid_paint(color),
            );
            links.push(LinkHit {
                rect: Rect::new(left, row_top, right - left, event.height),
                url: event.url.clone(),
                text: event.text.clone(),
            });
            row_top += event.height + event_gap;
        }
    }
    card.links = links;

    // The About row closes the card.
    row_top += about_gap;
    hline(pixmap, left, right, row_top, SEPARATOR);
    row_top += 1.0 + about_top_gap;
    let about_w = ts
        .measure(ABOUT_ROW_TEXT, about_size, NATURAL_LINE_FACTOR, None)
        .width;
    card.about_rect = Some(Rect::new(
        right - (about_w + 2.0).max(1.0),
        row_top,
        (about_w + 2.0).max(1.0),
        about_height,
    ));
    ts.draw_block(
        pixmap,
        ABOUT_ROW_TEXT,
        about_size,
        NATURAL_LINE_FACTOR,
        if hovered_about {
            HOLIDAY_RED
        } else {
            LINK_BROWN
        },
        (right - about_w, row_top),
        None,
        true,
    );

    card
}

// ---------------------------------------------------------------------------
// The About card.
// ---------------------------------------------------------------------------

const ABOUT_TITLE: &str = "درباره سه‌گاه";
const ABOUT_SUBTITLE: &str = "تاریخ خورشیدی، قمری، میلادی به همراه مناسبت‌ها و تعطیلات";
const THANKS_HEADING: &str = "با سپاس از:";
const THANKS_FONT: &str = "زنده یاد صابر راستی کردار برای فونت زیبای وزیرمتن";
const THANKS_CALENDAR: &str = "سایت time.ir برای ارائه خدمات تقویم و زمان";
const SUPPORT_TITLE: &str = "حمایت از سه‌گاه";
const SUPPORT_BODY: &str = "اگر مایل بودید می‌توانید از این پروژه با شماره کارت زیر حمایت کنید:";
const CARD_DISPLAY: &str = "۶۲۱۹ ۸۶۱۹ ۱۴۴۳ ۲۲۷۲";
pub const CARD_NUMBER: &str = "6219861914432272";
const TIMEIR_LABEL: &str = "time.ir";
pub const TIMEIR_URL: &str = "https://www.time.ir";
const HEART_LINE: &str = "ساخته شده با عشق";
const AUTHOR_LINE: &str = "سیدایوب کوکبی";
pub const AUTHOR_URL: &str = "https://x.com/ayub_kokabi";

fn heart_path(cx: f32, cy: f32, size: f32) -> Option<Path> {
    let half = size * 0.5;
    let mut b = PathBuilder::new();
    b.move_to(cx, cy + half * 0.95);
    b.line_to(cx - half, cy - half * 0.12);
    b.line_to(cx + half, cy - half * 0.12);
    b.close();
    b.finish()
}

/// Renders the About card anchored above `anchor` (the clock rectangle)
/// inside `monitor`, exactly as the Windows build lays it out.
pub fn render_about(
    ts: &mut TextSys,
    anchor: Rect,
    monitor: Rect,
    scale: f32,
    hovered: AboutTarget,
    copied: bool,
) -> RenderedCard {
    let s = scale.max(0.5);
    let margin = scaled(10.0, s, 6.0);
    let extra_bottom = scaled(14.0, s, 6.0);
    let padding = scaled(22.0, s, 16.0);
    let vertical_padding = scaled(34.0, s, 20.0);
    let body_width = scaled(376.0, s, 310.0);
    let content_width = body_width - padding * 2.0;
    let radius = scaled(16.0, s, 10.0);

    let title_size = 19.0 * s;
    let subtitle_size = 12.0 * s;
    let heading_size = 13.5 * s;
    let body_size = 12.0 * s;
    let card_size = 17.0 * s;
    let footer_size = 11.5 * s;

    let card_pad = (13.0 * s).round();
    let chip_height = (42.0 * s).round();
    let copy_size = (30.0 * s).round();
    let inner_width = content_width - card_pad * 2.0;

    let measure = |ts: &mut TextSys, text: &str, size: f32, wrap: Option<f32>| -> f32 {
        let m = ts.measure(text, size, NATURAL_LINE_FACTOR, wrap);
        (m.height + 0.5).ceil()
    };

    let title_h = measure(ts, ABOUT_TITLE, title_size, Some(content_width));
    let subtitle_h = measure(ts, ABOUT_SUBTITLE, subtitle_size, Some(content_width));
    let thanks_heading_h = measure(ts, THANKS_HEADING, heading_size, Some(content_width));
    let thanks_font_h = measure(ts, THANKS_FONT, body_size, Some(content_width));
    let thanks_calendar_h = measure(ts, THANKS_CALENDAR, body_size, Some(content_width));
    let support_title_h = measure(ts, SUPPORT_TITLE, heading_size, Some(inner_width));
    let support_body_h = measure(ts, SUPPORT_BODY, body_size, Some(inner_width));
    let heart_h = measure(ts, HEART_LINE, footer_size, Some(content_width));
    let author_h = measure(ts, AUTHOR_LINE, footer_size, Some(content_width));

    let card_height =
        card_pad * 2.0 + support_title_h + 3.0 * s + support_body_h + 9.0 * s + chip_height;

    let mut content_height = title_h + 4.0 * s + subtitle_h;
    content_height += 16.0 * s + 1.0 + 16.0 * s;
    content_height += thanks_heading_h + 4.0 * s + thanks_font_h + 4.0 * s + thanks_calendar_h;
    content_height += 16.0 * s + 1.0 + 16.0 * s;
    content_height += card_height;
    content_height += 16.0 * s;
    content_height += heart_h + 2.0 * s + author_h;
    let body_height = (content_height + vertical_padding * 2.0).round();

    let body_left = margin;
    let body_top = margin;
    let body_rect = Rect::new(body_left, body_top, body_width, body_height);

    let window_width = (body_width + margin * 2.0).round() as u32;
    let window_height = (body_height + margin + extra_bottom).round() as u32;
    let gap = scaled(10.0, s, 6.0);
    let anchor_center = (anchor.x + anchor.right()) / 2.0;
    let minimum_x = monitor.x + 4.0;
    let maximum_x = (monitor.right() - window_width as f32 - 4.0).max(minimum_x);
    let window_x = (anchor_center - window_width as f32 / 2.0).clamp(minimum_x, maximum_x);
    let mut window_y = anchor.y - gap - body_height - margin;
    window_y = window_y.max(monitor.y + 4.0);
    if window_y + window_height as f32 > monitor.bottom() - 4.0 {
        window_y = (monitor.bottom() - 4.0 - window_height as f32).max(monitor.y + 4.0);
    }

    let mut card = RenderedCard::blank(window_width, window_height);
    card.window_pos = (window_x.round() as i32, window_y.round() as i32);
    card.window_size = (window_width, window_height);
    card.above = true;
    card.body = body_rect;

    let pixmap = &mut card.pixmap;
    if let Some(path) = rounded_rect_path(body_rect, radius) {
        fill_path(pixmap, &path, &card_gradient_paint(body_rect));
        stroke_path(pixmap, &path, &solid_paint(BORDER), 1.0);
    }

    let left = body_left + padding;
    let right = body_left + body_width - padding;
    let mut y = body_top + vertical_padding;

    ts.draw_block(
        pixmap,
        ABOUT_TITLE,
        title_size,
        NATURAL_LINE_FACTOR,
        TEXT,
        (left, y),
        Some(content_width),
        true,
    );
    y += title_h + 4.0 * s;
    ts.draw_block(
        pixmap,
        ABOUT_SUBTITLE,
        subtitle_size,
        NATURAL_LINE_FACTOR,
        MUTED,
        (left, y),
        Some(content_width),
        true,
    );
    y += subtitle_h + 16.0 * s;
    hline(pixmap, left, right, y, SEPARATOR);
    y += 1.0 + 16.0 * s;

    ts.draw_block(
        pixmap,
        THANKS_HEADING,
        heading_size,
        NATURAL_LINE_FACTOR,
        TEXT,
        (left, y),
        Some(content_width),
        true,
    );
    y += thanks_heading_h + 4.0 * s;
    ts.draw_block(
        pixmap,
        THANKS_FONT,
        body_size,
        NATURAL_LINE_FACTOR,
        MUTED,
        (left, y),
        Some(content_width),
        true,
    );
    y += thanks_font_h + 4.0 * s;

    // The "time.ir" word inside the thanks line is its own link.
    let timeir_color = if hovered == AboutTarget::TimeIr {
        HOLIDAY_RED
    } else {
        LINK_BROWN
    };
    if let Some(rel) = ts.text_range_rect(
        THANKS_CALENDAR,
        TIMEIR_LABEL,
        body_size,
        NATURAL_LINE_FACTOR,
        Some(content_width),
        true,
    ) {
        card.timeir_rect = Rect::new(left + rel.x, y + rel.y, rel.w, rel.h);
        ts.draw_block(
            pixmap,
            THANKS_CALENDAR,
            body_size,
            NATURAL_LINE_FACTOR,
            MUTED,
            (left, y),
            Some(content_width),
            true,
        );
        ts.draw_block(
            pixmap,
            TIMEIR_LABEL,
            body_size,
            NATURAL_LINE_FACTOR,
            timeir_color,
            (left + rel.x, y + rel.y),
            None,
            false,
        );
    } else {
        ts.draw_block(
            pixmap,
            THANKS_CALENDAR,
            body_size,
            NATURAL_LINE_FACTOR,
            MUTED,
            (left, y),
            Some(content_width),
            true,
        );
    }
    y += thanks_calendar_h + 16.0 * s;
    hline(pixmap, left, right, y, SEPARATOR);
    y += 1.0 + 16.0 * s;

    // Support card.
    let support_rect = Rect::new(left, y, content_width, card_height);
    if let Some(path) = rounded_rect_path(support_rect, (12.0 * s).round()) {
        fill_path(pixmap, &path, &solid_paint(CHIP_BG));
        stroke_path(pixmap, &path, &solid_paint(CHIP_BORDER), 1.0);
    }
    let mut card_y = y + card_pad;
    ts.draw_block(
        pixmap,
        SUPPORT_TITLE,
        heading_size,
        NATURAL_LINE_FACTOR,
        TEXT,
        (left + card_pad, card_y),
        Some(inner_width),
        true,
    );
    card_y += support_title_h + 3.0 * s;
    ts.draw_block(
        pixmap,
        SUPPORT_BODY,
        body_size,
        NATURAL_LINE_FACTOR,
        MUTED,
        (left + card_pad, card_y),
        Some(inner_width),
        true,
    );
    card_y += support_body_h + 9.0 * s;

    let chip_left = left + card_pad;
    let chip_right = right - card_pad;
    let chip_rect = Rect::new(chip_left, card_y, chip_right - chip_left, chip_height);
    if let Some(path) = rounded_rect_path(chip_rect, (9.0 * s).round()) {
        // The chip is filled with the card gradient, like the original.
        fill_path(pixmap, &path, &card_gradient_paint(body_rect));
        stroke_path(pixmap, &path, &solid_paint(CHIP_BORDER), 1.0);
    }

    // The number reads left-to-right in Persian digits; the copy button sits
    // on the right of the chip.
    let copy_right = chip_right - 8.0 * s;
    let copy_left = copy_right - copy_size;
    let copy_top = card_y + (chip_height - copy_size) / 2.0;
    card.copy_rect = Rect::new(copy_left, copy_top, copy_size, copy_size);

    let number_left = chip_left + 12.0 * s;
    let number_m = ts.measure(CARD_DISPLAY, card_size, NATURAL_LINE_FACTOR, None);
    ts.draw_block(
        pixmap,
        CARD_DISPLAY,
        card_size,
        NATURAL_LINE_FACTOR,
        TEXT,
        (number_left, card_y + (chip_height - number_m.height) / 2.0),
        None,
        false,
    );

    let copy_center = (copy_left + copy_size / 2.0, copy_top + copy_size / 2.0);
    if copied {
        let check = 4.5 * s;
        let paint = solid_paint(CHECK_GREEN);
        line(
            pixmap,
            (copy_center.0 - check, copy_center.1),
            (copy_center.0 - check * 0.2, copy_center.1 + check * 0.8),
            &paint,
            2.0 * s,
        );
        line(
            pixmap,
            (copy_center.0 - check * 0.2, copy_center.1 + check * 0.8),
            (copy_center.0 + check, copy_center.1 - check * 0.7),
            &paint,
            2.0 * s,
        );
    } else {
        let icon_color = if hovered == AboutTarget::Copy {
            HOLIDAY_RED
        } else {
            MUTED
        };
        let icon = 5.0 * s;
        let back = Rect::new(
            copy_center.0 - icon,
            copy_center.1 - icon,
            icon + icon * 0.55,
            icon + icon * 0.55,
        );
        let front = Rect::new(
            copy_center.0 - icon * 0.55,
            copy_center.1 - icon * 0.55,
            icon + icon * 0.55,
            icon + icon * 0.55,
        );
        let paint = solid_paint(icon_color);
        if let Some(path) = rounded_rect_path(back, 2.0 * s) {
            stroke_path(pixmap, &path, &paint, 1.4 * s);
        }
        if let Some(path) = rounded_rect_path(front, 2.0 * s) {
            fill_path(pixmap, &path, &card_gradient_paint(body_rect));
            stroke_path(pixmap, &path, &paint, 1.4 * s);
        }
    }

    y += card_height + 16.0 * s;

    // "Made with love" with a small heart to its left, centred as a pair.
    let heart_m = ts.measure(HEART_LINE, footer_size, NATURAL_LINE_FACTOR, None);
    let heart_size = 11.0 * s;
    let heart_line_x = left + (content_width - heart_m.width) / 2.0;
    ts.draw_block(
        pixmap,
        HEART_LINE,
        footer_size,
        NATURAL_LINE_FACTOR,
        MUTED,
        (heart_line_x, y),
        None,
        false,
    );
    if heart_m.width > 0.0 {
        let heart_cx =
            (left + right) / 2.0 - heart_m.width / 2.0 - 5.0 * s - heart_size + heart_size / 2.0;
        let heart_cy = y + heart_h / 2.0;
        let paint = solid_paint(HOLIDAY_RED);
        if let Some(path) = heart_path(heart_cx, heart_cy, heart_size) {
            fill_path(pixmap, &path, &paint);
        }
        let half = heart_size * 0.5;
        let lobe = half * 0.53;
        disc(
            pixmap,
            (heart_cx - half * 0.47, heart_cy - half * 0.38),
            lobe,
            &paint,
        );
        disc(
            pixmap,
            (heart_cx + half * 0.47, heart_cy - half * 0.38),
            lobe,
            &paint,
        );
    }
    y += heart_h + 2.0 * s;

    // The author line is centred, with the author's name as a link.
    let author_color = if hovered == AboutTarget::Author {
        HOLIDAY_RED
    } else {
        LINK_BROWN
    };
    let author = ts.measure(AUTHOR_LINE, footer_size, NATURAL_LINE_FACTOR, None);
    let author_x = left + (content_width - author.width) / 2.0;
    card.author_rect = Rect::new(author_x, y, author.width, author.height);
    ts.draw_block(
        pixmap,
        AUTHOR_LINE,
        footer_size,
        NATURAL_LINE_FACTOR,
        author_color,
        (author_x, y),
        None,
        false,
    );

    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::Date;
    use crate::content::make_local_popover_content_for;

    #[test]
    fn popover_renders_with_transparent_corners() {
        let mut ts = TextSys::new();
        let content = make_local_popover_content_for(Date::new(2026, 11, 27));
        let clock = Rect::new(1200.0, 1040.0, 80.0, 36.0);
        let monitor = Rect::new(0.0, 0.0, 1280.0, 1080.0);
        let card = render_popover(&mut ts, &content, clock, monitor, 1.0, None, false);
        assert!(card.window_size.0 >= 340);
        assert!(card.window_size.1 > 100);
        // Corner outside the rounded card is transparent; centre is opaque.
        assert_eq!(card.pixmap.pixels()[0].alpha(), 0);
        let cx = (card.window_size.0 / 2) as usize;
        let cy = (card.window_size.1 / 2) as usize;
        let centre = cy * card.window_size.0 as usize + cx;
        assert!(card.pixmap.pixels()[centre].alpha() > 200);
        assert!(card.about_rect.is_some());
    }

    #[test]
    fn about_renders() {
        let mut ts = TextSys::new();
        let anchor = Rect::new(1200.0, 1040.0, 80.0, 36.0);
        let monitor = Rect::new(0.0, 0.0, 1280.0, 1080.0);
        let card = render_about(&mut ts, anchor, monitor, 1.0, AboutTarget::None, false);
        assert!(card.window_size.0 > 300);
        assert!(card.window_size.1 > 200);
        assert!(card.copy_rect.w > 0.0);
    }

    /// Bounding box of every painted pixel, as (min_x, max_x, count).
    fn ink(pixmap: &Pixmap) -> (u32, u32, usize) {
        let width = pixmap.width();
        pixmap
            .pixels()
            .iter()
            .enumerate()
            .filter(|(_, p)| p.alpha() > 0)
            .fold((u32::MAX, 0, 0), |(lo, hi, n), (i, _)| {
                let x = i as u32 % width;
                (lo.min(x), hi.max(x), n + 1)
            })
    }

    #[test]
    fn persian_text_is_painted_where_requested() {
        let mut ts = TextSys::new();
        for wrap in [None, Some(200.0)] {
            let mut pixmap = Pixmap::new(300, 120).unwrap();
            let m = ts.draw_block(
                &mut pixmap,
                "امروز تعطیل است",
                16.0,
                NATURAL_LINE_FACTOR,
                TEXT,
                (50.0, 10.0),
                wrap,
                true,
            );
            let (min_x, max_x, count) = ink(&pixmap);
            assert!(count > 100, "nothing painted for wrap={wrap:?}");
            let right = wrap.map_or(50.0 + m.width, |w| 50.0 + w);
            assert!(min_x >= 48, "starts left of its box: {min_x}");
            assert!(
                max_x as f32 <= right + 2.0,
                "ends right of its box: {max_x}"
            );
        }
    }

    #[test]
    fn inline_link_rect_stays_inside_its_box() {
        let mut ts = TextSys::new();
        let rect = ts
            .text_range_rect(THANKS_CALENDAR, "time.ir", 12.0, 1.6, Some(300.0), true)
            .expect("link found");
        assert!(rect.x >= 0.0 && rect.right() <= 301.0, "{rect:?}");
    }

    #[test]
    fn family_name_found() {
        assert_eq!(font_family_name(EMBEDDED_FONT), "Vazirmatn UI");
    }
}
