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

use std::path::{Path, PathBuf};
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

fn read_cached_snapshot(path: &Path) -> Option<CalendarSnapshot> {
    let body = std::fs::read(path).ok()?;
    if body.is_empty() || body.len() > MAX_BODY_BYTES {
        return None;
    }
    let snapshot: CalendarSnapshot = serde_json::from_slice(&body).ok()?;
    if !snapshot.valid || !snapshot.gregorian.is_valid() {
        return None;
    }
    Some(snapshot)
}

fn write_cached_snapshot(path: &Path, snapshot: &CalendarSnapshot) {
    if !snapshot.valid {
        return;
    }
    let Ok(json) = serde_json::to_string_pretty(snapshot) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, path);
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
}

struct Inner {
    state: Mutex<State>,
    cond: Condvar,
    fetch: Fetch,
    cache: PathBuf,
}

/// Downloads and parses the page for a Jalali date.
type Fetch = Box<dyn Fn(Date) -> Option<CalendarSnapshot> + Send + Sync>;

pub struct CalendarService {
    inner: Arc<Inner>,
}

impl CalendarService {
    pub fn new() -> Self {
        Self::with_source(Box::new(fetch_today), platform::cache_file())
    }

    fn with_source(fetch: Fetch, cache: PathBuf) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State::default()),
                cond: Condvar::new(),
                fetch,
                cache,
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
        if let Some(cached) = read_cached_snapshot(&self.inner.cache) {
            if cached.gregorian == platform::local_today() {
                state.snapshot = cached;
            }
        }
        let inner = Arc::clone(&self.inner);
        std::thread::spawn(move || worker_loop(inner));
    }

    /// Asks the worker to exit. It is not joined: a download in flight may
    /// take many seconds and must not delay quitting.
    pub fn stop(&self) {
        let mut state = self.inner.state.lock().unwrap();
        state.stop = true;
        self.inner.cond.notify_all();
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
        if state.snapshot.valid && state.snapshot.gregorian == gregorian {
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

        let result = (inner.fetch)(date);
        if let Some(ref snapshot) = result {
            write_cached_snapshot(&inner.cache, snapshot);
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("segah-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("today.json")
    }

    fn snapshot_for(gregorian: Date) -> CalendarSnapshot {
        CalendarSnapshot {
            valid: true,
            // Deliberately unlike the local conversion.
            jalali: Date::new(1400, 1, 1),
            gregorian,
            occasions: vec![Occasion {
                text: "رویداد".into(),
                url: "https://www.time.ir/event/1".into(),
                holiday: true,
            }],
            holiday: true,
            ..Default::default()
        }
    }

    fn wait_until(condition: impl Fn() -> bool) {
        let start = Instant::now();
        while !condition() {
            assert!(start.elapsed() < Duration::from_secs(5), "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn fetches_once_then_serves_the_cache() {
        let cache = scratch("fetch");
        let calls = Arc::new(AtomicUsize::new(0));
        let start = |calls: Arc<AtomicUsize>| {
            let service = CalendarService::with_source(
                Box::new(move |_| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Some(snapshot_for(platform::local_today()))
                }),
                cache.clone(),
            );
            service.start();
            service.request_today();
            service
        };

        let first = start(Arc::clone(&calls));
        wait_until(|| first.snapshot().valid);
        first.request_today();
        assert!(!first.is_pending());

        let second = start(Arc::clone(&calls));
        assert_eq!(second.snapshot(), first.snapshot());
        assert!(!second.is_pending());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn failure_leaves_the_snapshot_empty() {
        let service = CalendarService::with_source(Box::new(|_| None), scratch("fail"));
        service.start();
        service.request_today();
        wait_until(|| !service.is_pending());
        assert!(!service.snapshot().valid);
    }

    #[test]
    fn stop_does_not_wait_for_a_slow_download() {
        let service = CalendarService::with_source(
            Box::new(|_| {
                std::thread::sleep(Duration::from_secs(30));
                None
            }),
            scratch("slow"),
        );
        service.start();
        service.request_today();
        std::thread::sleep(Duration::from_millis(50));
        let start = Instant::now();
        service.stop();
        drop(service);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn damaged_cache_is_ignored() {
        let cache = scratch("damaged");
        std::fs::write(&cache, b"{not json").unwrap();
        assert!(read_cached_snapshot(&cache).is_none());
        write_cached_snapshot(&cache, &snapshot_for(Date::new(2026, 11, 25)));
        assert!(read_cached_snapshot(&cache).is_some());
    }
}
