# Maintainer: Segah contributors
pkgname=segah
pkgver=2.0.0
pkgrel=1
pkgdesc="Jalali, Gregorian and Hijri dates with today's occasions in a small popover (Linux port of the Windows Segah widget)"
arch=('x86_64')
url="https://github.com/AliNazari362/segah-in-linux"
license=('MIT')
# curl fetches time.ir once a day (cached afterwards); xdg-open opens links.
# wayland/libxcb/libxkbcommon(-x11) are the window-system libraries winit
# links to (the -x11 part is dlopen'ed by winit's X11 backend);
# none of them is tied to a particular desktop environment.
depends=('curl' 'xdg-utils' 'hicolor-icon-theme' 'wayland' 'libxcb' 'libxkbcommon' 'libxkbcommon-x11')
makedepends=('rust' 'cargo' 'git')
source=("git+https://github.com/AliNazari362/segah-in-linux.git#tag=v$pkgver")
sha256sums=('SKIP')

build() {
  cd "$pkgname-$pkgver"
  cargo build --release
}

package() {
  cd "$pkgname-$pkgver"
  install -Dm755 target/release/segah "$pkgdir/usr/bin/segah"
  install -Dm644 resources/segah.png "$pkgdir/usr/share/pixmaps/segah.png"
  install -Dm644 packaging/segah.desktop "$pkgdir/usr/share/applications/segah.desktop"
  # Optional GNOME/Wayland clock-hover helper (no-op on X11/other desktops).
  local ext="packaging/gnome-extension/segah-clock-hover@alinazari362.github.io"
  install -Dm644 "$ext/metadata.json" "$pkgdir/usr/share/gnome-shell/extensions/segah-clock-hover@alinazari362.github.io/metadata.json"
  install -Dm644 "$ext/extension.js" "$pkgdir/usr/share/gnome-shell/extensions/segah-clock-hover@alinazari362.github.io/extension.js"
}
