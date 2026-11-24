@README.md

Rules for working on Twitch Native:

- **The TV is someone's living room.** Before launching or pressing anything
  on it, look at what's in front (`luna-send … getForegroundAppInfo`, over
  `ssh -tt`); don't take the screen while something else plays. Test
  playback quietly and close the app afterwards.
- **Check on the TV, not only in the simulator.** The desktop build has no
  decoder. After a change to playback: `tools/deploy.sh`, launch with a
  `script` launch parameter or drive it through port 8779, read
  `/tmp/twitchnative.log`, and look at the screen with
  `luna://com.webos.service.capture/executeOneShot`.
- **Remote keys can be tested for real** by writing key events into the
  remote's input device on the TV (`/dev/input/event3`, "LGE M-RCU"); the
  `script`/`/key` paths skip SDL's key decoding.
- **`tools/install.sh` when `pkg/` changes** (appinfo, icons, fonts);
  `tools/deploy.sh` copies only the binary.
- **No borrowed sign-ins and no integrity workarounds.** Browsing uses the web
  player's public client ID for first pages only; signing in uses the
  person's own Client ID. Don't add other apps' client IDs or spoof them.
- **Shepherd depends on the HTTP interface** (`src/remote.rs`, port 8779:
  `TwitchBridge.swift`, `TypingModel.swift`, `TVHelper/shepherd_live.py`).
  Keep `/status`'s fields and the commands compatible, or change both sides.
