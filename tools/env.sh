# Sourced by the other tools: points Cargo at the webOS toolchain.
# WEBOS_SDK: where it's unpacked (default ~/webos-ndk/arm-webos-linux-gnueabi_sdk-buildroot).
export WEBOS_SDK="${WEBOS_SDK:-$HOME/webos-ndk/arm-webos-linux-gnueabi_sdk-buildroot}"
if [ ! -x "$WEBOS_SDK/bin/arm-webos-linux-gnueabi-gcc" ]; then
  echo "The webOS toolchain isn't at $WEBOS_SDK: set WEBOS_SDK (see README, Building)." >&2
  exit 1
fi
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABI_LINKER="$WEBOS_SDK/bin/arm-webos-linux-gnueabi-gcc"
export CC_armv7_unknown_linux_gnueabi="$WEBOS_SDK/bin/arm-webos-linux-gnueabi-gcc"
export AR_armv7_unknown_linux_gnueabi="$WEBOS_SDK/bin/arm-webos-linux-gnueabi-ar"
export CFLAGS_armv7_unknown_linux_gnueabi="--sysroot=$WEBOS_SDK/arm-webos-linux-gnueabi/sysroot"
STRIP="$WEBOS_SDK/bin/arm-webos-linux-gnueabi-strip"
# Homebrew's rustup is keg-only.
[ -d /opt/homebrew/opt/rustup/bin ] && export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
# The TV: TV=<address>, or one line in ~/.config/twitchnative/tv-host.
if [ -z "$TV" ] && [ -f "$HOME/.config/twitchnative/tv-host" ]; then
  TV="$(head -n 1 "$HOME/.config/twitchnative/tv-host")"
fi
