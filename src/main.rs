//! Segah for Linux — Jalali, Gregorian and Hijri dates with today's
//! occasions in a small popover, preserving the Windows build's UI and UX.
//!
//! Usage:
//!   segah                  start the background daemon (or toggle the
//!                          popover when it is already running)
//!   segah --toggle         show/hide the date popover (bind this to a
//!                          keyboard shortcut, e.g. in GNOME Settings)
//!   segah --show           show the popover
//!   segah --hide           hide the popover
//!   segah --about          show the About card
//!   segah --exit           stop the background daemon
//!   segah --autostart on|off|status
//!   segah --render-popover out.png [--sample default|holiday|offline|many] [--scale N]
//!   segah --render-about out.png [--scale N]
//!
//! On X11 the popover also opens by hovering the panel clock for half a
//! second, exactly like on Windows. Wayland forbids watching the global
//! pointer, so there the tray icon click, `--toggle` and the control
//! commands above are the triggers.

mod app;
mod calendar;
mod content;
mod hover;
mod html_parse;
mod motion;
mod platform;
mod render;
mod service;
mod tray;

use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use calendar::Date;
use content::PopoverContent;
use render::{Rect, TextSys};
use service::Occasion;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
Segah — Jalali, Gregorian and Hijri dates with today's occasions

Usage:
  segah                    start the daemon (toggle the popover if running)
  segah --toggle           show or hide the date popover
  segah --show             show the date popover
  segah --hide             hide the date popover
  segah --about            show the About card
  segah --exit             stop the background daemon
  segah --autostart on|off|status
                           start-at-login entry (default: on, first run)
  segah --reveal           start the daemon and reveal the popover once
                           (same as the Windows build's --after-install)

  segah --render-popover <out.png> [--sample holiday|offline|many] [--scale N]
  segah --render-about <out.png> [--scale N]

Environment:
  SEGAH_CLOCK=x,y,w,h      override the clock rectangle (physical px)
  SEGAH_NO_TRAY=1          do not register a tray icon
  SEGAH_SOCKET=path        control socket path (default $XDG_RUNTIME_DIR/segah.sock)
  SEGAH_STATE_DIR=path     cache/config dir (default $XDG_CACHE_HOME/segah)

On X11 the popover opens by hovering the panel clock. On Wayland use the
tray icon or bind `segah --toggle` to a shortcut (GNOME Settings →
Keyboard → Custom Shortcuts).
";

#[derive(Debug, Clone)]
enum Command {
    Daemon { reveal: bool },
    Toggle,
    Show,
    Hide,
    About,
    Exit,
    Autostart(Option<String>),
    RenderPopover { out: String, sample: String, scale: f32 },
    RenderAbout { out: String, scale: f32 },
    Help,
    Version,
}

fn parse_args() -> Result<Command, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    let mut out: Option<String> = None;
    let mut sample = "default".to_string();
    let mut scale: f32 = 1.0;
    while i < args.len() {
        let arg = args[i].as_str();
        let mut take_value = |name: &str, i: &mut usize| -> Result<String, String> {
            if let Some(v) = arg.strip_prefix(&format!("{name}=")) {
                return Ok(v.to_string());
            }
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| format!("{name} needs a value"))
        };
        match arg {
            "--help" | "-h" => return Ok(Command::Help),
            "--version" | "-V" => return Ok(Command::Version),
            "--toggle" => return Ok(Command::Toggle),
            "--show" => return Ok(Command::Show),
            "--hide" => return Ok(Command::Hide),
            "--about" => return Ok(Command::About),
            "--exit" => return Ok(Command::Exit),
            "--reveal" | "--after-install" => return Ok(Command::Daemon { reveal: true }),
            "--autostart" => {
                let value = args.get(i + 1).filter(|v| !v.starts_with('-')).cloned();
                return Ok(Command::Autostart(value));
            }
            "--render-popover" => {
                let value = take_value("--render-popover", &mut i)?;
                out = Some(value);
            }
            "--render-about" => {
                let value = take_value("--render-about", &mut i)?;
                // Handled after the loop together with --scale/--sample.
                return Ok(finish_render(args, i, value, true));
            }
            "--sample" => {
                sample = take_value("--sample", &mut i)?;
            }
            "--scale" => {
                let v = take_value("--scale", &mut i)?;
                scale = v.parse().map_err(|_| "invalid --scale value".to_string())?;
            }
            other if other.starts_with("--render-popover=") => {
                out = Some(other["--render-popover=".len()..].to_string());
            }
            other if other.starts_with("--render-about=") => {
                return Ok(Command::RenderAbout {
                    out: other["--render-about=".len()..].to_string(),
                    scale,
                });
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }
    if let Some(out) = out {
        return Ok(Command::RenderPopover { out, sample, scale });
    }
    Ok(Command::Daemon { reveal: false })
}

/// Parses trailing `--scale` for `--render-about <out>` (order-independent).
fn finish_render(args: Vec<String>, mut i: usize, out: String, _about: bool) -> Command {
    let mut scale: f32 = 1.0;
    while i < args.len() {
        if args[i] == "--scale" {
            if let Some(v) = args.get(i + 1) {
                scale = v.parse().unwrap_or(1.0);
            }
        } else if let Some(v) = args[i].strip_prefix("--scale=") {
            scale = v.parse().unwrap_or(1.0);
        }
        i += 1;
    }
    Command::RenderAbout { out, scale }
}

fn send_remote(socket: &std::path::Path, word: &str) -> bool {
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return false;
    };
    let _ = writeln!(stream, "{word}");
    let _ = stream.flush();
    true
}

/// Outcome of trying to claim the control socket.
enum SocketClaim {
    /// We bound the socket and should run the daemon.
    Listener(UnixListener),
    /// A live instance answered; it has been sent `word`.
    AlreadyRunning,
}

fn claim_socket(socket: &std::path::Path, word: &str) -> SocketClaim {
    for _ in 0..3 {
        match UnixListener::bind(socket) {
            Ok(listener) => return SocketClaim::Listener(listener),
            Err(_) => {
                if send_remote(socket, word) {
                    return SocketClaim::AlreadyRunning;
                }
                // Stale socket file from a dead instance: remove and retry.
                if socket.exists() {
                    let _ = std::fs::remove_file(socket);
                }
            }
        }
    }
    // One last try to talk to whoever is there.
    let _ = send_remote(socket, word);
    SocketClaim::AlreadyRunning
}

fn run_daemon(socket: std::path::PathBuf, reveal: bool, show_about: bool) -> i32 {
    let listener = match claim_socket(&socket, "toggle") {
        SocketClaim::Listener(listener) => listener,
        SocketClaim::AlreadyRunning => return 0,
    };

    platform::ensure_default_autostart();
    let autostart_flag = Arc::new(AtomicBool::new(platform::autostart_enabled()));

    let event_loop = match winit::event_loop::EventLoop::<app::UserEvent>::with_user_event().build()
    {
        Ok(event_loop) => event_loop,
        Err(err) => {
            eprintln!("segah: could not create the event loop: {err}");
            return 1;
        }
    };
    let proxy = event_loop.create_proxy();
    let mut application = app::App::new(listener, autostart_flag, reveal, show_about, proxy);
    match event_loop.run_app(&mut application) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("segah: {err}");
            1
        }
    }
}

fn sample_content(sample: &str) -> PopoverContent {
    let mut content = PopoverContent {
        jalali: Date::new(1405, 9, 6),
        gregorian: Date::new(2026, 11, 27),
        hijri: Date::new(1448, 6, 16),
        has_hijri: true,
        jalali_month_name: "آذر".to_string(),
        gregorian_month_name: "نوامبر".to_string(),
        hijri_month_name: "جمادی‌الثانی".to_string(),
        weekday: "جمعه".to_string(),
        occasions: vec![
            Occasion {
                text: "درگذشت یوچین اونیل نمایشنامه‌نویس آمریکایی، برندهٔ جایزهٔ ادبیات نوبل سال ۱۹۵۳"
                    .to_string(),
                url: "https://www.time.ir/event/1".to_string(),
                holiday: false,
            },
            Occasion {
                text: "درگذشت ایدا لاولیس ریاضیدان انگلیسی، نخستین برنامه‌ساز رایانه".to_string(),
                url: String::new(),
                holiday: false,
            },
        ],
        holiday: false,
        holiday_known: true,
        from_api: true,
    };
    match sample {
        "holiday" => {
            content.holiday = true;
            content.occasions.insert(
                0,
                Occasion {
                    text: "روز نمونهٔ تعطیل رسمی".to_string(),
                    url: "https://www.time.ir/event/holiday".to_string(),
                    holiday: true,
                },
            );
        }
        "offline" => {
            content.from_api = false;
            content.holiday_known = false;
            content.occasions.clear();
        }
        "many" => {
            for n in 0..4 {
                content.occasions.push(Occasion {
                    text: format!("رویداد نمونهٔ شمارهٔ {} در فهرست مناسبت‌های امروز که نسبتاً طولانی است تا در صفحه دو خطه شود", n + 3),
                    url: String::new(),
                    holiday: n == 0,
                });
            }
            content.occasions[1].holiday = true;
        }
        _ => {}
    }
    content
}

fn render_sample_popover(out: &str, sample: &str, scale: f32) -> i32 {
    let mut ts = TextSys::new();
    let content = sample_content(sample);
    let clock = Rect::new(1200.0, 1040.0, 80.0, 36.0);
    let monitor = Rect::new(0.0, 0.0, 1280.0, 1080.0);
    let card = render::render_popover(&mut ts, &content, clock, monitor, scale, None, false);
    match card.pixmap.save_png(out) {
        Ok(()) => {
            println!(
                "wrote {out} ({}x{}, at {},{})",
                card.window_size.0, card.window_size.1, card.window_pos.0, card.window_pos.1
            );
            0
        }
        Err(err) => {
            eprintln!("segah: could not write {out}: {err:?}");
            1
        }
    }
}

fn render_sample_about(out: &str, scale: f32) -> i32 {
    let mut ts = TextSys::new();
    let anchor = Rect::new(1200.0, 1040.0, 80.0, 36.0);
    let monitor = Rect::new(0.0, 0.0, 1280.0, 1080.0);
    let card = render::render_about(&mut ts, anchor, monitor, scale, render::AboutTarget::None, false);
    match card.pixmap.save_png(out) {
        Ok(()) => {
            println!(
                "wrote {out} ({}x{}, at {},{})",
                card.window_size.0, card.window_size.1, card.window_pos.0, card.window_pos.1
            );
            0
        }
        Err(err) => {
            eprintln!("segah: could not write {out}: {err:?}");
            1
        }
    }
}

fn main() {
    std::process::exit(real_main());
}

fn real_main() -> i32 {
    let command = match parse_args() {
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("segah: {err}\n\n{HELP}");
            return 2;
        }
    };
    let socket = platform::socket_path();

    match command {
        Command::Help => {
            print!("{HELP}");
            0
        }
        Command::Version => {
            println!("segah {VERSION}");
            0
        }
        Command::Autostart(value) => match value.as_deref() {
            Some("on") | Some("true") | Some("1") => {
                if platform::set_autostart(true) { 0 } else { 1 }
            }
            Some("off") | Some("false") | Some("0") => {
                if platform::set_autostart(false) { 0 } else { 1 }
            }
            _ => {
                println!("{}", if platform::autostart_enabled() { "on" } else { "off" });
                0
            }
        },
        Command::RenderPopover { out, sample, scale } => render_sample_popover(&out, &sample, scale),
        Command::RenderAbout { out, scale } => render_sample_about(&out, scale),
        Command::Daemon { reveal } => run_daemon(socket, reveal, false),
        Command::Toggle => {
            if send_remote(&socket, "toggle") {
                0
            } else {
                // Not running yet: start the daemon with the popover up.
                run_daemon(socket, true, false)
            }
        }
        Command::Show => {
            if send_remote(&socket, "show") {
                0
            } else {
                run_daemon(socket, true, false)
            }
        }
        Command::About => {
            if send_remote(&socket, "about") {
                0
            } else {
                run_daemon(socket, false, true)
            }
        }
        Command::Hide => {
            let _ = send_remote(&socket, "hide");
            0
        }
        Command::Exit => {
            let _ = send_remote(&socket, "exit");
            0
        }
    }
}
