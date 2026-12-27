# Maintainer: Segah contributors
pkgname=segah
pkgver=2.0.0
pkgrel=1
pkgdesc="Jalali, Gregorian and Hijri dates with today's occasions in a small popover (Linux port of the Windows Segah widget)"
arch=('x86_64')
url="https://github.com/AliNazari362/segah-in-linux"
license=('MIT')
# curl fetches time.ir once a day (cached afterwards); xdg-open opens links.
# wayland/libxcb/libxkbcommon are the window-system libraries winit links to;
# none of them is tied to a particular desktop environment.
depends=('curl' 'xdg-utils' 'hicolor-icon-theme' 'wayland' 'libxcb' 'libxkbcommon')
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
}
