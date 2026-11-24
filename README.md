# Twitch Native

An unofficial Twitch player for LG webOS TVs. Native: the interface is drawn
on the GPU and video goes straight to the TV's hardware decoder — no browser.
Built for and tested on an LG 75NANO82 (webOS 10.3, rooted, Homebrew Channel).

Not affiliated with Twitch.

## What it does

* **Home, Following, Browse, Search, Settings** — featured and most-watched
  streams, categories, channel pages (live, past broadcasts, highlights,
  clips, uploads), search for channels, live streams and categories.
* **Live streams and recordings on the TV's decoder**, 1080p60. From choosing
  a stream to picture: about 1.4 s; a seek: about 0.6 s.
* **Pause and rewind live.** A channel that records its streams can be paused,
  jumped back in, or started from the beginning: behind the live window,
  playback continues from the recording in progress, on the same timeline,
  and "Live" jumps back to now. Channels that keep no recordings can only be
  rewound by the last half minute.
* **Where to start.** A running stream offers *Watch live*, *From the
  beginning* and — if you watched part of it — *Continue at …*. Videos offer
  to continue where you stopped. A live stream and its recording (the past
  broadcast) share their place: stop watching live, open the past broadcast
  later, and it continues where the live stream was left — and the other way
  round. Continue watching keeps one card per broadcast; once the stream is
  over, its card opens the recording. Both offers can be set to always/never
  in Settings.
* **Ad breaks kept off the screen.** The stream is requested the way Twitch's
  embedded player does, which comes without stitched-in ads; if a break
  appears anyway, the app looks for a copy of the stream without it, and
  failing that waits the break out with a note instead of showing it.
* **Chat**: live chat with Twitch emotes, over the picture or beside a
  smaller picture, or hidden (red button, or Settings → Chat); recorded
  broadcasts replay their chat.
* **Favourites on the TV** (yellow button on any stream, channel or
  category): live favourites on Home, all of them under Following. No account
  needed.
* **Sign in** (optional) to see the channels you follow — see below.
* **Continue watching**, quality choice, playback statistics (blue button),
  next/previous of your live channels with the channel keys.
* **Remote control from the network**, e.g. from a phone — see below.

### The remote

| Key | Browsing | Playing |
|---|---|---|
| Arrows, OK | Move, open | Left/Right: skip — see below. OK: pause. Up/Down: controls |
| Back | Back; twice on Home leaves | Hide controls, then leave |
| Play, Pause, Stop | | Play, pause, leave |
| Rewind, Fast-forward | | Skip, starting with bigger steps |
| Red | Remove from Continue watching | Chat: hide, beside the picture, over it |
| Green | | Picture quality |
| Yellow | Favourite | Favourite |
| Blue / Info | Open the channel | Statistics |
| Channel up/down | | Previous/next of your live channels |

The Magic Remote's pointer and wheel are handled as well.

**Skipping** gets faster the more you press. Presses in a row in one
direction add up (the bar shows where you'll land and how big the steps are
now), and the jump happens when you stop for a moment. The steps grow with
the presses: with the 10-second skip step (Settings), three presses of 10 s,
then 30 s, 1 min, 2 min, 5 min and 10 min, two presses each. Holding the key
counts as pressing it five times a second. Turning around starts small
again. Rewind and Fast-forward start at 30 s.

## Signing in

Twitch issues sign-ins to registered applications, and this app doesn't
borrow anyone else's: it needs a Client ID of your own (free, once):

1. <https://dev.twitch.tv/console/apps> → *Register Your Application*: any
   name, OAuth Redirect URL `http://localhost`, Category *Application
   Integration*, Client Type *Public*.
2. Copy the Client ID, then either type it on the TV (Settings → Account;
   a phone remote's keyboard works there) or build it in:
   `tools/set-client-id.sh <client id>`.
3. Settings → Account shows a code and a QR code for twitch.tv/activate.

Signed in, the app reads the channels you follow through Twitch's official
API. Everything else works signed out.

## Building and installing

Needs macOS with Homebrew, and a rooted TV (Homebrew Channel) that takes SSH
as root — the tools install and update over SSH. (The `.ipk` is an ordinary
webOS package; installing it on a Developer Mode TV with LG's tools should
work but hasn't been tried.) Once:

```sh
brew install rustup sdl2
rustup default stable && rustup target add armv7-unknown-linux-gnueabi
# The webOS toolchain (GCC 12, the TV's libraries), to ~/webos-ndk:
mkdir -p ~/webos-ndk && cd ~/webos-ndk
curl -LO https://github.com/webosbrew/native-toolchain/releases/download/webos-d7ed7ee.6/arm-webos-linux-gnueabi_sdk-buildroot_darwin-arm64.tar.bz2
shasum -a 256 *.tar.bz2   # 954333694ab1fe1f7737e81a0be1e3188cdfffc1a119c81c86f5fcebf1857c45
tar xjf *.tar.bz2
```

The tools find the toolchain there; elsewhere, set `WEBOS_SDK` to its
`arm-webos-linux-gnueabi_sdk-buildroot` folder. Tell them your TV once:

```sh
mkdir -p ~/.config/twitchnative && echo 192.168.1.50 > ~/.config/twitchnative/tv-host
```

(or `TV=<address>` on each command). Then:

```sh
tools/install.sh     # build, package (.ipk) and install on the TV — first time
tools/deploy.sh      # afterwards: build and copy the binary into the installed app
tools/deploy.sh --package-only   # just build build/co.fivesheep.twitchnative_<version>_arm.ipk
```

To run Cargo yourself for the TV, `. tools/env.sh` first: it points Cargo
at the toolchain's linker and sysroot.

The package is written by `tools/mkipk.py` (no LG tools needed) and installed
through the TV's developer installer, so the app lives in
`/media/developer/apps/usr/palm/applications/co.fivesheep.twitchnative`.
What it remembers (settings, favourites, positions, the sign-in) is in
`/media/developer/twitchnative/store.json`, outside the app's folder, so
updates keep it. Its log is `/tmp/twitchnative.log` on the TV.

### On the desktop

`cargo run` opens the same interface in a window (keyboard: arrows, Enter,
Esc = Back, Space = play/pause, `[` `]` = rewind/forward, F1–F4 = red, green,
yellow, blue). There is no decoder there: playback runs against a clock, with
the stream's preview as the picture, so everything but the video itself can
be worked on. `cargo test` runs the unit tests (their stream segments in
`testdata/` are synthetic, made with ffmpeg — see its README); `cargo run --
probe` asks Twitch each kind of question once and prints what came back.

`TN_SCRIPT` drives it without hands, for screenshots:

```sh
TN_DATA=/tmp/tn TN_SCRIPT="wait:4,key:down,key:ok,wait:8,shot:/tmp/a.png,quit" cargo run
```

The same script can be passed to the TV as the launch parameter `script`.

## Launching with something to play

```sh
luna-send -n 1 luna://com.webos.applicationManager/launch \
  '{"id":"co.fivesheep.twitchnative","params":{"channel":"somechannel"}}'
```

`params`: `channel` (login), `video` (ID, with optional `position` in
seconds) or `clip` (slug).

## Remote control

While the app runs (and Settings → Remote control is on), it answers HTTP on
the TV's port **8779** — plain HTTP, for the home network:

| Request | Does |
|---|---|
| `GET /status` | What plays: `playing` (null on the menus) with `kind` (live, video, clip), `id`, `login`, `channel`, `title`, `game`, `picture`, `thumbnail`, `position`, `duration`, `start`, `paused`, `live`, `atLive`, `seekable`, `quality`, `state`; and `textField`, the open text field's contents (null without one) |
| `/play` `/pause` `/toggle` | |
| `/seek?to=<s>` `/seek?by=<±s>` | Jumps. For a live stream, time counts from the stream's start and its end is the live moment |
| `/live` | To the live moment |
| `/stop` | Leaves the player |
| `/open?channel=<login>[&start=1]` | Plays a channel (`start=1`: from the beginning); also `?video=<id>[&position=<s>]`, `?clip=<slug>` |
| `/key?name=<up, down, left, right, ok, back, red, …>` | A remote key |
| `/text?set=<text>` | Replaces the text field's contents; `value=` appends, `submit=1` is Enter |

**Shepherd** (an iPhone remote for LG TVs) uses this: its now-playing bar
and Live Activity show the stream's title, channel and picture, play/pause
and skip exactly, the bar can be scrubbed — live streams included when
they're recorded — and its keyboard types into the app's search.
The TV also reports the app as playing to webOS (`com.webos.media`), since
playback goes through the TV's own media pipeline.

## How it works

```
src/main.rs            the frame loop; TN_SCRIPT; `probe`
src/platform/sdl.rs    window, GL context and input through SDL2 (LG's fork on the TV)
src/platform/webos.rs  the see-through surface, the video window, the pointer
src/gfx/               renderer (one shader: rounded rects, pictures, glyphs), text, picture loading
src/twitch/api.rs      Twitch's GraphQL API (browsing, playback access) and Helix (follows)
src/twitch/hls.rs      playlists, with Twitch's own tags
src/twitch/chat.rs     chat: IRC over WebSocket, read-only
src/twitch/auth.rs     device-code sign-in
src/media/mp4.rs       fragmented MP4 (most streams) and plain MP4 (clips) → Annex-B H.264 / ADTS AAC
src/media/ts.rs        MPEG transport stream (the other streams, older recordings)
src/media/starfish.rs  LG's StarfishMediaAPIs: the hardware decoder, fed elementary streams
src/player/engine.rs   playback: fetching, the content timeline, live ↔ recording, ads, seeking
src/player/sink.rs     the decoder behind a trait; a clock stands in on the desktop
src/ui/                screens, the card rows they're built from, the player's controls and chat
src/remote.rs          the HTTP interface
src/store.rs           what's remembered
```

**Video.** Twitch serves HLS: most channels as fragmented MP4, some still as
MPEG transport stream (a playlist without an init segment). The engine
downloads the segments, `mp4.rs` or `ts.rs` turns them into H.264 access
units and AAC frames, and
those are fed with timestamps to LG's media pipeline (`libplayerAPIs`, the
class `StarfishMediaAPIs`, driven through its mangled C++ symbols), which
decodes in hardware and shows the picture in an "exported window" under the
app's own see-through surface. That path — and the hazards around it — is the
one [PlxNative](https://github.com/plxnative/plx-native) worked out; this
app's `starfish.rs` and `webos.rs` follow it. Found on this TV (webOS 10.3):

* The pipeline must be declared `"contentsType":"LIVE"` also for recordings:
  declared as VOD it doesn't start until it is seeked.
* H.264 is declared at most 1080p60; the TV reserves the decoder for what's
  declared and refuses larger.
* `Seek("0")` empties the pipeline; samples are then fed from the pipeline's
  own zero plus a one-second lead, with content time carried as an offset.
* After end-of-stream the pipeline takes no more data, so it is sent only
  once everything fetched has been fed; replaying or seeking after it loads a
  new pipeline (about 140 ms).
* The TV takes the decoder back from a paused app after about three minutes
  (error 600, "resource is released by policy action") and unloads the
  pipeline. The engine keeps the position and loads a new pipeline when
  playback is wanted again — at once if it happens while playing.
* Event 0 is the position in nanoseconds (every 200 ms), 4 the picture's
  size, 18 an error, 23 unloaded, 28 the end.
* Name lookups from several threads at once fail on the TV: `net.rs` does
  them one at a time and remembers the answers.

**Time.** Everything is "content time": seconds into the video, or into the
stream. Twitch's live playlist says how far into the stream its first segment
is, and the recording of a running stream is on the same timeline, so going
from one to the other is just a different list of segments.

**Twitch's API.** Browsing and playback access use the GraphQL API of
Twitch's own site with the web player's public client ID, as other
third-party players do; there is no official API for playable streams. Twitch
guards deeper pages of some lists with an integrity check, which the app does
not try to pass: lists are first pages (30 streams, 100 categories, 100
streams in a category).

## Not tried on the TV yet

* Signing in (it needs a Client ID; the code path has only run up to Twitch's
  "enter this code" step).
* An ad break arriving mid-stream: asked for as the embedded player, no
  stream showed one while testing, so the fallbacks haven't had to run.
* The Magic Remote's pointer.
* Getting a new decoder after the TV took it away during a long pause, and
  joining the recording and the live playlist without emptying the decoder
  (both have run on the desktop, against a stand-in that behaves like the
  TV's decoder: `TN_TEST_LOSE=<seconds>` makes it "lose" the decoder that
  long into a pause).
* The accelerating skips and live/recording resume (desktop only so far).

## Not there (yet)

* Leaving the player waits for the download in flight to give up, which on
  a very slow connection can take several seconds.
* Following a channel on Twitch, or writing in chat, from the TV.
* Third-party emotes (BTTV, 7TV, FFZ), badges.
* Automatic quality by connection speed: quality is the best under the cap
  set in Settings.
* Streams above 1080p or in HEVC/AV1 (the H.264 renditions are used).
* Scrub preview pictures.

## Licence

GPL-3.0-or-later (see `LICENSE`): the decoder path follows PlxNative's, which
is under that licence. The bundled fonts in `pkg/fonts` are under the SIL
Open Font License 1.1 (`pkg/fonts/OFL.txt`, notices in `pkg/fonts/NOTICE`):
Inter © The Inter Project Authors, Noto Emoji © Google LLC.
"Twitch" is a trademark of Twitch Interactive, Inc.
