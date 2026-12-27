//! Builds the popover's content: the local fallback (always available, also
//! offline) merged with the time.ir snapshot when it describes today.
//! Ported from the original `src/calendar/native_calendar.cpp`.

use crate::calendar::{gregorian_to_hijri, gregorian_to_jalali, Date};
use crate::platform;
use crate::service::{CalendarSnapshot, Occasion};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PopoverContent {
    pub jalali: Date,
    pub gregorian: Date,
    pub hijri: Date,
    pub has_hijri: bool,
    pub jalali_month_name: String,
    pub gregorian_month_name: String,
    pub hijri_month_name: String,
    /// Persian name of the weekday, e.g. "یک‌شنبه". Always available, also
    /// when offline, because it only depends on the Gregorian date.
    pub weekday: String,
    /// The day's events in the order time.ir lists them (holidays first),
    /// each with the address of its own page on the site.
    pub occasions: Vec<Occasion>,
    pub holiday: bool,
    pub holiday_known: bool,
    pub from_api: bool,
}

pub fn jalali_month_name(month: i32) -> &'static str {
    const NAMES: [&str; 12] = [
        "فروردین",
        "اردیبهشت",
        "خرداد",
        "تیر",
        "مرداد",
        "شهریور",
        "مهر",
        "آبان",
        "آذر",
        "دی",
        "بهمن",
        "اسفند",
    ];
    match month {
        1..=12 => NAMES[(month - 1) as usize],
        _ => "",
    }
}

pub fn gregorian_month_name(month: i32) -> &'static str {
    const NAMES: [&str; 12] = [
        "ژانویه",
        "فوریه",
        "مارس",
        "آوریل",
        "مه",
        "ژوئن",
        "ژوئیه",
        "اوت",
        "سپتامبر",
        "اکتبر",
        "نوامبر",
        "دسامبر",
    ];
    match month {
        1..=12 => NAMES[(month - 1) as usize],
        _ => "",
    }
}

pub fn hijri_month_name(month: i32) -> &'static str {
    const NAMES: [&str; 12] = [
        "محرم",
        "صفر",
        "ربیع‌الاول",
        "ربیع‌الثانی",
        "جمادی‌الاول",
        "جمادی‌الثانی",
        "رجب",
        "شعبان",
        "رمضان",
        "شوال",
        "ذی‌القعده",
        "ذی‌الحجه",
    ];
    match month {
        1..=12 => NAMES[(month - 1) as usize],
        _ => "",
    }
}

/// Sakamoto's day-of-week; 0 is Sunday.
pub fn day_of_week(date: &Date) -> i32 {
    if !(1..=12).contains(&date.month) || !(1..=31).contains(&date.day) {
        return -1;
    }
    const MONTH_OFFSETS: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let mut year = date.year;
    if date.month < 3 {
        year -= 1;
    }
    (year + year / 4 - year / 100
        + year / 400
        + MONTH_OFFSETS[(date.month - 1) as usize]
        + date.day)
        .rem_euclid(7)
}

pub fn weekday_name(date: &Date) -> &'static str {
    const NAMES: [&str; 7] = [
        "یک‌شنبه",
        "دوشنبه",
        "سه‌شنبه",
        "چهارشنبه",
        "پنج‌شنبه",
        "جمعه",
        "شنبه",
    ];
    match day_of_week(date) {
        0..=6 => NAMES[day_of_week(date) as usize],
        _ => "",
    }
}

/// Builds the local fallback (Jalali, Gregorian and an approximate Hijri
/// date): shown before the site answers, and the whole popover when offline.
pub fn make_local_popover_content_for(gregorian: Date) -> PopoverContent {
    let jalali = gregorian_to_jalali(gregorian.year, gregorian.month, gregorian.day);
    let hijri = gregorian_to_hijri(gregorian.year, gregorian.month, gregorian.day);
    PopoverContent {
        jalali,
        gregorian,
        hijri,
        has_hijri: hijri.year > 0,
        jalali_month_name: jalali_month_name(jalali.month).to_string(),
        gregorian_month_name: gregorian_month_name(gregorian.month).to_string(),
        hijri_month_name: hijri_month_name(hijri.month).to_string(),
        weekday: weekday_name(&gregorian).to_string(),
        occasions: Vec::new(),
        holiday: false,
        holiday_known: false,
        from_api: false,
    }
}

/// Merges the latest API snapshot with the local date. When the snapshot is
/// missing or stale, the local fallback is returned unchanged.
pub fn make_popover_content(snapshot: &CalendarSnapshot) -> PopoverContent {
    make_popover_content_for(snapshot, platform::local_today())
}

pub fn make_popover_content_for(snapshot: &CalendarSnapshot, today: Date) -> PopoverContent {
    let mut content = make_local_popover_content_for(today);
    // Trust the snapshot only when it describes today's physical day. The
    // Gregorian date is the reliable anchor; the Jalali conversion is local.
    if !snapshot.valid || snapshot.gregorian != content.gregorian {
        return content;
    }
    content.jalali = snapshot.jalali;
    content.gregorian = snapshot.gregorian;
    content.jalali_month_name = if snapshot.jalali_month_name.is_empty() {
        jalali_month_name(snapshot.jalali.month).to_string()
    } else {
        snapshot.jalali_month_name.clone()
    };
    content.gregorian_month_name = gregorian_month_name(snapshot.gregorian.month).to_string();
    // The API sometimes has no moon block for a day; keep the locally
    // calculated Hijri date in that case instead of hiding the row.
    if snapshot.hijri.year > 0 {
        content.hijri = snapshot.hijri;
        content.has_hijri = true;
        content.hijri_month_name = if snapshot.hijri_month_name.is_empty() {
            hijri_month_name(snapshot.hijri.month).to_string()
        } else {
            snapshot.hijri_month_name.clone()
        };
    }
    content.weekday = weekday_name(&content.gregorian).to_string();
    content.occasions = snapshot.occasions.clone();
    content.holiday = snapshot.holiday;
    content.holiday_known = true;
    content.from_api = true;
    content
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::Occasion;

    #[test]
    fn weekday_anchors() {
        // 2024-03-20 was a Wednesday; 2026-11-27 is a Friday.
        assert_eq!(weekday_name(&Date::new(2024, 3, 20)), "چهارشنبه");
        assert_eq!(weekday_name(&Date::new(2026, 11, 27)), "جمعه");
        assert_eq!(weekday_name(&Date::new(2024, 3, 31)), "یک‌شنبه");
    }

    #[test]
    fn local_content_offline_flags() {
        let c = make_local_popover_content_for(Date::new(2026, 11, 27));
        assert_eq!(c.jalali, Date::new(1405, 9, 6));
        assert_eq!(c.jalali_month_name, "آذر");
        assert_eq!(c.gregorian_month_name, "نوامبر");
        assert!(c.has_hijri);
        assert!(!c.from_api && !c.holiday_known);
    }

    #[test]
    fn snapshot_only_for_today_is_trusted() {
        let mut snap = CalendarSnapshot {
            valid: true,
            jalali: Date::new(1405, 9, 6),
            gregorian: Date::new(2026, 11, 27),
            hijri: Date::new(1448, 6, 16),
            jalali_month_name: "آذر".into(),
            hijri_month_name: String::new(),
            occasions: vec![Occasion {
                text: "رویداد".into(),
                url: String::new(),
                holiday: true,
            }],
            holiday: true,
        };
        let c = make_popover_content_for(&snap, Date::new(2026, 11, 27));
        assert!(c.from_api && c.holiday && c.holiday_known);
        assert_eq!(c.occasions.len(), 1);
        // Hijri month name falls back to the local table when the site's is empty.
        assert_eq!(c.hijri_month_name, "جمادی‌الثانی");

        // A stale snapshot (yesterday) must be ignored entirely.
        snap.gregorian = Date::new(2026, 11, 26);
        let c = make_popover_content_for(&snap, Date::new(2026, 11, 27));
        assert!(!c.from_api);
        assert!(c.occasions.is_empty());
    }
}
