#!/bin/sh
# Downloads the iced fork that the Android app uses to ios/iced and applies iced.patch.
# Does nothing when that has been done for the current commit and patch.
set -eu
cd "$(dirname "$0")"

repository=https://github.com/Santuzius/iced
# Tag iced_android-v0.1.2
commit=e8c6543c80065ecf636ff1211c09fcce1aade815

wanted="$commit $(git hash-object iced.patch)"
if [ "$(cat iced/.giga-grabber-version 2>/dev/null || true)" = "$wanted" ]; then
    exit 0
fi

rm -rf iced
git init --quiet iced
git -C iced fetch --quiet --depth 1 "$repository" "$commit"
git -C iced -c advice.detachedHead=false checkout --quiet FETCH_HEAD
git -C iced apply ../iced.patch
echo "$wanted" > iced/.giga-grabber-version
