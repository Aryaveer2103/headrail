#!/bin/sh
# Puts your GitHub name into the app id and the links. Run it once, before the
# first release:  scripts/set-id.sh YOUR_GITHUB_NAME
set -eu
cd "$(dirname "$0")/.."
owner=${1:?usage: scripts/set-id.sh YOUR_GITHUB_NAME}
case $owner in
    -* | *[!A-Za-z0-9-]*) echo "\"$owner\" is not a GitHub name." >&2; exit 1 ;;
esac
# An id may not have dashes, or start a part with a digit.
part=$(printf %s "$owner" | tr 'A-Z-' 'a-z_' | sed 's/^\([0-9]\)/_\1/')
old_id=$(sed -n 's/^pub const APP_ID: &str = "\(.*\)";/\1/p' crates/perch/src/main.rs)
old_dev=${old_id%.Perch}
old_url=$(sed -n 's|.*type="homepage">https://github.com/\(.*\)</url>|\1|p' data/*.metainfo.xml)
new_id=io.github.$part.Perch
for f in $(git ls-files | grep -v '^scripts/set-id.sh$\|\.png$\|\.gif$\|\.mp4$'); do
    if grep -qF -e "$old_dev" -e "$old_url" "$f"; then
        sed -i "s|$old_dev|io.github.$part|g; s|github.com/$old_url|github.com/$owner/perch|g; s|githubusercontent.com/$old_url|githubusercontent.com/$owner/perch|g" "$f"
    fi
done
for f in $(git ls-files | grep -F "$old_id"); do
    [ "$old_id" = "$new_id" ] || git mv "$f" "$(printf %s "$f" | sed "s|$old_id|$new_id|")"
done
echo "The id is now $new_id and links go to https://github.com/$owner/perch."
echo "Next: scripts/check.sh, then commit."
