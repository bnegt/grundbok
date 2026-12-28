#!/bin/sh
# Bygger dist/grundbok_<version>_<arkitektur>.deb ur target/release. Kräver dpkg-deb och dpkg-shlibdeps.
# Bygg först: cargo build --release -p grundbok-server
set -eu
cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
arkitektur=$(dpkg --print-architecture)
bygge=$(mktemp -d)
trap 'rm -rf "$bygge"' EXIT
rot="$bygge/debian/grundbok"

install -Dm755 target/release/grundbok "$rot/usr/bin/grundbok"
install -Dm755 target/release/grundbok-server "$rot/usr/bin/grundbok-server"
install -Dm644 packaging/linux/grundbok.desktop "$rot/usr/share/applications/grundbok.desktop"
install -Dm644 clients/web/ikon.svg "$rot/usr/share/icons/hicolor/scalable/apps/grundbok.svg"
install -Dm644 LICENSE "$rot/usr/share/doc/grundbok/copyright"

# Vilken version av systembiblioteken programmen behöver
printf 'Source: grundbok\n\nPackage: grundbok\nArchitecture: any\n' > "$bygge/debian/control"
beror=$(cd "$bygge" && dpkg-shlibdeps -O debian/grundbok/usr/bin/grundbok debian/grundbok/usr/bin/grundbok-server | sed -n 's/^shlibs:Depends=//p')

mkdir "$rot/DEBIAN"
cat > "$rot/DEBIAN/control" <<SLUT
Package: grundbok
Version: $version
Architecture: $arkitektur
Maintainer: bnegt <bnegt@users.noreply.github.com>
Homepage: https://github.com/bnegt/grundbok
Depends: $beror, xdg-utils
Section: misc
Priority: optional
Description: Bokföring på den egna datorn
 Startas från programmenyn och visas i webbläsaren. Bokföringen ligger
 i ~/.local/share/grundbok och finns kvar när programmet tas bort.
SLUT
mkdir -p dist
dpkg-deb --root-owner-group --build "$rot" "dist/grundbok_${version}_${arkitektur}.deb"
