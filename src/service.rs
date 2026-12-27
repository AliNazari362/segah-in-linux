//! Fetches today's page from time.ir on a worker thread and keeps the latest
//! snapshot, ported from the original `src/calendar/calendar_service.cpp`.
//!
//! The day's data never changes while the date stays the same, so the parsed
//! values are cached as JSON (`today.json`, as in the Windows build) and
//! re-used after a restart; the page itself is only downloaded on a day that
//! has no cache file yet. The UI always stays responsive; when the request
//! fails the popover simply keeps the locally calculated dates.
//!
//! Downloading is done with the system `curl` (falling back to `wget`),
//! the same role WinHTTP played on Windows: system TLS, proxy from the
//! environment, and no TLS stack bundled into the app.

use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::calendar::{gregorian_to_jalali, Date};
use crate::html_parse::parse_today_page;
use crate::platform;

/// One of the day's events exactly as time.ir lists it, together with the
/// address of its own page on the site.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Occasion {
    pub text: String,
    #[serde(default)]
    pub url: String,
    /// True when the site's item carries the "__holiday" marker, i.e. the
    /// day is an official holiday and this occasion is the reason.
    #[serde(default)]
    pub holiday: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CalendarSnapshot {
    #[serde(default)]
    pub valid: bool,
    #[serde(default)]
    pub jalali: Date,
    #[serde(default)]
    pub gregorian: Date,
    #[serde(default)]
    pub hijri: Date,
    #[serde(default)]
    pub jalali_month_name: String,
    #[serde(default)]
    pub hijri_month_name: String,
    #[serde(default)]
    pub occasions: Vec<Occasion>,
    #[serde(default)]
    pub holiday: bool,
}

const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn http_get_today() -> Option<String> {
    let url = "https://www.time.ir/today";
    let curl = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "10",
            "-A",
            USER_AGENT,
            "-H",
            "Accept: text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            "-H",
            "Accept-Language: fa-IR,fa;q=0.9,en;q=0.8",
            url,
        ])
        .output();
    if let Ok(out) = curl {
        if out.status.success() && !out.stdout.is_empty() && out.stdout.len() <= MAX_BODY_BYTES {
            return Some(String::from_utf8_lossy(&out.stdout).into_owned());
        }
    }
    let wget = Command::new("wget")
        .args([
            "-qO-",
            "--timeout=10",
            &format!("--user-agent={USER_AGENT}"),
            "--header=Accept-Language: fa-IR,fa;q=0.9,en;q=0.8",
            url,
        ])
        .output();
    if let Ok(out) = wget {
        if out.status.success() && !out.stdout.is_empty() && out.stdout.len() <= MAX_BODY_BYTES {
            return Some(String::from_utf8_lossy(&out.stdout).into_owned());
        }
    }
    None
}

fn fetch_today(requested_jalali: Date) -> Option<CalendarSnapshot> {
    let body = http_get_today()?;
    parse_today_page(&body, requested_jalali)
}

fn plausible(date: &Date) -> bool {
    date.year > 0 && (1..=12).contains(&date.month) && (1..=31).contains(&date.day)
}

fn read_cached_snapshot() -> Option<CalendarSnapshot> {
    let body = std::fs::read(platform::cache_file()).ok()?;
    if body.is_empty() || body.len() > MAX_BODY_BYTES {
        return None;
    }
    let snapshot: CalendarSnapshot = serde_json::from_slice(&body).ok()?;
    if !snapshot.valid || !plausible(&snapshot.gregorian) {
        return None;
    }
    Some(snapshot)
}

fn write_cached_snapshot(snapshot: &CalendarSnapshot) {
    if !snapshot.valid {
        return;
    }
    let Ok(json) = serde_json::to_string_pretty(snapshot) else {
        return;
    };
    let path = platform::cache_file();
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

#[derive(Default)]
struct State {
    started: bool,
    stop: bool,
    pending: bool,
    busy: bool,
    failures: u32,
    pending_date: Date,
    last_attempt: Option<Instant>,
    snapshot: CalendarSnapshot,
    worker: Option<std::thread::JoinHandle<()>>,
}

struct Inner {
    state: Mutex<State>,
    cond: Condvar,
}

pub struct CalendarService {
    inner: Arc<Inner>,
}

impl CalendarService {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State::default()),
                cond: Condvar::new(),
            }),
        }
    }

    pub fn start(&self) {
        let mut state = self.inner.state.lock().unwrap();
        if state.started {
            return;
        }
        state.started = true;
        state.stop = false;
        // Restores the cached data when it belongs to today, so a restart on
        // the same day neither downloads nor parses the page again.
        if let Some(cached) = read_cached_snapshot() {
            let gregorian = platform::local_today();
            let today_jalali =
                gregorian_to_jalali(gregorian.year, gregorian.month, gregorian.day);
            if cached.gregorian == gregorian && cached.jalali == today_jalali {
                state.snapshot = cached;
            }
        }
        let inner = Arc::clone(&self.inner);
        state.worker = Some(std::thread::spawn(move || worker_loop(inner)));
    }

    pub fn stop(&self) {
        let worker = {
            let mut state = self.inner.state.lock().unwrap();
            if !state.started || state.stop {
                return;
            }
            state.stop = true;
            self.inner.cond.notify_all();
            state.worker.take()
        };
        if let Some(handle) = worker {
            let _ = handle.join();
        }
        let mut state = self.inner.state.lock().unwrap();
        state.started = false;
    }

    pub fn request_today(&self) {
        let gregorian = platform::local_today();
        let today = gregorian_to_jalali(gregorian.year, gregorian.month, gregorian.day);
        if today.year == 0 {
            return;
        }

        let mut state = self.inner.state.lock().unwrap();
        if !state.started || state.stop {
            return;
        }
        if state.snapshot.valid && state.snapshot.jalali == today {
            return;
        }
        if (state.pending || state.busy) && state.pending_date == today {
            return;
        }
        let retry_delay = if state.failures > 0 {
            // Retry a failed request quickly at first (2s, 4s, ...) so a
            // network that comes up after login is picked up while the user
            // is hovering, then back off to the regular minute.
            let shift = (state.failures - 1).min(5);
            Duration::from_secs(2u64 << shift).min(Duration::from_secs(60))
        } else {
            Duration::from_secs(60)
        };
        if let Some(last) = state.last_attempt {
            if last.elapsed() < retry_delay {
                return;
            }
        }
        state.pending_date = today;
        state.pending = true;
        self.inner.cond.notify_one();
    }

    pub fn snapshot(&self) -> CalendarSnapshot {
        self.inner.state.lock().unwrap().snapshot.clone()
    }

    /// True while a request is queued or in flight, i.e. the UI may receive a
    /// snapshot change at any moment.
    pub fn is_pending(&self) -> bool {
        let state = self.inner.state.lock().unwrap();
        state.pending || state.busy
    }
}

impl Drop for CalendarService {
    fn drop(&mut self) {
        self.stop();
    }
}

fn worker_loop(inner: Arc<Inner>) {
    loop {
        let date = {
            let mut state = inner.state.lock().unwrap();
            loop {
                if state.stop {
                    return;
                }
                if state.pending {
                    break;
                }
                state = inner.cond.wait(state).unwrap();
            }
            let date = state.pending_date;
            state.pending = false;
            state.busy = true;
            state.last_attempt = Some(Instant::now());
            date
        };

        let result = fetch_today(date);
        if let Some(ref snapshot) = result {
            write_cached_snapshot(snapshot);
        }

        let mut state = inner.state.lock().unwrap();
        state.busy = false;
        if state.stop {
            return;
        }
        match result {
            Some(snapshot) => {
                state.snapshot = snapshot;
                state.failures = 0;
            }
            None => {
                state.failures += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_roundtrip_in_temp_dir() {
        // Point the cache at a scratch dir via the env override the platform
        // layer honours, then restore.
        let dir = std::env::temp_dir().join("segah-test-cache");
        let _ = std::fs::create_dir_all(&dir);
        let previous = std::env::var_os("SEGAH_STATE_DIR");
        std::env::set_var("SEGAH_STATE_DIR", &dir);
        let snapshot = CalendarSnapshot {
            valid: true,
            jalali: Date::new(1405, 9, 4),
            gregorian: Date::new(2026, 11, 25),
            hijri: Date::new(1448, 6, 14),
            jalali_month_name: "آذر".into(),
            hijri_month_name: String::new(),
            occasions: vec![Occasion {
                text: "رویداد".into(),
                url: "https://www.time.ir/event/1".into(),
                holiday: true,
            }],
            holiday: true,
        };
        write_cached_snapshot(&snapshot);
        let loaded = read_cached_snapshot().expect("cache loads");
        assert_eq!(loaded, snapshot);
        match previous {
            Some(v) => std::env::set_var("SEGAH_STATE_DIR", v),
            None => std::env::remove_var("SEGAH_STATE_DIR"),
        }
    }

    #[test]
    fn service_starts_and_stops_without_network() {
        let service = CalendarService::new();
        service.start();
        service.request_today();
        // Snapshot may be empty (offline in the test sandbox) but must never
        // block or panic.
        let _ = service.snapshot();
        let _ = service.is_pending();
        service.stop();
    }
}
