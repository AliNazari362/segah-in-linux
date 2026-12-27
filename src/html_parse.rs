//! Parser for the https://www.time.ir/today page, ported from the original
//! `src/calendar/calendar_service.cpp`.
//!
//! time.ir renders the whole day (date boxes and events) into the HTML, so
//! the page is fetched and parsed instead of calling a JSON API. A tiny tag
//! reader is used rather than a full HTML parser: the app only needs to walk
//! the page's own elements, so build-generated class names that change
//! whenever the site is redeployed no longer decide whether the day parses.
//! Every lookup below mirrors the original XPath-style selectors:
//!
//! * `//p[normalize-space()='تاریخ خورشیدی']/following-sibling::p[1]` dates
//! * `//h2[normalize-space()='مناسبت‌های امروز']/following-sibling::div[1]`
//!   then each child `div`/`a` item, `./div[1]/text()[1]` its title,
//!   `./@href` its own page, and `self::*[contains(@class,'__holiday')]`
//!   marks official holidays.

use crate::calendar::Date;
use crate::service::{CalendarSnapshot, Occasion};

const SITE_BASE: &str = "https://www.time.ir";

fn digit_value(ch: char) -> Option<i32> {
    match ch {
        '0'..='9' => Some(ch as i32 - '0' as i32),
        '۰'..='۹' => Some(ch as i32 - '۰' as i32),
        '٠'..='٩' => Some(ch as i32 - '٠' as i32),
        _ => None,
    }
}

/// Embedding marks, left-to-right marks and the Arabic letter mark only steer
/// the layout of the page; they must not leak into the text shown.
fn is_bidi_mark(ch: char) -> bool {
    ch == '\u{200E}'
        || ch == '\u{200F}'
        || ch == '\u{061C}'
        || ('\u{202A}'..='\u{202E}').contains(&ch)
        || ('\u{2066}'..='\u{2069}').contains(&ch)
}

fn is_html_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\r' | '\n' | '\u{00A0}' | '\u{200B}')
}

fn trim_chars(text: &[char]) -> String {
    let mut first = 0;
    let mut last = text.len();
    while first < last && (is_html_space(text[first]) || is_bidi_mark(text[first])) {
        first += 1;
    }
    while last > first && (is_html_space(text[last - 1]) || is_bidi_mark(text[last - 1])) {
        last -= 1;
    }
    text[first..last].iter().collect()
}

fn chars_of(text: &str) -> Vec<char> {
    text.chars().collect()
}

fn find_subslice(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&i| &haystack[i..i + needle.len()] == needle)
}

fn decode_entities(text: &[char]) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut index = 0;
    while index < text.len() {
        let ch = text[index];
        if ch != '&' {
            out.push(ch);
            index += 1;
            continue;
        }
        let Some(end_offset) = text[index + 1..].iter().position(|&c| c == ';') else {
            out.push('&');
            index += 1;
            continue;
        };
        let end = index + 1 + end_offset;
        if end - index > 12 {
            out.push('&');
            index += 1;
            continue;
        }
        let entity = &text[index + 1..end];
        let named: Option<char> = match entity {
            ['a', 'm', 'p'] => Some('&'),
            ['l', 't'] => Some('<'),
            ['g', 't'] => Some('>'),
            ['q', 'u', 'o', 't'] => Some('"'),
            ['a', 'p', 'o', 's'] => Some('\''),
            ['n', 'b', 's', 'p'] => Some(' '),
            _ => None,
        };
        if let Some(replacement) = named {
            out.push(replacement);
            index = end + 1;
            continue;
        }
        if !entity.is_empty() && entity[0] == '#' {
            let mut value: Option<i64> = None;
            if entity.len() > 2 && (entity[1] == 'x' || entity[1] == 'X') {
                let mut hex: i64 = 0;
                let mut ok = true;
                for &digit in &entity[2..] {
                    match digit.to_digit(16) {
                        Some(v) => hex = hex * 16 + v as i64,
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    value = Some(hex);
                }
            } else if entity.len() > 1 {
                let mut decimal: i64 = 0;
                let mut ok = true;
                for &digit in &entity[1..] {
                    match digit_value(digit) {
                        Some(v) => decimal = decimal * 10 + v as i64,
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    value = Some(decimal);
                }
            }
            if let Some(v) = value.filter(|&v| v > 0 && v <= 0x10FFFF) {
                if let Some(ch) = char::from_u32(v as u32) {
                    out.push(ch);
                    index = end + 1;
                    continue;
                }
            }
            out.push('&');
            index += 1;
            continue;
        }
        out.push('&');
        index += 1;
    }
    out
}

/// Drops every tag and comment and collapses the whitespace runs, so the text
/// reads exactly like the rendered page.
fn text_of(html: &[char]) -> String {
    let mut plain: Vec<char> = Vec::with_capacity(html.len());
    let mut index = 0;
    while index < html.len() {
        if html[index..].starts_with(&['<', '!', '-', '-']) {
            match find_subslice(html, &['-', '-', '>'], index + 4) {
                Some(end) => index = end + 3,
                None => index = html.len(),
            }
            continue;
        }
        let ch = html[index];
        if ch == '<' {
            let Some(end_offset) = html[index..].iter().position(|&c| c == '>') else {
                break;
            };
            let end = index + end_offset;
            let tag_start: String = html[index..(index + 4).min(html.len())].iter().collect();
            if tag_start.starts_with("<br") || tag_start.starts_with("</p>") || tag_start.starts_with("</div") {
                plain.push(' ');
            }
            index = end + 1;
            continue;
        }
        plain.push(ch);
        index += 1;
    }

    let decoded = decode_entities(&plain);
    let mut collapsed: Vec<char> = Vec::with_capacity(decoded.len());
    let mut pending_space = false;
    for ch in decoded {
        if is_html_space(ch) {
            pending_space = !collapsed.is_empty();
            continue;
        }
        if pending_space {
            collapsed.push(' ');
            pending_space = false;
        }
        collapsed.push(ch);
    }
    trim_chars(&collapsed)
}

#[derive(Clone, Debug)]
struct TagInfo {
    name: String,
    closing: bool,
    self_closing: bool,
    tag_end: usize, // index of the closing '>'
}

#[derive(Clone, Copy, Debug, Default)]
struct ElementRange {
    content_start: usize,
    content_end: usize,
    after_end: usize, // index just past the closing tag
}

fn is_tag_name_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '-' || ch == ':'
}

fn is_name_boundary(ch: char) -> bool {
    is_html_space(ch) || ch == '>' || ch == '/'
}

fn is_void_tag(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn read_tag_at(html: &[char], position: usize) -> Option<TagInfo> {
    if position >= html.len() || html[position] != '<' {
        return None;
    }
    let mut index = position + 1;
    let mut closing = false;
    if index < html.len() && html[index] == '/' {
        closing = true;
        index += 1;
    }
    let name_start = index;
    while index < html.len() && is_tag_name_char(html[index]) {
        index += 1;
    }
    if index == name_start || index >= html.len() || !is_name_boundary(html[index]) {
        return None;
    }
    let name: String = html[name_start..index].iter().collect();
    let end = html[index..].iter().position(|&c| c == '>')? + index;
    let self_closing = end > position && html[end - 1] == '/';
    Some(TagInfo {
        name,
        closing,
        self_closing,
        tag_end: end,
    })
}

/// Walks to the closing tag that matches this opening tag, counting nested
/// elements with the same name so a sibling item never ends the wrong one.
fn find_element_end(html: &[char], open: &TagInfo, after_end: &mut usize) -> bool {
    let mut depth = 1i32;
    let mut position = open.tag_end + 1;
    while position < html.len() {
        let Some(next_offset) = html[position..].iter().position(|&c| c == '<') else {
            return false;
        };
        let next = position + next_offset;
        if html[next..].starts_with(&['<', '!', '-', '-']) {
            let Some(comment_end) = find_subslice(html, &['-', '-', '>'], next + 4) else {
                return false;
            };
            position = comment_end + 3;
            continue;
        }
        let Some(tag) = read_tag_at(html, next) else {
            position = next + 1;
            continue;
        };
        if tag.name == open.name {
            if tag.closing {
                depth -= 1;
                if depth == 0 {
                    *after_end = tag.tag_end + 1;
                    return true;
                }
            } else if !tag.self_closing {
                depth += 1;
            }
        }
        position = tag.tag_end + 1;
    }
    false
}

fn skip_ignorable(html: &[char], position: &mut usize, limit: usize) {
    while *position < limit {
        let ch = html[*position];
        if is_html_space(ch) || is_bidi_mark(ch) {
            *position += 1;
            continue;
        }
        if html[*position..].starts_with(&['<', '!', '-', '-']) {
            match find_subslice(html, &['-', '-', '>'], *position + 4) {
                Some(end) if end < limit => *position = end + 3,
                _ => *position = limit,
            }
            continue;
        }
        break;
    }
}

/// The next element with this tag at the same level, i.e. XPath's
/// following-sibling axis. Elements with other names in between are skipped
/// the way the browser's sibling axis skips them.
fn next_sibling_element(
    html: &[char],
    mut position: usize,
    name: &str,
    limit: usize,
    range: &mut ElementRange,
) -> bool {
    loop {
        skip_ignorable(html, &mut position, limit);
        if position >= limit || html[position] != '<' {
            return false;
        }
        let Some(tag) = read_tag_at(html, position) else {
            return false;
        };
        if tag.closing {
            return false;
        }
        let mut element_end = tag.tag_end + 1;
        if !tag.self_closing
            && !is_void_tag(&tag.name)
            && !find_element_end(html, &tag, &mut element_end)
        {
            return false;
        }
        if tag.name == name {
            range.content_start = tag.tag_end + 1;
            range.content_end = if tag.self_closing || is_void_tag(&tag.name) {
                tag.tag_end + 1
            } else {
                element_end.saturating_sub(tag.name.chars().count() + 3)
            };
            range.after_end = element_end;
            return true;
        }
        position = element_end;
    }
}

/// normalize-space() in the XPath selectors ignores runs of spacing; the
/// page also writes zero-width non-joiner inside some labels, which must not
/// decide a match, so both are dropped before comparing.
fn comparison_key(text: &[char]) -> String {
    let mut key: Vec<char> = Vec::with_capacity(text.len());
    let mut pending_space = false;
    for &ch in text {
        if ch == '\u{200C}' {
            continue;
        }
        if is_html_space(ch) || is_bidi_mark(ch) {
            pending_space = !key.is_empty();
            continue;
        }
        if pending_space {
            key.push(' ');
            pending_space = false;
        }
        key.push(ch);
    }
    key.iter().collect()
}

/// The element whose whole text is exactly this label, as in
/// `//p[normalize-space()='تاریخ خورشیدی']`.
fn find_element_with_text(
    html: &[char],
    name: &str,
    label: &[char],
    after_end: &mut usize,
) -> bool {
    let key = comparison_key(label);
    let open = chars_of(&format!("<{name}"));
    let mut position = 0;
    while let Some(found) = find_subslice(html, &open, position) {
        let name_end = found + open.len();
        let tag_opt = if name_end < html.len() && is_name_boundary(html[name_end]) {
            read_tag_at(html, found).filter(|t| !t.closing)
        } else {
            None
        };
        if let Some(tag) = tag_opt {
            let mut element_end = 0;
            let name_len = tag.name.chars().count();
            if find_element_end(html, &tag, &mut element_end)
                && element_end >= tag.tag_end + 1 + name_len + 3
            {
                let content_len = element_end - (name_len + 3) - (tag.tag_end + 1);
                let text = text_of(&html[tag.tag_end + 1..tag.tag_end + 1 + content_len]);
                if comparison_key(&chars_of(&text)) == key {
                    *after_end = element_end;
                    return true;
                }
            }
        }
        position = name_end;
    }
    false
}

/// Reads the first three number runs of a date, so "1405/09/04", "2026-11-25"
/// and the Arabic-Indic "١٤٤٨/٠٦/١٥" all parse the same way.
fn parse_three_numbers(text: &[char]) -> Option<(i32, i32, i32)> {
    let mut values = [0i32; 3];
    let mut count = 0usize;
    let mut current: i32 = -1;
    for &ch in text {
        if let Some(digit) = digit_value(ch) {
            current = (if current < 0 { 0 } else { current }) * 10 + digit;
            if current > 99999 {
                return None;
            }
            continue;
        }
        if current >= 0 {
            if count >= 3 {
                return None;
            }
            values[count] = current;
            count += 1;
            current = -1;
        }
    }
    if current >= 0 && count < 3 {
        values[count] = current;
        count += 1;
    }
    if count != 3 {
        return None;
    }
    Some((values[0], values[1], values[2]))
}

/// "چهارشنبه - 04 آذر 1405" keeps only the words that are not numbers, which
/// is the month name written by the site itself.
fn month_name_from_line(line: &str) -> String {
    let chars = chars_of(line);
    let tail: &[char] = match chars.iter().rposition(|&c| c == '-') {
        Some(dash) => &chars[dash + 1..],
        None => &chars[..],
    };
    let mut name = String::new();
    let mut token: Vec<char> = Vec::new();
    let mut flush = |token: &mut Vec<char>, name: &mut String| {
        if token.is_empty() {
            return;
        }
        let numeric = token.iter().any(|&c| digit_value(c).is_some());
        if !numeric {
            if !name.is_empty() {
                name.push(' ');
            }
            name.extend(token.iter());
        }
        token.clear();
    };
    for &ch in tail {
        if is_html_space(ch) || is_bidi_mark(ch) {
            flush(&mut token, &mut name);
            continue;
        }
        token.push(ch);
    }
    flush(&mut token, &mut name);
    name
}

/// time.ir writes the event's own date in a trailing `<span>[ ... ]</span>`
/// that sits right after the title, so the text reads
/// "...انیشتین[ November 25 1915 ]". The popover shows only the event itself,
/// so the trailing bracket is dropped whatever it contains and the rest is
/// trimmed from both ends. Only a bracket that closes the text counts, so a
/// bracket in the middle of an occasion stays as written.
fn strip_trailing_bracket(text: &str) -> String {
    let mut result = chars_of(&trim_chars(&chars_of(text)));
    if result.len() < 2 || result[result.len() - 1] != ']' {
        return result.iter().collect();
    }
    // Walk back to the opening bracket that belongs to this closing one, so a
    // nested "[ ... [ ... ] ... ]" is removed as a whole.
    let mut depth = 0i32;
    let mut open: Option<usize> = None;
    for index in (0..result.len()).rev() {
        match result[index] {
            ']' => depth += 1,
            '[' => {
                depth -= 1;
                if depth == 0 {
                    open = Some(index);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(open) = open else {
        return result.iter().collect();
    };
    result.truncate(open);
    trim_chars(&result)
}

/// `./@href` of an item that links to its own page.
fn href_of(tag: &[char]) -> String {
    let needle = chars_of("href=\"");
    let Some(start) = find_subslice(tag, &needle, 0) else {
        return String::new();
    };
    let value_start = start + needle.len();
    let Some(end_offset) = tag[value_start..].iter().position(|&c| c == '"') else {
        return String::new();
    };
    let path_chars = decode_entities(&tag[value_start..value_start + end_offset]);
    let path: String = path_chars.iter().collect();
    if path.is_empty() {
        return String::new();
    }
    if path.starts_with("https://") || path.starts_with("http://") {
        path
    } else {
        format!("{SITE_BASE}{path}")
    }
}

/// `./div[1]/text()[1]`: the first text node of the item's first div.
/// Stopping at the first child element is what drops the trailing
/// "[ ۵ آذر ]" date span.
fn title_of(html: &[char], mut position: usize, limit: usize) -> String {
    skip_ignorable(html, &mut position, limit);
    let Some(tag) = read_tag_at(html, position) else {
        return String::new();
    };
    if tag.closing || tag.name != "div" {
        return String::new();
    }
    if tag.self_closing {
        return String::new();
    }
    let mut element_end = 0;
    if !find_element_end(html, &tag, &mut element_end) {
        return String::new();
    }
    let content_start = tag.tag_end + 1;
    let content_end = element_end.saturating_sub(tag.name.chars().count() + 3);
    let mut text_end = html[content_start..content_end]
        .iter()
        .position(|&c| c == '<')
        .map(|o| content_start + o)
        .unwrap_or(content_end);
    if text_end > content_end {
        text_end = content_end;
    }
    let text = text_of(&html[content_start..text_end]);
    if !text.is_empty() {
        return strip_trailing_bracket(&text);
    }
    // A title that begins with markup still shows all of its text, minus the
    // trailing bracket.
    strip_trailing_bracket(&text_of(&html[content_start..content_end]))
}

fn parse_occasions(html: &[char], occasions: &mut Vec<Occasion>) {
    let mut after_heading = 0;
    let heading = chars_of("مناسبت\u{200C}های امروز");
    if !find_element_with_text(html, "h2", &heading, &mut after_heading) {
        return;
    }
    // `//h2[...]/following-sibling::div[1]`, then each child that is a div
    // or an a: the site's own structure instead of its generated class names.
    let mut list = ElementRange::default();
    if !next_sibling_element(html, after_heading, "div", html.len(), &mut list) {
        return;
    }

    let mut position = list.content_start;
    while position < list.content_end {
        skip_ignorable(html, &mut position, list.content_end);
        if position >= list.content_end {
            break;
        }
        if html[position] != '<' {
            position += 1;
            continue;
        }
        let Some(tag) = read_tag_at(html, position) else {
            position += 1;
            continue;
        };
        if tag.closing {
            break;
        }
        let mut element_end = tag.tag_end + 1;
        if !tag.self_closing
            && !is_void_tag(&tag.name)
            && (!find_element_end(html, &tag, &mut element_end)
                || element_end > list.content_end)
        {
            break;
        }
        if tag.name == "div" || tag.name == "a" {
            // The site's holiday marker is a "__holiday" class on the item's
            // own root element.
            let opening_tag: String =
                html[position..=tag.tag_end].iter().collect();
            let holiday = opening_tag.contains("__holiday");
            let url = if tag.name == "a" {
                href_of(&html[position..=tag.tag_end])
            } else {
                String::new()
            };
            let text = title_of(html, tag.tag_end + 1, element_end);
            if !text.is_empty() {
                occasions.push(Occasion {
                    text,
                    url,
                    holiday,
                });
            }
        }
        position = element_end;
    }
    // Holiday occasions lead the list; the rest keep the site's order.
    let mut holidays: Vec<Occasion> = Vec::new();
    let mut rest: Vec<Occasion> = Vec::new();
    for occasion in occasions.drain(..) {
        if occasion.holiday {
            holidays.push(occasion);
        } else {
            rest.push(occasion);
        }
    }
    holidays.extend(rest);
    *occasions = holidays;
}

fn parse_three_dates(
    html: &[char],
    label: &str,
    date: &mut Date,
    month_name: &mut String,
) {
    // `//p[normalize-space()='...']/following-sibling::p[1]` holds the date.
    let mut after_label = 0;
    if !find_element_with_text(html, "p", &chars_of(label), &mut after_label) {
        return;
    }
    let mut numbers = ElementRange::default();
    if !next_sibling_element(html, after_label, "p", html.len(), &mut numbers) {
        return;
    }
    let date_text = text_of(&html[numbers.content_start..numbers.content_end]);
    if let Some((first, second, third)) = parse_three_numbers(&chars_of(&date_text)) {
        if first > 0 && (1..=12).contains(&second) && (1..=31).contains(&third) {
            *date = Date::new(first, second, third);
        }
    }
    // The line after the numbers ("پنج شنبه - 05 آذر 1405") is where the site
    // writes the month's name. It is optional: when it is missing the app
    // keeps its own month name.
    let mut long_line = ElementRange::default();
    if next_sibling_element(html, numbers.after_end, "p", html.len(), &mut long_line) {
        let line_text = text_of(&html[long_line.content_start..long_line.content_end]);
        *month_name = month_name_from_line(&line_text);
    }
}

/// Parses the whole /today page. Returns the snapshot only when at least the
/// Gregorian date was found (the Jalali date falls back to the local one).
pub fn parse_today_page(html_text: &str, requested: Date) -> Option<CalendarSnapshot> {
    let html = chars_of(html_text);
    let mut snapshot = CalendarSnapshot::default();
    parse_three_dates(
        html.as_slice(),
        "تاریخ خورشیدی",
        &mut snapshot.jalali,
        &mut snapshot.jalali_month_name,
    );
    // The Gregorian month name is always written in Persian by the app, so
    // the site's own wording for it is not needed.
    let mut gregorian_month_name = String::new();
    parse_three_dates(
        html.as_slice(),
        "تاریخ میلادی",
        &mut snapshot.gregorian,
        &mut gregorian_month_name,
    );
    parse_three_dates(
        html.as_slice(),
        "تاریخ قمری",
        &mut snapshot.hijri,
        &mut snapshot.hijri_month_name,
    );

    if snapshot.jalali.year == 0 {
        snapshot.jalali = requested;
    }
    if snapshot.gregorian.year == 0 {
        return None;
    }
    parse_occasions(html.as_slice(), &mut snapshot.occasions);
    snapshot.holiday = html_text.contains("__holiday");
    snapshot.valid = true;
    Some(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_numbers_accept_all_digit_scripts() {
        assert_eq!(
            parse_three_numbers(&chars_of("1405/09/04")),
            Some((1405, 9, 4))
        );
        assert_eq!(
            parse_three_numbers(&chars_of("2026-11-25")),
            Some((2026, 11, 25))
        );
        assert_eq!(
            parse_three_numbers(&chars_of("١٤٤٨/٠٦/١٥")),
            Some((1448, 6, 15))
        );
        assert_eq!(parse_three_numbers(&chars_of("1405/09")), None);
    }

    #[test]
    fn entities_decode() {
        let decoded = decode_entities(&chars_of("a &amp; b &#X627; &nbsp;c"));
        assert_eq!(decoded.iter().collect::<String>(), "a & b ا  c");
    }

    #[test]
    fn trailing_bracket_is_stripped_only_at_end() {
        assert_eq!(
            strip_trailing_bracket("رویداد [ November 25 1915 ]"),
            "رویداد"
        );
        assert_eq!(strip_trailing_bracket("رویداد [x] متن"), "رویداد [x] متن");
        assert_eq!(strip_trailing_bracket("الف [ب [ج] د]"), "الف");
    }

    #[test]
    fn month_name_from_site_line() {
        assert_eq!(month_name_from_line("چهارشنبه - 04 آذر 1405"), "آذر");
    }

    #[test]
    fn parses_a_today_page() {
        let page = include_str!("../tests/fixtures/today.html");
        let snapshot = parse_today_page(page, Date::new(1405, 9, 4)).expect("page parses");
        assert!(snapshot.valid);
        assert_eq!(snapshot.gregorian, Date::new(2026, 11, 25));
        assert_eq!(snapshot.jalali, Date::new(1405, 9, 4));
        assert_eq!(snapshot.hijri, Date::new(1448, 6, 14));
        assert_eq!(snapshot.jalali_month_name, "آذر");
        assert!(snapshot.holiday);
        // Holiday occasion leads, keeps its own link; plain occasion has the
        // trailing bracketed date span removed.
        assert_eq!(snapshot.occasions.len(), 2);
        assert!(snapshot.occasions[0].holiday);
        assert_eq!(
            snapshot.occasions[0].url,
            "https://www.time.ir/event/1"
        );
        assert_eq!(snapshot.occasions[1].text.contains('['), false);
    }
}
