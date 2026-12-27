//! Date arithmetic ported from the original `src/calendar/jalali.cpp`.
//!
//! The Jalali conversion is the arithmetic (33-year-cycle) calendar and the
//! Hijri conversion is the tabular (arithmetic) calendar, exactly as in the
//! Windows build. Both are pure functions of the Gregorian date, so the
//! popover works fully offline; time.ir data, when available, replaces them.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Date {
    pub year: i32,
    pub month: i32,
    pub day: i32,
}

impl Date {
    pub const fn new(year: i32, month: i32, day: i32) -> Self {
        Self { year, month, day }
    }

    pub fn is_valid(&self) -> bool {
        self.year > 0 && (1..=12).contains(&self.month) && (1..=31).contains(&self.day)
    }
}

const GREGORIAN_MONTH_DAYS: [i32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
const JALALI_MONTH_DAYS: [i32; 12] = [31, 31, 31, 31, 31, 31, 30, 30, 30, 30, 30, 29];
const PERSIAN_DIGITS: [char; 10] = ['۰', '۱', '۲', '۳', '۴', '۵', '۶', '۷', '۸', '۹'];

fn is_gregorian_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn is_valid_gregorian_date(year: i32, month: i32, day: i32) -> bool {
    if !(1600..=9999).contains(&year) || !(1..=12).contains(&month) || day < 1 {
        return false;
    }
    let mut max_day = GREGORIAN_MONTH_DAYS[(month - 1) as usize];
    if month == 2 && is_gregorian_leap(year) {
        max_day = 29;
    }
    day <= max_day
}

/// Converts a Gregorian date to the arithmetic Jalali (Solar Hijri) calendar.
/// Returns the zero date for invalid input.
pub fn gregorian_to_jalali(year: i32, month: i32, day: i32) -> Date {
    if !is_valid_gregorian_date(year, month, day) {
        return Date::default();
    }

    let gy = year - 1600;
    let gm = month - 1;
    let gd = day - 1;

    let mut gregorian_day_number =
        365 * gy + (gy + 3) / 4 - (gy + 99) / 100 + (gy + 399) / 400;
    for i in 0..gm {
        gregorian_day_number += GREGORIAN_MONTH_DAYS[i as usize];
    }
    if gm > 1 && is_gregorian_leap(year) {
        gregorian_day_number += 1;
    }
    gregorian_day_number += gd;

    let mut jalali_day_number = gregorian_day_number - 79;
    let cycle = jalali_day_number / 12053;
    jalali_day_number %= 12053;

    let mut jalali_year = 979 + 33 * cycle + 4 * (jalali_day_number / 1461);
    jalali_day_number %= 1461;
    if jalali_day_number >= 366 {
        jalali_year += (jalali_day_number - 1) / 365;
        jalali_day_number = (jalali_day_number - 1) % 365;
    }

    let mut jalali_month = 0usize;
    while jalali_month < 11 && jalali_day_number >= JALALI_MONTH_DAYS[jalali_month] {
        jalali_day_number -= JALALI_MONTH_DAYS[jalali_month];
        jalali_month += 1;
    }

    Date::new(jalali_year, jalali_month as i32 + 1, jalali_day_number + 1)
}

/// Converts a Gregorian date to the tabular (arithmetic) Hijri calendar.
/// This is only an approximation of the observed calendar time.ir returns:
/// it can be one day off, which is the best a local calculation can do.
pub fn gregorian_to_hijri(year: i32, month: i32, day: i32) -> Date {
    if !is_valid_gregorian_date(year, month, day) {
        return Date::default();
    }

    let a = (14 - month) as i64 / 12;
    let y = year as i64 + 4800 - a;
    let m = month as i64 + 12 * a - 3;
    let julian_day = day as i64
        + (153 * m + 2) / 5
        + 365 * y
        + y / 4
        - y / 100
        + y / 400
        - 32045;

    let mut l = julian_day - 1948440 + 10632;
    let n = (l - 1) / 10631;
    l = l - 10631 * n + 354;
    let j = ((10985 - l) / 5316) * ((50 * l) / 17719) + ((l / 5670) * ((43 * l) / 15238));
    l = l - (((30 - j) / 15) * ((17719 * j) / 50)) - ((j / 16) * ((15238 * j) / 43)) + 29;

    let hijri_month = (24 * l) / 709;
    let hijri_day = l - ((709 * hijri_month) / 24);
    let hijri_year = 30 * n + j - 30;
    if hijri_year <= 0
        || !(1..=12).contains(&hijri_month)
        || !(1..=30).contains(&hijri_day)
    {
        return Date::default();
    }
    Date::new(
        hijri_year as i32,
        hijri_month as i32,
        hijri_day as i32,
    )
}

/// Formats a date as `yyyy/MM/dd` with ASCII digits.
pub fn format_date(date: &Date) -> String {
    format!("{:04}/{:02}/{:02}", date.year, date.month, date.day)
}

/// Replaces ASCII digits with Persian digits. Other characters are unchanged.
pub fn to_persian_digits(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_ascii_digit() {
                PERSIAN_DIGITS[ch as usize - '0' as usize]
            } else {
                ch
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jalali_nowruz_and_leap_day() {
        // Nowruz 1403 fell on 2024-03-20; 1403 is a leap year, so Esfand has
        // 30 days and Nowruz 1404 falls on 2025-03-21.
        assert_eq!(gregorian_to_jalali(2024, 3, 20), Date::new(1403, 1, 1));
        assert_eq!(gregorian_to_jalali(2025, 3, 20), Date::new(1403, 12, 30));
        assert_eq!(gregorian_to_jalali(2025, 3, 21), Date::new(1404, 1, 1));
        assert_eq!(gregorian_to_jalali(2026, 11, 25), Date::new(1405, 9, 4));
        assert_eq!(gregorian_to_jalali(2026, 11, 27), Date::new(1405, 9, 6));
        assert_eq!(gregorian_to_jalali(2000, 1, 1), Date::new(1378, 10, 11));
        assert_eq!(gregorian_to_jalali(2024, 1, 1), Date::new(1402, 10, 11));
    }

    #[test]
    fn jalali_invalid_dates_are_zero() {
        assert_eq!(gregorian_to_jalali(2023, 2, 29), Date::default());
        assert_eq!(gregorian_to_jalali(2024, 13, 1), Date::default());
        assert_eq!(gregorian_to_jalali(1599, 1, 1), Date::default());
    }

    #[test]
    fn hijri_tabular_vectors() {
        // 2024-03-20 was 10 Ramadan 1445 in the tabular calendar.
        assert_eq!(gregorian_to_hijri(2024, 3, 20), Date::new(1445, 9, 10));
        assert_eq!(gregorian_to_hijri(2024, 1, 1), Date::new(1445, 6, 19));
        assert_eq!(gregorian_to_hijri(2026, 11, 27), Date::new(1448, 6, 16));
    }

    #[test]
    fn formatting_and_digits() {
        assert_eq!(format_date(&Date::new(1405, 9, 4)), "1405/09/04");
        assert_eq!(to_persian_digits("1405/09/04"), "۱۴۰۵/۰۹/۰۴");
        assert_eq!(to_persian_digits("no digits"), "no digits");
    }
}
