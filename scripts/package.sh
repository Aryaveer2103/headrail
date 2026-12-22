#!/bin/sh
# Builds the release and packs it into dist/.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
name=perch-$version-$(uname -m)-linux
cargo build --release --locked -p perch
rm -rf "dist/$name"
mkdir -p "dist/$name/data"
cp target/release/perch scripts/install.sh LICENSE README.md CHANGELOG.md "dist/$name/"
cp data/*.desktop data/*.metainfo.xml data/icons/scalable/apps/perch.svg data/icons/symbolic/apps/perch-symbolic.svg "dist/$name/data/"
chmod 755 "dist/$name/perch" "dist/$name/install.sh"
# Same content, same archive.
tar -C dist --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$(git log -1 --format=%ct)" -czf "dist/$name.tar.gz" "$name"
rm -rf "dist/$name"
(cd dist && sha256sum "$name.tar.gz" >"$name.tar.gz.sha256")
ls -l "dist/$name.tar.gz"
