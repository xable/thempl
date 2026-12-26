# Maintainer: your-name <your@email>
pkgname=thempl
pkgver=0.1.0
pkgrel=1
pkgdesc='Jinja2+YAML config templater with TUI'
arch=(x86_64 aarch64)
url='https://github.com/xable/thempl'
license=(MIT)
depends=(gcc-libs)
makedepends=(cargo)
# Pin the source archive to a commit so sha256sums can be verified.
_commit=e9738f884d7dec684e512f1b7cdf43cd69b74f6a
source=("$pkgname-$pkgver.tar.gz::https://github.com/xable/thempl/archive/$_commit.tar.gz")
sha256sums=('ff3e2dec42c77332790fbd32cfed91d34b292abcb236a4bc839cf0cd1a91f663')

build() {
    cd "$srcdir/$pkgname-$_commit"
    cargo build --release --locked
}

check() {
    cd "$srcdir/$pkgname-$_commit"
    cargo test --release --locked
}

package() {
    cd "$srcdir/$pkgname-$_commit"
    install -Dm755 target/release/$pkgname "$pkgdir/usr/bin/$pkgname"
    install -Dm644 README.md "$pkgdir/usr/share/doc/$pkgname/README.md"
    install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}
