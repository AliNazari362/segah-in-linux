# Segah — سه‌گاه (Linux)

سه‌گاه نرم‌افزاری سبک است که تاریخ خورشیدی، قمری و میلادی را به‌همراه مناسبت‌ها و تعطیلات رسمی روز جاری نشان می‌دهد. داده‌ها از سایتِ [time.ir](https://time.ir) گرفته می‌شوند و در نبودِ شبکه، تاریخ‌ها به‌صورت محلی محاسبه می‌شوند.

This repository is the **Linux rewrite in Rust** of the original Windows
taskbar widget. The UI and UX are preserved — the same milky-white card, the
same Persian typography (embedded Vazirmatn UI), the same hover delay,
fade/slide motion and About card — but the implementation is desktop-
environment independent: no GNOME/KDE/Xfce-specific libraries are used, so
it runs the same way on any Linux desktop.

<p align="center">
  <img src="demo.png" alt="Segah popover (Windows original)" width="720">
</p>

## How it behaves on Linux

There is exactly one place where Linux differs from Windows, and it is forced
by the platforms rather than by choice:

* **X11 sessions (any desktop):** Segah watches the pointer and infers the
  panel clock from the panel advertised through `_NET_WM_STRUT_PARTIAL`
  (GNOME's top-bar clock is centred, others sit at the panel's right end).
  Hovering it for 500 ms opens the popover above it, just like on Windows;
  moving away closes it, clicking the clock still opens your desktop's own
  calendar, and clicking elsewhere dismisses the cards at once.
* **Wayland sessions:** compositors deliberately expose no global pointer
  position and no other windows' geometry to clients, so a client app cannot
  detect hovering over the panel clock by itself — that part of the Windows
  behaviour is protocol-forbidden on Wayland, not skipped. The popover is
  shown/hidden by:
  * clicking the tray icon (KDE/Xfce natively; GNOME needs the
    [AppIndicator extension](https://extensions.gnome.org/extension/615/appindicator-support/) — GNOME intentionally has no tray otherwise),
  * running `segah --toggle` — bind it to a keyboard shortcut, e.g.
    *GNOME Settings → Keyboard → Custom Shortcuts → Add* with command
    `segah --toggle`,
  * or launching **Segah** from your app grid (its desktop entry toggles).

  On **GNOME/Wayland** there is one legitimate way to get the original
  hover behaviour back: the optional extension in
  `packaging/gnome-extension/` watches the clock actor inside the shell
  (500 ms steady-hover delay, click left to GNOME's calendar, card placed
  right against the clock). Install it with:

  ```bash
  cp -r packaging/gnome-extension/segah-clock-hover@alinazari362.github.io \
      ~/.local/share/gnome-shell/extensions/
  gnome-extensions enable segah-clock-hover@alinazari362.github.io
  # then log out and back in once (Wayland cannot restart the shell in place)
  ```

  It is a no-op on X11 (where Segah hovers natively) and no-op on other
  desktops; the daemon itself stays desktop-independent. On wlroots/KDE
  Wayland compositors the toggle window is placed by the compositor
  (clients may not position toplevels on Wayland; GNOME/Mutter likewise
  does not implement `wlr-layer-shell`, so there is no client-side way to
  anchor the card there without the extension above).

Everything else is identical: one background daemon, single instance,
fetch-once-per-day from time.ir with an on-disk cache, and the local
Jalali/Gregorian/Hijri fallback with the offline note when the network or
the site is unavailable.

## Build (Arch Linux)

```bash
sudo pacman -S --needed rust cargo curl xdg-utils hicolor-icon-theme \
  wayland libxcb libxkbcommon libxkbcommon-x11 git
git clone https://github.com/AliNazari362/segah-in-linux.git
cd segah-in-linux
cargo build --release
sudo install -Dm755 target/release/segah /usr/bin/segah
sudo install -Dm644 resources/segah.png /usr/share/pixmaps/segah.png
sudo install -Dm644 packaging/segah.desktop /usr/share/applications/segah.desktop
```

Or with the provided PKGBUILD:

```bash
makepkg -si
```

Run `segah` once (it enables start-at-login on first run, like the Windows
build; turn it off any time with `segah --autostart off` or the tray menu).

On other distributions you need a Rust toolchain plus the usual winit
runtime libraries (`libwayland-client`, `libxcb`, `libxkbcommon`), `curl`
and `xdg-utils`.

## Usage

| Command | Effect |
| --- | --- |
| `segah` | start the daemon; toggle the popover if already running |
| `segah --toggle` | show/hide the popover |
| `segah --show` / `--hide` | show / hide the popover |
| `segah --about` | show the About card |
| `segah --exit` | stop the daemon |
| `segah --autostart on\|off\|status` | start-at-login entry (XDG autostart, works in every desktop) |
| `segah --render-popover out.png [--sample holiday\|offline\|many] [--scale N]` | render the card to a PNG (used by CI for visual checks) |
| `segah --render-about out.png` | render the About card to a PNG |

Environment variables:

| Variable | Meaning |
| --- | --- |
| `SEGAH_CLOCK=x,y,w,h` | override the clock rectangle on X11 (physical px), for exotic panel layouts |
| `SEGAH_NO_TRAY=1` | do not register a tray icon |
| `SEGAH_SOCKET=…` | control socket path (default `$XDG_RUNTIME_DIR/segah.sock`) |
| `SEGAH_STATE_DIR=…` | cache directory (default `$XDG_CACHE_HOME/segah/`; holds `today.json`) |

## Design notes

* **No desktop-environment libraries.** Windowing is `winit` (X11 and
  Wayland), drawing is `tiny-skia`, text is `cosmic-text` (HarfBuzz shaping
  for Persian) with the same embedded Vazirmatn UI font as the Windows
  build, tray is StatusNotifierItem over D-Bus (`ksni`), and the page is
  downloaded with the system `curl` — the analogue of WinHTTP.
* **Efficient:** on Wayland the daemon sleeps in the event loop and only
  wakes for input, tray clicks, the socket, or animation frames. On X11 it
  polls the pointer 20×/s with a single `QueryPointer` round-trip (panel
  geometry is re-read at most once a second). time.ir is fetched at most
  once a day (disk-cached JSON, exponential retry backoff on failure).
* The calendar arithmetic, the time.ir HTML parser, the popover layout
  measurements and the card motion are direct ports of the original C++
  (`src/calendar/`, `src/ui/tooltip_window.cpp`, `src/graphics/`), so dates
  and pixels match the Windows widget.

## The original Windows implementation

The C++ sources are kept untouched in this tree (`src/**/*.cpp`,
`xmake.lua`, `resources/app.rc`) for reference and Windows builds:

* Windows 11, Visual Studio Build Tools (Desktop development with C++, MSVC x64),
  [xmake](https://xmake.io) 3+:

```powershell
xmake
# build\windows\x64\release
```

(For the signed/unsigned installer notes from the original project, see the
git history of the upstream Windows repository.)

## Credits

* Vazirmatn typeface by the late Saber Rastikerdar — embedded font.
* [time.ir](https://www.time.ir) for calendar data and occasions.
* Original Windows app by [Ayub Kokabi](https://github.com/ayub-kokabi) (سیدایوب کوکبی); this Rust port aims to preserve its UI/UX faithfully on Linux.
