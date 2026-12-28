#!/bin/sh
# Installs and removes Headrail in an empty folder where Perch, as it was called
# before, is installed, and another app called Perch too. Nothing of those may
# change until somebody asks for it.
set -eu
cd "$(dirname "$0")/.."
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
id=$(sed -n 's/^pub const APP_ID: &str = "\(.*\)";/\1/p' crates/headrail/src/main.rs)
mkdir -p "$t/pack/data" "$t/home/bin" "$t/home/share/perch"
cp scripts/install.sh "$t/pack/"
cp data/*.desktop data/*.metainfo.xml data/icons/scalable/apps/headrail.svg data/icons/symbolic/apps/headrail-symbolic.svg "$t/pack/data/"
printf '#!/bin/sh\necho headrail 0\n' >"$t/pack/headrail"
chmod 755 "$t/pack/headrail" "$t/pack/install.sh"
echo other >"$t/home/share/perch/perch"
ln -s "$t/home/share/perch/perch" "$t/home/bin/perch"
all() { (cd "$t/home" && find . ! -type d ! -name "*.cache" | sort | while read -r f; do echo "$f $(readlink "$f" || true) $(cksum <"$f")"; done); }
other=$(all)
# What the install.sh of Perch 0.1.0-alpha made.
old=io.github.aryaveer2103.Perch
for f in bin/perch-git share/applications/$old.desktop share/metainfo/$old.metainfo.xml \
    share/icons/hicolor/scalable/apps/$old.svg share/icons/hicolor/symbolic/apps/$old-symbolic.svg; do
    mkdir -p "$(dirname "$t/home/$f")"
    echo old >"$t/home/$f"
done
before=$(all)
PREFIX=$t/home "$t/pack/install.sh" >"$t/said"
grep -q -- "--remove-perch" "$t/said"
[ "$("$t/home/bin/headrail")" = "headrail 0" ]
grep -qxF "Exec=\"$t/home/bin/headrail\" %U" "$t/home/share/applications/$id.desktop"
[ "$(all | grep -vi headrail)" = "$before" ]
PREFIX=$t/home "$t/pack/install.sh" --uninstall >/dev/null
[ "$(all)" = "$before" ] || { echo "install and uninstall left something behind:"; all; exit 1; }
PREFIX=$t/home "$t/pack/install.sh" --remove-perch >/dev/null
[ "$(all)" = "$other" ] || { echo "removing Perch left or took something:"; all; exit 1; }
PREFIX=$t/home "$t/pack/install.sh" >"$t/said"
! grep -q -- "--remove-perch" "$t/said"
echo "install test ok"
