# Segah — سه‌گاه

<div dir="rtl">

سه‌گاه تاریخ خورشیدی، میلادی و قمریِ امروز را همراه با مناسبت‌ها و تعطیلات رسمی در یک کارت کوچک نشان می‌دهد.

</div>

Segah shows today's Persian (Jalali), Gregorian and Hijri dates, with the day's
occasions and official holidays, in a small popover. It is written in Rust for
**Arch Linux with GNOME on Wayland**, and also works in X11 sessions. It is a
rewrite of [Ayub Kokabi](https://github.com/ayub-kokabi)'s Windows taskbar widget.

<p align="center">
  <img src="docs/popover.png" alt="The popover, rendered with sample data" width="360">
</p>

## Install (Arch Linux)

```bash
sudo pacman -S --needed base-devel git
git clone https://github.com/AliNazari362/segah-in-linux.git
cd segah-in-linux/packaging/arch
makepkg -si
```

Then run `segah` once. This starts the background daemon and enables start at
login (`segah --autostart off` turns it off).

## Set up on GNOME

GNOME Wayland does not let an application watch the pointer over the top bar,
so choose one or more of these ways to open the popover.

**Hover over the clock** (closest to the Windows original), using the bundled
GNOME Shell extension. Log out and in once after installing the package, then:

```bash
gnome-extensions enable segah-clock-hover@alinazari362.github.io
```

The card opens after the pointer rests on the clock for half a second, and
stays while the pointer is on it. Clicking the clock still opens GNOME's calendar.

**Keyboard shortcut.** In *Settings → Keyboard → View and Customize Shortcuts →
Custom Shortcuts*, add the command `segah --toggle`.

**Tray icon.** GNOME needs the AppIndicator extension:

```bash
sudo pacman -S gnome-shell-extension-appindicator
gnome-extensions enable appindicatorsupport@rgcjonas.gmail.com
```

Log out and in, then choose *Show dates* from the icon's menu.

In an X11 session no extension is needed: Segah finds the panel and opens on
hover by itself.

## Commands

| Command | Effect |
| --- | --- |
| `segah` | Start the daemon, or toggle the popover if it is running |
| `segah --toggle` / `--show` / `--hide` | Control the popover |
| `segah --about` | Show the About card |
| `segah --exit` | Stop the daemon |
| `segah --autostart on\|off\|status` | Manage start at login |
| `segah --render-popover out.png [--sample holiday\|offline\|many] [--scale N]` | Draw the popover with sample data |
| `segah --render-about out.png [--scale N]` | Draw the About card |

| Environment variable | Meaning |
| --- | --- |
| `SEGAH_CLOCK=x,y,w,h` | Clock rectangle in pixels, for unusual panel layouts |
| `SEGAH_NO_TRAY=1` | Do not register a tray icon |
| `SEGAH_SOCKET` | Control socket (default `$XDG_RUNTIME_DIR/segah.sock`) |
| `SEGAH_STATE_DIR` | Cache directory (default `$XDG_CACHE_HOME/segah`) |

## Data and accuracy

Today's data comes from [time.ir](https://www.time.ir) and is cached for the
day. Without it the card calculates the dates locally and says so: the Jalali
date uses the arithmetic 33-year cycle, the Hijri date uses the tabular calendar
and **can differ from the official one by a day**, and no occasions or holidays
are shown.

## Why XWayland

A native Wayland window cannot choose its position, and the windowing library
used here (`winit`) cannot hide one. Segah therefore draws through XWayland,
which GNOME starts on demand. With fractional scaling the card may look
slightly soft.

## Development

```bash
sudo pacman -S --needed rust pkgconf dbus libxkbcommon-x11 xorg-server-xvfb xdotool
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
xvfb-run -a -s "-screen 0 1280x800x24" scripts/smoke-test.sh
```

The unit tests cover calendar conversion, the time.ir parser, caching,
text rendering and argument parsing. `tests/cli.rs` runs the binary,
and `scripts/smoke-test.sh` checks that the window really appears and disappears.

| Path | Contents |
| --- | --- |
| `src/app.rs` | Window events and hover state |
| `src/render.rs`, `src/present.rs`, `src/motion.rs` | Drawing, X11 output, animation |
| `src/calendar.rs`, `src/content.rs` | Date conversion and card content |
| `src/service.rs`, `src/html_parse.rs` | Download, cache, page parsing |
| `src/hover.rs`, `src/tray.rs` | X11 panel detection, tray icon |
| `packaging/` | Arch package, desktop entry, GNOME extension |

The original C++ sources (`src/**/*.cpp`, `xmake.lua`, `resources/*.rc`) are
kept for reference and are not part of the Linux build.

## Known limits

- The GNOME extension has not yet been tested in a running GNOME Shell.
- The parser is tested against a sample page, not the live site. If occasions
  never appear, the page layout has probably changed.

## Credits

- [Vazirmatn](https://github.com/rastikerdar/vazirmatn) typeface by the late Saber Rastikerdar
- [time.ir](https://www.time.ir) for calendar data
- [Ayub Kokabi](https://github.com/ayub-kokabi) (سیدایوب کوکبی), author of the original Windows app
