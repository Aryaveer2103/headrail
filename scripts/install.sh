#!/bin/sh
# Installs Perch for you only, in ~/.local. Needs no root.
#   ./install.sh              install
#   ./install.sh --uninstall  remove it again (your repos and settings stay)
# Set PREFIX to install somewhere else.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
prefix=${PREFIX:-$HOME/.local}
id=io.github.aryaveer2103.Perch
# Not "perch", because another app has a command with that name.
bin=$prefix/bin/perch-git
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

if [ "${1:-}" = --uninstall ]; then
    rm -f "$bin" "$desktop" "$share/metainfo/$id.metainfo.xml" \
        "$icons/scalable/apps/$id.svg" "$icons/symbolic/apps/$id-symbolic.svg"
    refresh
    echo "Perch is removed. Settings stay in ~/.config/perch."
    exit 0
fi
[ $# -eq 0 ] || { echo "usage: $0 [--uninstall]" >&2; exit 2; }

command -v git >/dev/null || { echo "Perch needs git. Install the package \"git\" first." >&2; exit 1; }
if ! "$here/perch" --version >/dev/null 2>&1; then
    echo "Perch cannot start here:" >&2
    "$here/perch" --version >&2 || true
    echo "It needs GTK 4.16 and libadwaita 1.6 or newer." >&2
    exit 1
fi
install -Dm755 "$here/perch" "$bin"
install -Dm644 "$here/data/perch.svg" "$icons/scalable/apps/$id.svg"
install -Dm644 "$here/data/perch-symbolic.svg" "$icons/symbolic/apps/$id-symbolic.svg"
install -Dm644 "$here/data/$id.metainfo.xml" "$share/metainfo/$id.metainfo.xml"
mkdir -p "$share/applications"
# The full path, so it starts even if ~/.local/bin is not in PATH.
sed "s|^Exec=perch-git |Exec=\"$bin\" |" "$here/data/$id.desktop" >"$desktop"
refresh
echo "Perch is installed. Look for it in your app menu, or run: $bin"
case ":$PATH:" in
    *":$prefix/bin:"*) ;;
    *) echo "To start it by typing \"perch-git\", add $prefix/bin to your PATH." ;;
esac
