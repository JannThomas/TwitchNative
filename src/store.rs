//! What the app remembers on the TV: settings, favourites, what was watched
//! and how far, searches, and the sign-in. One JSON file, rewritten whole.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ChatMode {
    Off,
    /// Over the picture's right edge.
    #[default]
    Overlay,
    /// Beside a smaller picture.
    Side,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LiveStart {
    /// Ask when the stream has been running a while and can be rewound.
    #[default]
    Ask,
    Live,
    Beginning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ResumeMode {
    #[default]
    Ask,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AdMode {
    /// Show another copy of the stream during ad breaks, or wait them out.
    #[default]
    Skip,
    /// Play the stream as Twitch sends it.
    Show,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Tallest picture to pick: 0 is the best there is, 1 audio only.
    pub max_height: u32,
    pub chat: ChatMode,
    pub chat_size: f32,
    pub live_start: LiveStart,
    pub resume: ResumeMode,
    pub ads: AdMode,
    /// Play closer to the live edge, at the cost of less buffer.
    pub low_latency: bool,
    pub skip_seconds: u32,
    /// The remote-control interface for Shepherd and other apps on the network.
    pub remote_control: bool,
    pub volume: u32,
    pub show_stats: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            max_height: 0,
            chat: ChatMode::Overlay,
            chat_size: 1.0,
            live_start: LiveStart::Ask,
            resume: ResumeMode::Ask,
            ads: AdMode::Skip,
            low_latency: false,
            skip_seconds: 10,
            remote_control: true,
            volume: 100,
            show_stats: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct FavoriteChannel {
    pub login: String,
    pub name: String,
    pub avatar: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct FavoriteGame {
    pub id: String,
    pub name: String,
    pub box_art: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WatchKind {
    #[default]
    Video,
    Live,
    Clip,
}

/// Something that was watched, and where it was left.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Watched {
    pub kind: WatchKind,
    /// Video ID, clip slug, or the stream's ID for a live broadcast.
    pub id: String,
    pub login: String,
    pub name: String,
    pub title: String,
    pub game: String,
    pub thumbnail: String,
    pub avatar: String,
    /// Seconds into the video — for a live broadcast, into the stream.
    pub position: f64,
    pub duration: f64,
    /// When it was last watched, seconds since 1970.
    pub at: f64,
    /// For a live broadcast: the ID of its recording (past broadcast), on the
    /// same timeline — so either can continue where the other was left.
    pub archive: Option<String>,
}

impl Watched {
    /// Which broadcast this is: a live stream's recording, or the video itself.
    pub fn broadcast(&self) -> Option<&str> {
        match self.kind {
            WatchKind::Live => self.archive.as_deref(),
            WatchKind::Video => Some(&self.id),
            WatchKind::Clip => None,
        }
    }

    pub fn progress(&self) -> f32 {
        if self.duration > 0.0 {
            (self.position / self.duration).clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    }

    /// Far enough in to be worth resuming, and not at the end.
    pub fn resumable(&self) -> bool {
        self.position > 30.0 && (self.duration <= 0.0 || self.position < self.duration - 30.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SignIn {
    pub access: String,
    pub refresh: String,
    pub user_id: String,
    pub login: String,
    pub name: String,
    pub avatar: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Data {
    pub settings: Settings,
    pub channels: Vec<FavoriteChannel>,
    pub games: Vec<FavoriteGame>,
    pub watched: Vec<Watched>,
    pub searches: Vec<String>,
    pub sign_in: Option<SignIn>,
    /// The person's own Twitch application, for signing in.
    pub client_id: String,
}

pub struct Store {
    pub data: Data,
    path: Option<PathBuf>,
}

const KEPT_WATCHED: usize = 200;
const KEPT_SEARCHES: usize = 12;

pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn directory() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("TN_DATA") {
        let custom = PathBuf::from(custom);
        let _ = std::fs::create_dir_all(&custom);
        return Some(custom);
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cfg!(target_arch = "arm") {
        // Outside the app's own folder, which an update replaces.
        candidates.push(PathBuf::from("/media/developer/twitchnative"));
        candidates.push(PathBuf::from("/media/internal/twitchnative"));
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                candidates.push(parent.join("data"));
            }
        }
        candidates.push(PathBuf::from("/tmp/twitchnative-data"));
    } else if let Ok(home) = std::env::var("HOME") {
        candidates.push(PathBuf::from(home).join("Library/Application Support/TwitchNative"));
    }
    candidates.into_iter().find(|candidate| {
        std::fs::create_dir_all(candidate).is_ok() && {
            let probe = candidate.join(".write-test");
            let ok = std::fs::write(&probe, b"").is_ok();
            let _ = std::fs::remove_file(&probe);
            ok
        }
    })
}

impl Store {
    pub fn load() -> Store {
        let path = directory().map(|dir| dir.join("store.json"));
        let data = path
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        log!("store: {}", path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "nowhere to save".into()));
        Store { data, path }
    }

    /// For tests: kept in memory only.
    #[cfg(test)]
    pub fn in_memory() -> Store {
        Store { data: Data::default(), path: None }
    }

    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        let Ok(text) = serde_json::to_vec_pretty(&self.data) else { return };
        let temporary = path.with_extension("json.new");
        if let Err(error) = std::fs::write(&temporary, text).and_then(|_| std::fs::rename(&temporary, path)) {
            log!("store: couldn't save to {}: {error}", path.display());
        }
    }

    pub fn is_favorite_channel(&self, login: &str) -> bool {
        self.data.channels.iter().any(|c| c.login.eq_ignore_ascii_case(login))
    }

    /// Adds or removes; returns whether it's a favourite now.
    pub fn toggle_channel(&mut self, channel: FavoriteChannel) -> bool {
        let before = self.data.channels.len();
        self.data.channels.retain(|c| !c.login.eq_ignore_ascii_case(&channel.login));
        let added = self.data.channels.len() == before;
        if added {
            self.data.channels.insert(0, channel);
        }
        self.save();
        added
    }

    pub fn is_favorite_game(&self, id: &str) -> bool {
        self.data.games.iter().any(|g| g.id == id)
    }

    pub fn toggle_game(&mut self, game: FavoriteGame) -> bool {
        let before = self.data.games.len();
        self.data.games.retain(|g| g.id != game.id);
        let added = self.data.games.len() == before;
        if added {
            self.data.games.insert(0, game);
        }
        self.save();
        added
    }

    pub fn watched(&self, kind: WatchKind, id: &str) -> Option<&Watched> {
        self.data.watched.iter().find(|w| w.kind == kind && w.id == id)
    }

    /// Where the past broadcast `video_id` was left: watched as a video, or
    /// live while it was being recorded — whichever was more recent.
    pub fn broadcast_position(&self, video_id: &str) -> Option<&Watched> {
        // Newest first, so the first match is the latest.
        self.data.watched.iter().find(|w| w.broadcast() == Some(video_id))
    }

    /// Where the live stream `stream_id` (recorded as `archive`) was left:
    /// watched live, or its recording watched as a video.
    pub fn live_position(&self, stream_id: &str, archive: Option<&str>) -> Option<&Watched> {
        self.data.watched.iter().find(|w| {
            (w.kind == WatchKind::Live && w.id == stream_id) || (archive.is_some() && w.broadcast() == archive)
        })
    }

    /// Records where something was left; newest first. A live channel keeps
    /// one entry (its latest stream).
    pub fn remember(&mut self, mut entry: Watched, save: bool) {
        entry.at = now();
        self.data.watched.retain(|w| {
            !(w.kind == entry.kind && (w.id == entry.id || (entry.kind == WatchKind::Live && w.login == entry.login)))
        });
        self.data.watched.insert(0, entry);
        self.data.watched.truncate(KEPT_WATCHED);
        if save {
            self.save();
        }
    }

    pub fn forget_watched(&mut self, kind: WatchKind, id: &str) {
        self.data.watched.retain(|w| !(w.kind == kind && w.id == id));
        self.save();
    }

    pub fn remember_search(&mut self, query: &str) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }
        self.data.searches.retain(|s| !s.eq_ignore_ascii_case(query));
        self.data.searches.insert(0, query.to_string());
        self.data.searches.truncate(KEPT_SEARCHES);
        self.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(id: &str, position: f64) -> Watched {
        Watched { kind: WatchKind::Video, id: id.into(), position, duration: 3600.0, ..Default::default() }
    }

    #[test]
    fn favourites_toggle() {
        let mut store = Store::in_memory();
        let channel = FavoriteChannel { login: "Someone".into(), ..Default::default() };
        assert!(store.toggle_channel(channel.clone()));
        assert!(store.is_favorite_channel("someone"));
        assert!(!store.toggle_channel(channel));
        assert!(!store.is_favorite_channel("someone"));
    }

    #[test]
    fn watched_keeps_newest_first_without_duplicates() {
        let mut store = Store::in_memory();
        store.remember(video("a", 100.0), false);
        store.remember(video("b", 200.0), false);
        store.remember(video("a", 300.0), false);
        assert_eq!(store.data.watched.len(), 2);
        assert_eq!(store.data.watched[0].id, "a");
        assert_eq!(store.watched(WatchKind::Video, "a").unwrap().position, 300.0);
    }

    #[test]
    fn a_channel_keeps_one_live_entry() {
        let mut store = Store::in_memory();
        let live = |id: &str| Watched { kind: WatchKind::Live, id: id.into(), login: "chan".into(), ..Default::default() };
        store.remember(live("stream1"), false);
        store.remember(live("stream2"), false);
        assert_eq!(store.data.watched.len(), 1);
        assert_eq!(store.data.watched[0].id, "stream2");
    }

    #[test]
    fn a_broadcast_continues_where_it_was_left_live_or_recorded() {
        let mut store = Store::in_memory();
        let live = Watched { kind: WatchKind::Live, id: "stream1".into(), login: "chan".into(), archive: Some("v9".into()), position: 3600.0, ..Default::default() };
        store.remember(live, false);
        // Its recording, opened later as a video: where the live stream was left.
        assert_eq!(store.broadcast_position("v9").map(|w| w.position), Some(3600.0));
        assert!(store.broadcast_position("other").is_none());
        // Watched further as a video: that's newer, and the live stream finds it.
        store.remember(video("v9", 4000.0), false);
        assert_eq!(store.broadcast_position("v9").map(|w| w.position), Some(4000.0));
        assert_eq!(store.live_position("stream1", Some("v9")).map(|w| w.position), Some(4000.0));
        assert_eq!(store.live_position("stream1", None).map(|w| w.position), Some(3600.0));
    }

    #[test]
    fn resumable_only_in_the_middle() {
        assert!(!video("a", 10.0).resumable());
        assert!(video("a", 600.0).resumable());
        assert!(!video("a", 3590.0).resumable());
    }

    #[test]
    fn old_files_load_with_defaults() {
        let data: Data = serde_json::from_str(r#"{"settings":{"max_height":720},"channels":[{"login":"x"}]}"#).unwrap();
        assert_eq!(data.settings.max_height, 720);
        assert_eq!(data.settings.skip_seconds, 10);
        assert_eq!(data.channels[0].login, "x");
    }
}
