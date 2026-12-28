#!/bin/sh
# Builds the release and packs it into dist/.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
name=headrail-$version-$(uname -m)-linux
# Rust writes the paths of source files into the program. Leave out where this
# computer keeps them, because they contain the user's name.
cargo_home=${CARGO_HOME:-$HOME/.cargo}
export RUSTFLAGS="--remap-path-prefix=$PWD=headrail --remap-path-prefix=$cargo_home=cargo --remap-path-prefix=$(rustc --print sysroot)=rust"
export CARGO_TARGET_DIR=target/package
cargo build --release --locked -p headrail
if grep -qaF "$HOME/" "$CARGO_TARGET_DIR/release/headrail"; then
    echo "the program still contains $HOME" >&2
    exit 1
fi
rm -rf "dist/$name"
mkdir -p "dist/$name/data"
cp target/package/release/headrail scripts/install.sh LICENSE README.md CHANGELOG.md "dist/$name/"
cp data/*.desktop data/*.metainfo.xml data/icons/scalable/apps/headrail.svg data/icons/symbolic/apps/headrail-symbolic.svg "dist/$name/data/"
chmod 755 "dist/$name/headrail" "dist/$name/install.sh"
# Same content, same archive.
tar -C dist --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$(git log -1 --format=%ct)" -czf "dist/$name.tar.gz" "$name"
rm -rf "dist/$name"
(cd dist && sha256sum "$name.tar.gz" >"$name.tar.gz.sha256")
ls -l "dist/$name.tar.gz"
