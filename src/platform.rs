//! Small operating-system helpers: local time (via libc, so the user's real
//! time zone and DST rules apply), XDG directories, autostart entries,
//! opening URLs and copying to the clipboard.
//!
//! Everything here shells out only to tools that are part of a normal Linux
//! desktop (`xdg-open`, and for the clipboard `wl-copy`/`xclip`/`xsel` when
//! present) so the app itself needs no desktop-environment libraries.

use std::ffi::CStr;
use std::io::Write;
use std::os::raw::{c_char, c_int, c_long};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::calendar::Date;

// ---------------------------------------------------------------------------
// Local time via libc `localtime_r`. Only the fields up to `tm_mday` are
// read, and that prefix of `struct tm` is identical in glibc and musl.
// ---------------------------------------------------------------------------

#[repr(C)]
struct Tm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: c_int,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_isdst: c_int,
    tm_gmtoff: c_long,
    tm_zone: *const c_char,
}

extern "C" {
    fn time(timer: *mut i64) -> i64;
    fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
}

/// Today's date in the local time zone.
pub fn local_today() -> Date {
    let mut now: i64 = 0;
    let mut tm = Tm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 0,
        tm_mon: 0,
        tm_year: 0,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: 0,
        tm_gmtoff: 0,
        tm_zone: std::ptr::null(),
    };
    unsafe {
        time(&mut now);
        if localtime_r(&now, &mut tm).is_null() {
            return Date::default();
        }
    }
    Date::new(tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
}

// ---------------------------------------------------------------------------
// XDG directories (with the usual fallbacks).
// ---------------------------------------------------------------------------

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn home_dir() -> PathBuf {
    env_path("HOME").unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn config_home() -> PathBuf {
    env_path("XDG_CONFIG_HOME").unwrap_or_else(|| home_dir().join(".config"))
}

pub fn cache_home() -> PathBuf {
    env_path("XDG_CACHE_HOME").unwrap_or_else(|| home_dir().join(".cache"))
}

fn runtime_dir() -> PathBuf {
    env_path("XDG_RUNTIME_DIR").unwrap_or_else(|| std::env::temp_dir())
}

/// Directory holding Segah's files (cache, preferences): ~/.cache/segah.
pub fn state_dir() -> PathBuf {
    let dir = if std::env::var_os("SEGAH_STATE_DIR").is_some_and(|v| !v.is_empty()) {
        PathBuf::from(std::env::var_os("SEGAH_STATE_DIR").unwrap())
    } else {
        cache_home().join("segah")
    };
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Where the cached copy of today's time.ir data lives (today.json, as in the
/// Windows build's %LOCALAPPDATA%\Segah\today.json).
pub fn cache_file() -> PathBuf {
    state_dir().join("today.json")
}

/// Unix socket used to talk to the already-running instance.
pub fn socket_path() -> PathBuf {
    if let Some(p) = env_path("SEGAH_SOCKET") {
        return p;
    }
    runtime_dir().join("segah.sock")
}

pub fn current_desktop() -> String {
    std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()
}

pub fn current_session_type() -> String {
    std::env::var("XDG_SESSION_TYPE").unwrap_or_default()
}

/// True when a Wayland compositor is serving this session. On Wayland there
/// is no legal way to poll the global pointer, so hover detection is off and
/// the popover is toggled by click/shortcut instead (see app.rs).
pub fn is_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || current_session_type() == "wayland"
}

// ---------------------------------------------------------------------------
// Autostart (XDG autostart: works in GNOME, KDE, XFCE, LXQt, Cinnamon, ...).
// ---------------------------------------------------------------------------

fn autostart_file() -> PathBuf {
    config_home().join("autostart").join("segah.desktop")
}

fn autostart_preference_file() -> PathBuf {
    let dir = config_home().join("segah");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("autostart")
}

pub fn autostart_enabled() -> bool {
    autostart_file().exists()
}

fn executable_path() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "segah".to_string())
}

pub fn set_autostart(enabled: bool) -> bool {
    let file = autostart_file();
    if !enabled {
        let removed = std::fs::remove_file(&file).is_ok() || !file.exists();
        remember_autostart_preference(false);
        return removed;
    }
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let exec = executable_path().replace('\\', "/");
    // The user's own binary path is quoted when it contains spaces.
    let exec_field = if exec.contains(' ') {
        format!("\"{exec}\"")
    } else {
        exec
    };
    let content = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Segah\n\
         Comment=Jalali, Gregorian and Hijri dates with today's occasions\n\
         Exec={exec_field}\n\
         Icon=segah\n\
         Terminal=false\n\
         Categories=Utility;Clock;\n\
         X-GNOME-Autostart-enabled=true\n"
    );
    let ok = std::fs::write(&file, content).is_ok();
    if ok {
        remember_autostart_preference(true);
    }
    ok
}

fn remember_autostart_preference(enabled: bool) {
    let _ = std::fs::write(
        autostart_preference_file(),
        if enabled { "on\n" } else { "off\n" },
    );
}

fn autostart_preference() -> Option<bool> {
    match std::fs::read_to_string(autostart_preference_file()) {
        Ok(text) => module_autostart_value(&text),
        Err(_) => None,
    }
}

fn module_autostart_value(text: &str) -> Option<bool> {
    match text.trim() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// Like the Windows build (where a fresh copy registers itself at logon and
/// an earlier "off" choice is respected), enable autostart on the very first
/// run unless the user has turned it off before.
pub fn ensure_default_autostart() {
    if autostart_preference().unwrap_or(true) && !autostart_enabled() {
        set_autostart(true);
    }
}

// ---------------------------------------------------------------------------
// Opening URLs and clipboard access.
// ---------------------------------------------------------------------------

pub fn open_url(url: &str) {
    if url.is_empty() {
        return;
    }
    let _ = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// An occasion without a page of its own is searched on Google when clicked
/// (same behaviour as the Windows build). The text is Persian, so it is
/// percent-encoded from UTF-8; only RFC 3986 unreserved characters are kept
/// and a space becomes the `+` a search query expects.
pub fn google_search_url(text: &str) -> String {
    let mut url = String::from("https://www.google.com/search?q=");
    for &byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                url.push(byte as char)
            }
            b' ' => url.push('+'),
            _ => {
                url.push('%');
                url.push(char::from_digit(u32::from(byte / 16), 16).unwrap().to_ascii_uppercase());
                url.push(char::from_digit(u32::from(byte % 16), 16).unwrap().to_ascii_uppercase());
            }
        }
    }
    url
}

/// Copies text to the clipboard using whichever standard tool the desktop
/// provides. `wl-copy` and `xclip` daemonise themselves after taking the
/// selection, so spawning without waiting is correct for them; `xsel` keeps
/// running to serve the selection and is likewise left detached.
pub fn copy_to_clipboard(text: &str) -> bool {
    // (program, args) in preference order.
    let candidates: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard", "-i"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    for (program, args) in candidates {
        let mut child = match Command::new(program)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => continue,
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        // Intentionally not waited on: the tool stays alive to own the
        // selection. Detaching it from our process group job is unnecessary
        // on Linux; it is reparented when we exit.
        return true;
    }
    false
}

/// Reads `TM_ZONE`-free sanity data for debugging output.
pub fn tz_name() -> String {
    let mut now: i64 = 0;
    let mut tm = Tm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 0,
        tm_mon: 0,
        tm_year: 0,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: 0,
        tm_gmtoff: 0,
        tm_zone: std::ptr::null(),
    };
    unsafe {
        time(&mut now);
        if localtime_r(&now, &mut tm).is_null() || tm.tm_zone.is_null() {
            return String::new();
        }
        CStr::from_ptr(tm.tm_zone).to_string_lossy().into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_url_encoding() {
        assert_eq!(
            google_search_url("a b+c~d"),
            "https://www.google.com/search?q=a+b%2Bc~d"
        );
        // Persian text is fully percent-encoded UTF-8.
        assert!(google_search_url("روز").starts_with("https://www.google.com/search?q=%D8%B1"));
    }

    #[test]
    fn local_today_is_plausible() {
        let today = local_today();
        assert!((2024..=2100).contains(&today.year));
        assert!((1..=12).contains(&today.month));
        assert!((1..=31).contains(&today.day));
    }
}
