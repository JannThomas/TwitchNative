#!/bin/sh
# Builds for the TV and copies the binary and resources into the installed
# app (install once with tools/install.sh). TV=<address> to override.
set -e
cd "$(dirname "$0")/.."
TV="${TV:-10.0.1.180}"
APP=/media/developer/apps/usr/palm/applications/co.fivesheep.twitchnative
export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
# Your own Twitch Client ID, if tools/set-client-id.sh saved one.
[ -f .twitch-client-id ] && export TWITCH_CLIENT_ID="$(cat .twitch-client-id)"
cargo build --release --target armv7-unknown-linux-gnueabi
rm -rf build/stage && mkdir -p build/stage
cp -R pkg/appinfo.json pkg/icon.png pkg/largeIcon.png pkg/fonts build/stage/
cp target/armv7-unknown-linux-gnueabi/release/twitchnative build/stage/
"$HOME/webos-ndk/arm-webos-linux-gnueabi_sdk-buildroot/bin/arm-webos-linux-gnueabi-strip" --strip-unneeded build/stage/twitchnative
VERSION=$(python3 -c 'import json;print(json.load(open("pkg/appinfo.json"))["version"])')
python3 tools/mkipk.py build/stage "build/co.fivesheep.twitchnative_${VERSION}_arm.ipk"
if [ "$1" != "--package-only" ]; then
  # A new file moved into place: the running binary can't be overwritten.
  scp -O -q build/stage/twitchnative "root@$TV:$APP/twitchnative.new"
  ssh -o BatchMode=yes "root@$TV" "mv $APP/twitchnative.new $APP/twitchnative && chmod 755 $APP/twitchnative"
  echo "deployed to $TV"
fi
