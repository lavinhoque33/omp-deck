#!/bin/sh
# Builds dist/omp-deck-<version>-x86_64-linux.tar.gz from the GUI, host and gateway binaries.
# First run: cargo build --release --bins --manifest-path crates/omp-deck-gpui/Cargo.toml
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

version=${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)}
release=crates/omp-deck-gpui/target/release
bin=$release/omp-deck
host=$release/omp-deck-host
gateway=$release/omp-deck-gateway
for executable in "$bin" "$host" "$gateway"; do
    [ -x "$executable" ] || { echo "build-tarball: $executable missing; build the GPUI desktop and helpers first" >&2; exit 1; }
done

name="omp-deck-$version-x86_64-linux"
stage="dist/$name"
rm -rf "$stage"
mkdir -p "$stage/icons"
install -m 0755 "$bin" "$stage/omp-deck"
strip "$stage/omp-deck" 2>/dev/null || true
install -m 0755 "$host" "$stage/omp-deck-host"
strip "$stage/omp-deck-host" 2>/dev/null || true
install -m 0755 "$gateway" "$stage/omp-deck-gateway"
strip "$stage/omp-deck-gateway" 2>/dev/null || true
install -m 0644 packaging/omp-deck.desktop "$stage/omp-deck.desktop"
install -m 0644 packaging/icons/omp-deck.svg "$stage/icons/omp-deck.svg"
for png in packaging/icons/omp-deck-*.png; do
    install -m 0644 "$png" "$stage/icons/"
done
install -m 0755 packaging/install.sh "$stage/install.sh"
install -m 0644 LICENSE-MIT LICENSE-APACHE README.md "$stage/"
# Bundled third-party notices sit next to the project licenses.
mkdir -p "$stage/licenses"
install -m 0644 crates/omp-deck/assets/fonts/UI-FONTS-OFL.txt \
    crates/omp-deck/assets/fonts/NerdFonts-LICENSE.txt \
    crates/omp-deck/assets/fonts/Twemoji-LICENSE.txt \
    crates/omp-deck/assets/fonts/lucide-LICENSE.txt "$stage/licenses/"

tar -C dist --owner=0 --group=0 --sort=name -czf "dist/$name.tar.gz" "$name"
echo "dist/$name.tar.gz"
