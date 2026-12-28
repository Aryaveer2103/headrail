#!/bin/sh
# Installs and removes Perch in an empty folder where another program called
# "perch" is already at home. Nothing of the other one may change.
set -eu
cd "$(dirname "$0")/.."
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
id=$(sed -n 's/^pub const APP_ID: &str = "\(.*\)";/\1/p' crates/perch/src/main.rs)
mkdir -p "$t/pack/data" "$t/home/bin" "$t/home/share/perch"
cp scripts/install.sh "$t/pack/"
cp data/*.desktop data/*.metainfo.xml data/icons/scalable/apps/perch.svg data/icons/symbolic/apps/perch-symbolic.svg "$t/pack/data/"
printf '#!/bin/sh\necho perch 0\n' >"$t/pack/perch"
chmod 755 "$t/pack/perch" "$t/pack/install.sh"
echo other >"$t/home/share/perch/perch"
ln -s "$t/home/share/perch/perch" "$t/home/bin/perch"
all() { (cd "$t/home" && find . ! -type d ! -name "*.cache" | sort | while read -r f; do echo "$f $(readlink "$f" || true) $(cksum <"$f")"; done); }
before=$(all)
PREFIX=$t/home "$t/pack/install.sh" >/dev/null
[ "$("$t/home/bin/perch-git")" = "perch 0" ]
grep -qxF "Exec=\"$t/home/bin/perch-git\" %U" "$t/home/share/applications/$id.desktop"
[ "$(cat "$t/home/bin/perch")" = other ]
PREFIX=$t/home "$t/pack/install.sh" --uninstall >/dev/null
[ "$(all)" = "$before" ] || { echo "install and uninstall left something behind:"; all; exit 1; }
echo "install test ok"
