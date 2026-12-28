#!/bin/sh
# Installs Headrail for you only, in ~/.local. Needs no root.
#   ./install.sh              install
#   ./install.sh --uninstall  remove it again (your repos and settings stay)
#   ./install.sh --remove-perch  remove Perch, as Headrail was called before
# Set PREFIX to install somewhere else.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
prefix=${PREFIX:-$HOME/.local}
id=io.github.aryaveer2103.Headrail
bin=$prefix/bin/headrail
share=$prefix/share
desktop=$share/applications/$id.desktop
icons=$share/icons/hicolor

refresh() {
    # Not every system has these, and nothing breaks without them.
    update-desktop-database -q "$share/applications" 2>/dev/null || true
    # Only if there is a cache already: a new one would hide icons added later.
    if [ -f "$icons/icon-theme.cache" ]; then
        gtk4-update-icon-cache -q -t "$icons" 2>/dev/null || true
    fi
}

remove() { # program, id
    rm -f "$1" "$share/applications/$2.desktop" "$share/metainfo/$2.metainfo.xml" \
        "$icons/scalable/apps/$2.svg" "$icons/symbolic/apps/$2-symbolic.svg"
    refresh
}

if [ "${1:-}" = --remove-perch ]; then
    # Only these files. Another app called Perch has other ones.
    remove "$prefix/bin/perch-git" io.github.aryaveer2103.Perch
    echo "Perch is removed. Its settings and your checkpoints stay."
    exit 0
fi
if [ "${1:-}" = --uninstall ]; then
    remove "$bin" "$id"
    echo "Headrail is removed. Settings stay in ~/.config/headrail."
    exit 0
fi
[ $# -eq 0 ] || { echo "usage: $0 [--uninstall | --remove-perch]" >&2; exit 2; }

command -v git >/dev/null || { echo "Headrail needs git. Install the package \"git\" first." >&2; exit 1; }
if ! "$here/headrail" --version >/dev/null 2>&1; then
    echo "Headrail cannot start here:" >&2
    "$here/headrail" --version >&2 || true
    echo "It needs GTK 4.16 and libadwaita 1.6 or newer." >&2
    exit 1
fi
install -Dm755 "$here/headrail" "$bin"
install -Dm644 "$here/data/headrail.svg" "$icons/scalable/apps/$id.svg"
install -Dm644 "$here/data/headrail-symbolic.svg" "$icons/symbolic/apps/$id-symbolic.svg"
install -Dm644 "$here/data/$id.metainfo.xml" "$share/metainfo/$id.metainfo.xml"
mkdir -p "$share/applications"
# The full path, so it starts even if ~/.local/bin is not in PATH.
sed "s|^Exec=headrail |Exec=\"$bin\" |" "$here/data/$id.desktop" >"$desktop"
refresh
echo "Headrail is installed. Look for it in your app menu, or run: $bin"
if [ -e "$prefix/bin/perch-git" ]; then
    echo "Perch, the old name of this app, is still installed. Remove it with: $0 --remove-perch"
fi
case ":$PATH:" in
    *":$prefix/bin:"*) ;;
    *) echo "To start it by typing \"headrail\", add $prefix/bin to your PATH." ;;
esac
