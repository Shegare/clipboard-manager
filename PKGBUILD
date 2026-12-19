pkgname=clipboard-manager
pkgver=0.1.0
pkgrel=1
pkgdesc='Local clipboard history for Wayland'
arch=('x86_64')
url='https://github.com/Shegare/clipboard-manager'
license=('GPL-3.0-or-later')
depends=('fontconfig' 'glibc' 'libgcc' 'libxkbcommon' 'sqlite' 'ttf-font' 'wayland')
makedepends=('cargo')
options=('!debug')

# Build from the project checkout. GitHub Actions checks out the release tag.
prepare() {
    cd "$startdir"
    cargo fetch --locked --target "$CARCH-unknown-linux-gnu"
}

build() {
    cd "$startdir"
    cargo build --frozen --release --target-dir "$srcdir/target"
}

check() {
    cd "$startdir"
    cargo test --frozen --release --target-dir "$srcdir/target"
}

package() {
    install -Dm755 "$srcdir/target/release/$pkgname" "$pkgdir/usr/bin/$pkgname"
    install -Dm644 "$startdir/config.example.toml" "$pkgdir/usr/share/doc/$pkgname/config.example.toml"
}
