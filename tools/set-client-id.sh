#!/bin/sh
# Builds your Twitch Client ID into the app and puts it on the TV, so signing
# in needs no typing there. Register an application at
# https://dev.twitch.tv/console/apps (OAuth Redirect URL http://localhost,
# Category "Application Integration", Client Type "Public") and pass its
# Client ID:   tools/set-client-id.sh abcdefghijklmnopqrstuvwxyz0123
set -e
cd "$(dirname "$0")/.."
ID="$1"
if ! printf '%s' "$ID" | grep -Eq '^[a-z0-9]{30}$'; then
  echo "A Twitch Client ID is 30 lowercase letters and digits." >&2
  exit 1
fi
printf '%s\n' "$ID" > .twitch-client-id
tools/deploy.sh
echo "Open Settings → Account on the TV to sign in."
