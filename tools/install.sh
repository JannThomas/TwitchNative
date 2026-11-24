#!/bin/sh
# Builds the package and installs it on the TV (needed once, and whenever
# appinfo.json or the resources change; tools/deploy.sh is the quick loop).
set -e
cd "$(dirname "$0")/.."
. tools/env.sh
[ -n "$TV" ] || { echo "Which TV? TV=<address> tools/install.sh, or put it in ~/.config/twitchnative/tv-host" >&2; exit 1; }
tools/deploy.sh --package-only
VERSION=$(python3 -c 'import json;print(json.load(open("pkg/appinfo.json"))["version"])')
scp -O -q "build/co.fivesheep.twitchnative_${VERSION}_arm.ipk" "root@$TV:/tmp/twitchnative.ipk"
# luna-send only talks with a terminal; the install reports its steps until it's done.
ssh -tt -o BatchMode=yes "root@$TV" 'luna-send -i -a com.webos.appInstallService luna://com.webos.appInstallService/dev/install "{\"id\":\"co.fivesheep.twitchnative\",\"ipkUrl\":\"/tmp/twitchnative.ipk\",\"subscribe\":true}" & P=$!; sleep 12; kill $P; rm -f /tmp/twitchnative.ipk' | grep -o '"state":"[a-z ]*"' | uniq | tail -3
echo "installed on $TV"
