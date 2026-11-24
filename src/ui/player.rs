//! The playback screen: what's playing behind (the TV's video plane), and
//! over it the controls, chat, and the choices offered before a stream
//! starts — live or from the beginning, or where it was left.

use super::theme::*;
use super::{Action, PlayRequest, Screen, Shared};
use crate::gfx::{Color, Images, Rect, Weight};
use crate::platform::sdl::Key;
use crate::player::sink::Sink;
use crate::player::{Command, Engine, Options, Phase, Source, State};
use crate::store::{AdMode, ChatMode, FavoriteChannel, LiveStart, ResumeMode, WatchKind, Watched};
use crate::twitch::{api, chat};
use std::any::Any;
use std::collections::VecDeque;

const TASK_META: u32 = 1;
const TASK_CHAPTERS: u32 = 2;
const TASK_COMMENTS: u32 = 3;
const TASK_VIEWERS: u32 = 4;

/// What's known about the thing being played.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_grow_with_presses_in_a_row() {
        let steps: Vec<f64> = (1..=13).map(|n| skip_step(10.0, n)).collect();
        assert_eq!(steps, vec![10.0, 10.0, 10.0, 30.0, 30.0, 60.0, 60.0, 120.0, 120.0, 300.0, 300.0, 600.0, 600.0]);
        assert_eq!(skip_step(5.0, 1), 5.0);
        assert_eq!(skip_step(10.0, 0), 10.0);
        // Twelve presses in a row cover about 25 minutes.
        assert_eq!((1..=12).map(|n| skip_step(10.0, n)).sum::<f64>(), 1650.0);
        assert_eq!(step_label(30.0), "30 s");
        assert_eq!(step_label(120.0), "2 min");
    }
}

#[derive(Clone, Debug, Default)]
struct Meta {
    title: String,
    login: String,
    channel: String,
    avatar: String,
    game: String,
    thumbnail: String,
    viewers: Option<u64>,
    /// A live stream's ID and when it began.
    stream_id: String,
    started: f64,
    archive: Option<String>,
    video_id: String,
    created: f64,
    /// A video's length, as Twitch lists it.
    duration: f64,
    /// A video that is still being recorded: its end keeps moving.
    recording: bool,
    clip_url: String,
    /// The broadcast a clip was cut from, and where.
    clip_video: Option<(String, f64)>,
}

enum MetaResult {
    Live(api::Result<api::Channel>),
    Video(api::Result<api::Video>),
    Clip(api::Result<(api::Clip, Vec<api::ClipSource>)>),
}

struct Dialog {
    title: String,
    detail: String,
    options: Vec<(String, DialogChoice)>,
    focus: usize,
    hits: Vec<(usize, Rect)>,
}

#[derive(Clone, Debug, PartialEq)]
enum DialogChoice {
    StartLive,
    StartAt(f64),
    Quality(u32),
    Retry,
    Leave,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Button {
    Restart,
    Back,
    PlayPause,
    Forward,
    Live,
    Quality,
    Chat,
    Favorite,
    Channel,
    FullVideo,
}

#[derive(Clone, Copy, PartialEq)]
enum HudFocus {
    Bar,
    Buttons(usize),
}

/// A chat line laid out for the panel's width.
struct ChatLine {
    message: chat::Message,
    /// (x, line, token)
    tokens: Vec<(f32, usize, ChatToken)>,
    lines: usize,
    layout_width: f32,
}

enum ChatToken {
    Text(String, Color, Weight),
    Emote(String),
}

/// What other devices on the network are told is playing.
#[derive(Clone, Debug, Default)]
pub struct NowPlaying {
    pub kind: &'static str,
    pub id: String,
    pub login: String,
    pub channel: String,
    pub title: String,
    pub game: String,
    pub avatar: String,
    pub thumbnail: String,
    pub position: f64,
    pub duration: f64,
    pub start: f64,
    pub paused: bool,
    pub live: bool,
    pub at_live: bool,
    pub seekable: bool,
    pub quality: String,
    pub state: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RemoteCommand {
    Play,
    Pause,
    Toggle,
    SeekTo(f64),
    SeekBy(f64),
    Live,
    Stop,
}

/// A run of skip presses, carried out once they stop coming.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Scrub {
    target: f64,
    /// When the last step was added.
    at: f64,
    /// Presses in this direction so far: the steps grow with them.
    presses: u32,
    forward: bool,
    /// The size of the last step, for the label.
    step: f64,
}

/// How far the `presses`-th press in a row skips, for a base step (the
/// Skip step setting): three presses at the base, then growing — with
/// 10 s: 10, 10, 10, 30, 30, 60, 60, 2:00, 2:00, 5:00, 5:00, then 10:00.
fn skip_step(base: f64, presses: u32) -> f64 {
    const GROWTH: [f64; 12] = [1.0, 1.0, 1.0, 3.0, 3.0, 6.0, 6.0, 12.0, 12.0, 30.0, 30.0, 60.0];
    base * GROWTH[(presses.max(1) as usize - 1).min(GROWTH.len() - 1)]
}

/// A step's size as a label: "10 s", "2 min".
fn step_label(seconds: f64) -> String {
    if seconds >= 60.0 {
        format!("{} min", (seconds / 60.0).round())
    } else {
        format!("{} s", seconds.round())
    }
}

/// Held keys repeat every ~50 ms on LG's remote: count one press per this.
const HELD_PRESS_SECONDS: f64 = 0.2;
/// The jump happens once no step has been added for this long.
const SCRUB_SETTLE_SECONDS: f64 = 0.8;

pub struct PlayerScreen {
    id: u64,
    request: PlayRequest,
    meta: Meta,
    meta_loaded: bool,
    engine: Option<Engine>,
    state: State,
    #[cfg(target_arch = "arm")]
    window: Option<crate::platform::webos::VideoWindow>,
    placed: Option<((u32, u32), (i32, i32, i32, i32))>,
    dialog: Option<Dialog>,
    hud_until: f64,
    hud_focus: HudFocus,
    hud_shown: f32,
    button_hits: Vec<(usize, Rect)>,
    bar_rect: Rect,
    /// A jump being dialled in with Left/Right (or Rewind/Fast-forward).
    scrub: Option<Scrub>,
    /// Where playback was asked to go, until the engine reports from there.
    seeking: Option<(f64, u64, f64)>,
    chat_mode: ChatMode,
    chat: Option<chat::Chat>,
    chat_lines: VecDeque<ChatLine>,
    comments: VecDeque<api::Comment>,
    comments_until: f64,
    comments_loading: bool,
    /// Recent recorded-chat messages, to drop the ones pages repeat.
    comments_seen: VecDeque<(i64, String, String)>,
    comments_jumps: u64,
    chapters: Vec<api::Chapter>,
    seen_notice: u64,
    saved_at: f64,
    viewers_at: f64,
    leave: bool,
    failed_at: Option<f64>,
    /// Where to continue after the app comes back to the foreground.
    suspended: Option<Option<f64>>,
    show_stats: bool,
    opened_at: f64,
}

impl PlayerScreen {
    pub fn new(s: &mut Shared, id: u64, request: PlayRequest) -> PlayerScreen {
        let mut meta = Meta::default();
        match &request {
            PlayRequest::Live { login, .. } => {
                meta.login = login.to_lowercase();
                meta.channel = login.clone();
                meta.thumbnail = format!("https://static-cdn.jtvnw.net/previews-ttv/live_user_{}-440x248.jpg?t={}", meta.login, (s.now / 240.0) as u64);
                let login = meta.login.clone();
                s.tasks.spawn(id, TASK_META, move || MetaResult::Live(api::channel(&login)));
            }
            PlayRequest::Video { id: video, .. } => {
                meta.video_id = video.clone();
                let video = video.clone();
                s.tasks.spawn(id, TASK_META, move || MetaResult::Video(api::video_by_id(&video)));
                let video = meta.video_id.clone();
                s.tasks.spawn(id, TASK_CHAPTERS, move || api::video_chapters(&video));
            }
            PlayRequest::Clip { slug } => {
                let slug = slug.clone();
                s.tasks.spawn(id, TASK_META, move || MetaResult::Clip(api::clip_sources(&slug)));
            }
        }
        // What the card that was opened already knew, until Twitch answers.
        if let PlayRequest::Video { id: video, .. } = &request {
            if let Some(watched) = s.store.watched(WatchKind::Video, video) {
                meta.title = watched.title.clone();
                meta.channel = watched.name.clone();
                meta.thumbnail = watched.thumbnail.clone();
            }
        }
        PlayerScreen {
            id,
            request,
            meta,
            meta_loaded: false,
            engine: None,
            state: State::default(),
            #[cfg(target_arch = "arm")]
            window: None,
            placed: None,
            dialog: None,
            hud_until: 0.0,
            hud_focus: HudFocus::Bar,
            hud_shown: 0.0,
            button_hits: Vec::new(),
            bar_rect: Rect::default(),
            scrub: None,
            seeking: None,
            chat_mode: s.store.data.settings.chat,
            chat: None,
            chat_lines: VecDeque::new(),
            comments: VecDeque::new(),
            comments_until: 0.0,
            comments_loading: false,
            comments_seen: VecDeque::new(),
            comments_jumps: 0,
            chapters: Vec::new(),
            seen_notice: 0,
            saved_at: s.now,
            viewers_at: s.now,
            leave: false,
            failed_at: None,
            suspended: None,
            show_stats: s.store.data.settings.show_stats,
            opened_at: s.now,
        }
    }

    fn is_live(&self) -> bool {
        matches!(self.request, PlayRequest::Live { .. })
    }

    fn is_clip(&self) -> bool {
        matches!(self.request, PlayRequest::Clip { .. })
    }

    // ------------------------------------------------------------ starting

    /// Twitch has said what this is: decide where to start, asking if needed.
    fn decide_start(&mut self, s: &mut Shared) {
        log!("player: {:?} known after {:.1} s", self.request, s.now - self.opened_at);
        let settings = s.store.data.settings.clone();
        match self.request.clone() {
            PlayRequest::Live { from_start, .. } => {
                let running = s.now - self.meta.started;
                // Watched before — live, or its recording as a video.
                let resume = s
                    .store
                    .live_position(&self.meta.stream_id, self.meta.archive.as_deref())
                    .filter(|w| w.position > 30.0 && w.position < running - 90.0)
                    .map(|w| w.position);
                if self.meta.archive.is_none() {
                    if from_start {
                        s.toast("This channel keeps no recordings: starting live");
                    }
                    return self.start(s, None);
                }
                if from_start {
                    return self.start(s, Some(0.0));
                }
                if running < 120.0 {
                    return self.start(s, None);
                }
                match settings.live_start {
                    LiveStart::Live if resume.is_none() => self.start(s, None),
                    LiveStart::Beginning if resume.is_none() => self.start(s, Some(0.0)),
                    _ => {
                        let mut options = vec![("Watch live".to_string(), DialogChoice::StartLive)];
                        if let Some(position) = resume {
                            options.push((format!("Continue at {}", clock(position)), DialogChoice::StartAt(position)));
                        }
                        options.push(("From the beginning".to_string(), DialogChoice::StartAt(0.0)));
                        // The setting chooses what's highlighted.
                        let focus = match (settings.live_start, resume) {
                            (_, Some(_)) => 1,
                            (LiveStart::Beginning, None) => 1,
                            _ => 0,
                        };
                        self.dialog = Some(Dialog {
                            title: self.meta.channel.clone(),
                            detail: format!("Live for {}", clock(running)),
                            options,
                            focus,
                            hits: Vec::new(),
                        });
                    }
                }
            }
            PlayRequest::Video { id, start } => {
                if let Some(start) = start {
                    return self.start(s, Some(start));
                }
                // Where it was left — also when it was watched live, while
                // it was being recorded.
                // A recording still being made trails the live stream: being
                // near its end now isn't having finished it.
                let (length, recording) = (self.meta.duration, self.meta.recording);
                let left = s
                    .store
                    .broadcast_position(&id)
                    .filter(|w| w.position > 30.0 && (recording || length <= 0.0 || w.position < length - 30.0))
                    .map(|w| (w.position, w.kind == WatchKind::Live));
                match (left, settings.resume) {
                    (Some((position, _)), ResumeMode::Always) => self.start(s, Some(position)),
                    (Some((position, live)), ResumeMode::Ask) => {
                        let detail = if live {
                            format!("You stopped watching it live at {}", clock(position))
                        } else {
                            format!("You stopped at {}", clock(position))
                        };
                        self.dialog = Some(Dialog {
                            title: self.meta.title.clone(),
                            detail,
                            options: vec![(format!("Continue at {}", clock(position)), DialogChoice::StartAt(position)), ("Start over".to_string(), DialogChoice::StartAt(0.0))],
                            focus: 0,
                            hits: Vec::new(),
                        });
                    }
                    _ => self.start(s, Some(0.0)),
                }
            }
            PlayRequest::Clip { .. } => self.start(s, None),
        }
    }

    /// Starts the engine. `at`: a time in the stream or video; None for the
    /// live moment.
    fn start(&mut self, s: &mut Shared, at: Option<f64>) {
        self.dialog = None;
        if s.background {
            // Not while another app is in front: when this one comes back.
            self.suspended = Some(at);
            return;
        }
        self.failed_at = None;
        self.engine = None;
        let settings = &s.store.data.settings;
        let options = Options { max_height: settings.max_height, skip_ads: settings.ads == AdMode::Skip, low_latency: settings.low_latency, volume: settings.volume };
        let source = match &self.request {
            PlayRequest::Live { login, .. } => Source::Live { login: login.to_lowercase(), archive: self.meta.archive.clone(), start: at },
            PlayRequest::Video { id, .. } => Source::Video { id: id.clone(), start: at.unwrap_or(0.0) },
            PlayRequest::Clip { .. } => Source::Clip { url: self.meta.clip_url.clone() },
        };
        #[cfg(target_arch = "arm")]
        let sink: Box<dyn Sink> = {
            if self.window.is_none() {
                self.window = crate::platform::webos::VideoWindow::create();
                self.placed = None;
            }
            match &self.window {
                Some(window) => Box::new(crate::player::sink::TvSink::new(window.id.clone())),
                None => {
                    s.toast("The TV gave no video window");
                    Box::new(crate::player::sink::ClockSink::new())
                }
            }
        };
        #[cfg(not(target_arch = "arm"))]
        let sink: Box<dyn Sink> = Box::new(crate::player::sink::ClockSink::new());
        self.engine = Some(Engine::start(source, sink, options));
        self.state = State { live: self.is_live(), ..Default::default() };
        self.seen_notice = 0;
        self.show_hud(s);
        if self.is_live() && self.chat.is_none() && self.chat_mode != ChatMode::Off {
            self.chat = Some(chat::Chat::connect(&self.meta.login));
        }
    }

    fn show_hud(&mut self, s: &mut Shared) {
        self.hud_until = s.now + 5.0;
        s.animating = true;
    }

    fn hud_visible(&self, s: &Shared) -> bool {
        s.now < self.hud_until || self.scrub.is_some() || matches!(self.state.phase, Phase::Paused | Phase::Ended) && self.engine.is_some()
    }

    // ------------------------------------------------------------ control

    fn send(&self, command: Command) {
        if let Some(engine) = &self.engine {
            engine.send(command);
        }
    }

    fn paused(&self) -> bool {
        matches!(self.state.phase, Phase::Paused)
    }

    fn toggle(&mut self, s: &mut Shared) {
        if matches!(self.state.phase, Phase::Ended) {
            self.seek_to(s, 0.0);
            self.send(Command::Play);
        } else if self.paused() {
            self.send(Command::Play);
            self.state.phase = Phase::Playing;
        } else {
            self.send(Command::Pause);
            self.state.phase = Phase::Paused;
        }
        self.show_hud(s);
    }

    /// Where playback is, as far as the viewer is concerned: where it was
    /// just told to go, until it's there.
    fn position(&self) -> f64 {
        match self.seeking {
            Some((target, _, _)) => target,
            None => self.state.position,
        }
    }

    fn seek_to(&mut self, s: &mut Shared, time: f64) {
        let time = time.clamp(self.state.start, self.state.duration.max(self.state.start));
        if self.is_live() && time >= self.state.duration - 12.0 {
            self.send(Command::GoLive);
        } else {
            self.send(Command::Seek(time));
        }
        self.seeking = Some((time, self.state.jumps, s.now));
        self.scrub = None;
        if !self.is_live() {
            self.chat_lines.clear();
        }
        self.show_hud(s);
    }

    /// Adds a step to the jump being dialled in; it's carried out when the
    /// steps stop coming. The steps grow the more presses come in a row in
    /// the same direction; turning around starts small again. `from_presses`:
    /// where a fresh run starts on the growth curve (Rewind and Fast-forward
    /// start bigger than Left and Right). `held`: a key's auto-repeat.
    fn nudge(&mut self, s: &mut Shared, forward: bool, from_presses: u32, held: bool) {
        let rewindable = !self.is_live() || self.meta.archive.is_some() || self.state.duration - self.state.start >= 5.0;
        if self.engine.is_none() || !forward && !rewindable {
            return;
        }
        if held && self.scrub.is_some_and(|scrub| s.now - scrub.at < HELD_PRESS_SECONDS) {
            return;
        }
        let base = s.store.data.settings.skip_seconds.max(1) as f64;
        let (from, presses) = match self.scrub {
            Some(scrub) if scrub.forward == forward => (scrub.target, (scrub.presses + 1).max(from_presses)),
            Some(scrub) => (scrub.target, from_presses),
            None => (self.position(), from_presses),
        };
        let step = skip_step(base, presses);
        let signed = if forward { step } else { -step };
        let target = (from + signed).clamp(self.state.start, self.state.duration.max(self.state.start));
        self.scrub = Some(Scrub { target, at: s.now, presses, forward, step });
        self.show_hud(s);
    }

    fn commit_scrub(&mut self, s: &mut Shared) {
        if let Some(scrub) = self.scrub.take() {
            self.seek_to(s, scrub.target);
        }
    }

    fn buttons(&self) -> Vec<Button> {
        if self.is_clip() {
            let mut buttons = vec![Button::PlayPause, Button::Favorite, Button::Channel];
            if self.meta.clip_video.is_some() {
                buttons.push(Button::FullVideo);
            }
            return buttons;
        }
        let mut buttons = Vec::new();
        if !self.is_live() || self.meta.archive.is_some() {
            buttons.push(Button::Restart);
        }
        buttons.extend([Button::Back, Button::PlayPause, Button::Forward]);
        if self.is_live() {
            buttons.push(Button::Live);
        }
        buttons.extend([Button::Quality, Button::Chat, Button::Favorite, Button::Channel]);
        buttons
    }

    fn favorite(&self) -> FavoriteChannel {
        FavoriteChannel { login: self.meta.login.clone(), name: self.meta.channel.clone(), avatar: self.meta.avatar.clone() }
    }

    fn press(&mut self, s: &mut Shared, button: Button) -> Action {
        match button {
            Button::Restart => self.seek_to(s, self.state.start.max(0.0)),
            Button::Back => self.nudge(s, false, 1, false),
            Button::Forward => self.nudge(s, true, 1, false),
            Button::PlayPause => self.toggle(s),
            Button::Live => self.seek_to(s, f64::MAX),
            Button::Quality => self.quality_menu(s),
            Button::Chat => self.cycle_chat(s),
            Button::Favorite => {
                if !self.meta.login.is_empty() {
                    let added = s.store.toggle_channel(self.favorite());
                    s.generation += 1;
                    s.wants_live_refresh();
                    s.toast(if added { format!("{} added to favourites", self.meta.channel) } else { format!("{} removed from favourites", self.meta.channel) });
                }
            }
            Button::Channel => {
                if !self.meta.login.is_empty() {
                    let id = s.tasks.screen_id();
                    let screen = super::screens::ChannelScreen::new(s, id, &self.meta.login, &self.meta.channel, &self.meta.avatar);
                    // The player goes: playback stops, its place is remembered.
                    return Action::Replace(Box::new(screen));
                }
            }
            Button::FullVideo => {
                if let Some((video, offset)) = self.meta.clip_video.clone() {
                    return Action::Play(PlayRequest::Video { id: video, start: Some(offset) });
                }
            }
        }
        Action::None
    }

    fn quality_menu(&mut self, s: &mut Shared) {
        let mut options: Vec<(String, DialogChoice)> = vec![("Best available".to_string(), DialogChoice::Quality(0))];
        let mut seen = Vec::new();
        for (name, height) in &self.state.qualities {
            if !seen.contains(height) {
                seen.push(*height);
                options.push((name.clone(), DialogChoice::Quality(*height)));
            }
        }
        let current = s.store.data.settings.max_height;
        let focus = options.iter().position(|(_, choice)| *choice == DialogChoice::Quality(current)).unwrap_or(0);
        self.dialog = Some(Dialog { title: "Picture quality".into(), detail: format!("Playing {}", self.state.quality), options, focus, hits: Vec::new() });
    }

    fn cycle_chat(&mut self, s: &mut Shared) {
        // Hiding is one press away from either way of showing it.
        self.chat_mode = match self.chat_mode {
            ChatMode::Overlay => ChatMode::Off,
            ChatMode::Off => ChatMode::Side,
            ChatMode::Side => ChatMode::Overlay,
        };
        s.store.data.settings.chat = self.chat_mode;
        s.store.save();
        if self.chat_mode == ChatMode::Off {
            self.chat = None;
            self.chat_lines.clear();
        } else if self.is_live() && self.chat.is_none() && self.engine.is_some() {
            self.chat = Some(chat::Chat::connect(&self.meta.login));
        }
        s.toast(match self.chat_mode {
            ChatMode::Off => "Chat hidden",
            ChatMode::Overlay => "Chat over the picture",
            ChatMode::Side => "Chat beside the picture",
        });
    }

    fn choose(&mut self, s: &mut Shared, choice: DialogChoice) -> Action {
        match choice {
            DialogChoice::StartLive => self.start(s, None),
            DialogChoice::StartAt(time) => self.start(s, Some(time)),
            DialogChoice::Quality(height) => {
                self.dialog = None;
                s.store.data.settings.max_height = height;
                s.store.save();
                self.send(Command::Quality(height));
                self.show_hud(s);
            }
            DialogChoice::Retry => {
                let at = if self.is_live() && self.state.at_live { None } else { Some(self.state.position) };
                let at = if self.state.position > 0.0 { at } else if self.is_live() { None } else { Some(0.0) };
                self.start(s, at);
            }
            DialogChoice::Leave => return Action::Pop,
        }
        Action::None
    }

    /// The next or previous of the person's channels that are live.
    fn zap(&mut self, s: &mut Shared, direction: i32) -> Action {
        if !self.is_live() {
            return Action::None;
        }
        let mut live: Vec<&api::Stream> = s.live.values().collect();
        live.sort_by(|a, b| b.viewers.cmp(&a.viewers));
        if live.is_empty() {
            s.toast("None of your other channels is live");
            return Action::None;
        }
        let current = live.iter().position(|stream| stream.login.eq_ignore_ascii_case(&self.meta.login));
        let next = match current {
            Some(index) => (index as i32 + direction).rem_euclid(live.len() as i32) as usize,
            None => 0,
        };
        if Some(next) == current {
            s.toast("None of your other channels is live");
            return Action::None;
        }
        Action::Play(PlayRequest::Live { login: live[next].login.clone(), from_start: false })
    }

    // ------------------------------------------------------------ remote

    pub fn now_playing(&self) -> NowPlaying {
        let (kind, id) = match &self.request {
            PlayRequest::Live { .. } => ("live", self.meta.stream_id.clone()),
            PlayRequest::Video { id, .. } => ("video", id.clone()),
            PlayRequest::Clip { slug } => ("clip", slug.clone()),
        };
        NowPlaying {
            kind,
            id,
            login: self.meta.login.clone(),
            channel: self.meta.channel.clone(),
            title: self.meta.title.clone(),
            game: self.meta.game.clone(),
            avatar: self.meta.avatar.clone(),
            thumbnail: self.meta.thumbnail.clone(),
            position: self.position(),
            duration: self.state.duration,
            start: self.state.start,
            paused: self.paused(),
            live: self.is_live(),
            at_live: self.is_live() && self.state.at_live,
            seekable: self.engine.is_some() && (!self.is_live() || self.meta.archive.is_some()),
            quality: self.state.quality.clone(),
            state: match self.state.phase {
                Phase::Loading => "loading",
                Phase::Playing => "playing",
                Phase::Paused => "paused",
                Phase::Buffering => "buffering",
                Phase::Ended => "ended",
                Phase::Failed(_) => "failed",
            },
        }
    }

    pub fn remote(&mut self, s: &mut Shared, command: RemoteCommand) -> bool {
        // Leaving works also before anything plays (the start dialog is up).
        if command == RemoteCommand::Stop {
            self.leave = true;
            return true;
        }
        if self.engine.is_none() {
            return false;
        }
        match command {
            RemoteCommand::Play => {
                if self.paused() {
                    self.toggle(s);
                }
            }
            RemoteCommand::Pause => {
                if !self.paused() {
                    self.toggle(s);
                }
            }
            RemoteCommand::Toggle => self.toggle(s),
            RemoteCommand::SeekTo(time) => self.seek_to(s, time),
            RemoteCommand::SeekBy(seconds) => {
                let target = self.position() + seconds;
                self.seek_to(s, target);
            }
            RemoteCommand::Live => self.seek_to(s, f64::MAX),
            RemoteCommand::Stop => {}
        }
        true
    }

    // ------------------------------------------------------------ keeping

    fn remember(&mut self, s: &mut Shared, save: bool) {
        self.saved_at = s.now;
        if self.engine.is_none() || self.state.duration <= 0.0 || self.meta.title.is_empty() && self.meta.channel.is_empty() {
            return;
        }
        let (kind, id) = match &self.request {
            PlayRequest::Live { .. } => (WatchKind::Live, self.meta.stream_id.clone()),
            PlayRequest::Video { id, .. } => (WatchKind::Video, id.clone()),
            PlayRequest::Clip { .. } => return,
        };
        if id.is_empty() {
            return;
        }
        s.store.remember(
            Watched {
                kind,
                id,
                login: self.meta.login.clone(),
                name: self.meta.channel.clone(),
                title: self.meta.title.clone(),
                game: self.meta.game.clone(),
                thumbnail: self.meta.thumbnail.clone(),
                avatar: self.meta.avatar.clone(),
                position: self.position(),
                duration: self.state.duration,
                at: 0.0,
                archive: if self.is_live() { self.meta.archive.clone() } else { None },
            },
            save,
        );
        if save {
            s.generation += 1;
        }
    }

    fn stop_playback(&mut self, s: &mut Shared) {
        self.remember(s, true);
        self.chat = None;
        // Dropping the engine waits for the decoder to be released; only
        // then may the video window go.
        self.engine = None;
        #[cfg(target_arch = "arm")]
        {
            self.window = None;
        }
        self.placed = None;
    }

    fn chat_width(&self, s: &Shared) -> f32 {
        (440.0 * s.store.data.settings.chat_size).round()
    }

    fn chat_showing(&self) -> bool {
        self.chat_mode != ChatMode::Off && !self.is_clip() && self.engine.is_some()
    }

    /// Where on screen the picture goes: all of it, or beside the chat.
    fn video_target(&self, s: &Shared) -> (i32, i32, i32, i32) {
        if self.chat_mode == ChatMode::Side && self.chat_showing() {
            let width = 1920.0 - self.chat_width(s);
            let height = (width * 9.0 / 16.0).round();
            (0, ((1080.0 - height) / 2.0) as i32, width as i32, height as i32)
        } else {
            (0, 0, 1920, 1080)
        }
    }

    fn take_chat(&mut self, s: &mut Shared) {
        let mut incoming: Vec<chat::Message> = Vec::new();
        if let Some(chat) = &self.chat {
            while let Ok(message) = chat.messages.try_recv() {
                incoming.push(message);
                if incoming.len() > 60 {
                    break;
                }
            }
        }
        // A recorded broadcast: its chat, as playback reaches each message.
        if !self.is_live() && !self.is_clip() && self.chat_showing() {
            let position = self.state.position;
            if self.comments_jumps != self.state.jumps {
                self.comments_jumps = self.state.jumps;
                self.comments.clear();
                self.comments_until = position;
                self.comments_loading = false;
                self.chat_lines.clear();
            }
            while self.comments.front().is_some_and(|c| c.offset <= position) {
                let comment = self.comments.pop_front().unwrap();
                incoming.push(chat::Message {
                    name: comment.name,
                    color: comment.color,
                    parts: comment.fragments.into_iter().map(|(text, emote)| match emote {
                        Some(id) => chat::Part::Emote(id, text),
                        None => chat::Part::Text(text),
                    }).collect(),
                    system: false,
                });
            }
            if !self.comments_loading && self.comments.len() < 10 && self.comments_until < position + 20.0 && self.state.phase == Phase::Playing {
                self.comments_loading = true;
                let (video, from, jumps) = (self.meta.video_id.clone(), self.comments_until.max(position), self.state.jumps);
                s.tasks.spawn(self.id, TASK_COMMENTS, move || (jumps, from, api::video_comments(&video, from)));
            }
        }
        if !incoming.is_empty() {
            s.animating = true;
        }
        for message in incoming {
            self.chat_lines.push_back(ChatLine { message, tokens: Vec::new(), lines: 0, layout_width: 0.0 });
        }
        while self.chat_lines.len() > 120 {
            self.chat_lines.pop_front();
        }
    }
}

fn layout_chat(s: &mut Shared, line: &mut ChatLine, width: f32, size: f32) {
    line.tokens.clear();
    line.layout_width = width;
    let mut x = 0.0f32;
    let mut row = 0usize;
    let space = s.r.text_width(" ", size, Weight::Regular);
    let emote_size = size * 1.45;
    let mut place = |s: &mut Shared, token: ChatToken, token_width: f32, tokens: &mut Vec<(f32, usize, ChatToken)>| {
        if x > 0.0 && x + token_width > width {
            x = 0.0;
            row += 1;
        }
        let _ = s;
        tokens.push((x, row, token));
        x += token_width + space;
    };
    if line.message.system {
        let text: String = line.message.parts.iter().map(|part| match part {
            chat::Part::Text(text) | chat::Part::Emote(_, text) => text.as_str(),
        }).collect();
        for word in text.split_whitespace() {
            let w = s.r.text_width(word, size, Weight::Regular);
            place(s, ChatToken::Text(word.to_string(), ACCENT_LIGHT, Weight::Regular), w, &mut line.tokens);
        }
    } else {
        let name = format!("{}:", line.message.name);
        let color = chat_color(line.message.color.as_deref(), &line.message.name);
        let w = s.r.text_width(&name, size, Weight::Bold);
        place(s, ChatToken::Text(name, color, Weight::Bold), w, &mut line.tokens);
        for part in &line.message.parts {
            match part {
                chat::Part::Emote(id, _) => place(s, ChatToken::Emote(chat::emote_url(id)), emote_size, &mut line.tokens),
                chat::Part::Text(text) => {
                    for word in text.split_whitespace() {
                        // Words wider than the panel (links) are cut short when drawn.
                        let w = s.r.text_width(word, size, Weight::Regular).min(width);
                        place(s, ChatToken::Text(word.to_string(), TEXT, Weight::Regular), w, &mut line.tokens);
                    }
                }
            }
        }
    }
    line.lines = row + 1;
}

impl Screen for PlayerScreen {
    fn id(&self) -> u64 {
        self.id
    }

    fn see_through(&self) -> bool {
        // On the TV the picture is behind the app's surface.
        cfg!(target_arch = "arm") && self.engine.is_some()
    }

    fn as_player(&mut self) -> Option<&mut PlayerScreen> {
        Some(self)
    }

    fn key(&mut self, s: &mut Shared, key: Key, repeat: bool) -> Action {
        if let Some(dialog) = &mut self.dialog {
            match key {
                Key::Up if dialog.focus > 0 => dialog.focus -= 1,
                Key::Down if dialog.focus + 1 < dialog.options.len() => dialog.focus += 1,
                Key::Ok => {
                    let choice = dialog.options[dialog.focus].1.clone();
                    return self.choose(s, choice);
                }
                Key::Back | Key::Stop => {
                    // Before anything plays, Back leaves; over playback it closes the menu.
                    if self.engine.is_none() || self.failed_at.is_some() {
                        return Action::Pop;
                    }
                    self.dialog = None;
                }
                _ => {}
            }
            return Action::None;
        }
        if self.engine.is_none() {
            return if matches!(key, Key::Back | Key::Stop) { Action::Pop } else { Action::None };
        }
        let visible = self.hud_visible(s);
        match key {
            Key::Stop => return Action::Pop,
            Key::Back => {
                if self.scrub.take().is_some() {
                    return Action::None;
                }
                if visible && !self.paused() && s.now < self.hud_until {
                    self.hud_until = 0.0;
                    self.hud_focus = HudFocus::Bar;
                    s.animating = true;
                    return Action::None;
                }
                return Action::Pop;
            }
            Key::Play => {
                if self.paused() || matches!(self.state.phase, Phase::Ended) {
                    self.toggle(s);
                }
            }
            Key::Pause => {
                if !self.paused() {
                    self.toggle(s);
                }
            }
            Key::PlayPause => self.toggle(s),
            Key::Rewind => self.nudge(s, false, 4, repeat),
            Key::FastForward => self.nudge(s, true, 4, repeat),
            Key::Red => self.cycle_chat(s),
            Key::Green => self.quality_menu(s),
            Key::Yellow => return self.press(s, Button::Favorite),
            Key::Blue | Key::Info => {
                self.show_stats = !self.show_stats;
                s.store.data.settings.show_stats = self.show_stats;
                s.store.save();
            }
            Key::ChannelUp => return self.zap(s, -1),
            Key::ChannelDown => return self.zap(s, 1),
            Key::Left | Key::Right if !visible || self.hud_focus == HudFocus::Bar => {
                self.hud_focus = HudFocus::Bar;
                self.nudge(s, key == Key::Right, 1, repeat);
            }
            Key::Ok if !visible => self.toggle(s),
            Key::Up | Key::Down if !visible => {
                self.hud_focus = HudFocus::Bar;
                self.show_hud(s);
            }
            _ => {
                // The controls are up: move in them.
                self.show_hud(s);
                let buttons = self.buttons();
                match (self.hud_focus, key) {
                    (HudFocus::Bar, Key::Ok) => {
                        if self.scrub.is_some() {
                            self.commit_scrub(s);
                        } else {
                            self.toggle(s);
                        }
                    }
                    (HudFocus::Bar, Key::Down) => {
                        let middle = buttons.iter().position(|b| *b == Button::PlayPause).unwrap_or(0);
                        self.hud_focus = HudFocus::Buttons(middle);
                    }
                    (HudFocus::Buttons(_), Key::Up) => self.hud_focus = HudFocus::Bar,
                    (HudFocus::Buttons(index), Key::Left) if index > 0 => self.hud_focus = HudFocus::Buttons(index - 1),
                    (HudFocus::Buttons(index), Key::Right) if index + 1 < buttons.len() => self.hud_focus = HudFocus::Buttons(index + 1),
                    (HudFocus::Buttons(index), Key::Ok) => {
                        if let Some(button) = buttons.get(index).copied() {
                            return self.press(s, button);
                        }
                    }
                    _ => {}
                }
            }
        }
        Action::None
    }

    fn pointer(&mut self, s: &mut Shared, x: f32, y: f32) {
        if let Some(dialog) = &mut self.dialog {
            if let Some((index, _)) = dialog.hits.iter().find(|(_, rect)| rect.contains(x, y)) {
                dialog.focus = *index;
            }
            return;
        }
        if self.engine.is_some() {
            self.show_hud(s);
            if let Some((index, _)) = self.button_hits.iter().find(|(_, rect)| rect.contains(x, y)) {
                self.hud_focus = HudFocus::Buttons(*index);
            } else if self.bar_rect.inset(-24.0).contains(x, y) {
                self.hud_focus = HudFocus::Bar;
            }
        }
    }

    fn click(&mut self, s: &mut Shared, x: f32, y: f32) -> Action {
        if let Some(dialog) = &mut self.dialog {
            if let Some((index, _)) = dialog.hits.iter().find(|(_, rect)| rect.contains(x, y)).copied() {
                let choice = dialog.options[index].1.clone();
                return self.choose(s, choice);
            }
            return Action::None;
        }
        if self.engine.is_none() {
            return Action::None;
        }
        if !self.hud_visible(s) {
            self.show_hud(s);
            return Action::None;
        }
        if let Some((index, _)) = self.button_hits.iter().find(|(_, rect)| rect.contains(x, y)).copied() {
            self.hud_focus = HudFocus::Buttons(index);
            if let Some(button) = self.buttons().get(index).copied() {
                return self.press(s, button);
            }
        } else if self.bar_rect.inset(-24.0).contains(x, y) && self.bar_rect.w > 0.0 {
            let fraction = ((x - self.bar_rect.x) / self.bar_rect.w).clamp(0.0, 1.0) as f64;
            let target = self.state.start + fraction * (self.state.duration - self.state.start);
            self.seek_to(s, target);
        } else {
            self.toggle(s);
        }
        Action::None
    }

    fn wheel(&mut self, s: &mut Shared, amount: f32) -> Action {
        self.nudge(s, amount > 0.0, 1, false);
        Action::None
    }

    fn done(&mut self, s: &mut Shared, tag: u32, value: Box<dyn Any + Send>) {
        match tag {
            TASK_META => {
                let Ok(result) = value.downcast::<MetaResult>() else { return };
                match *result {
                    MetaResult::Live(Ok(channel)) => {
                        self.meta.channel = channel.name.clone();
                        self.meta.avatar = channel.avatar.clone();
                        match channel.stream {
                            Some(stream) => {
                                self.meta.title = stream.title;
                                self.meta.game = stream.game;
                                self.meta.viewers = Some(stream.viewers);
                                self.meta.stream_id = stream.id;
                                self.meta.started = stream.started;
                                self.meta.archive = stream.archive_id;
                            }
                            None => {
                                if !self.meta_loaded {
                                    self.fail(format!("{} is offline", channel.name));
                                }
                                return;
                            }
                        }
                    }
                    MetaResult::Video(Ok(video)) => {
                        self.meta.title = video.title;
                        self.meta.login = video.login;
                        self.meta.channel = video.name;
                        self.meta.avatar = video.avatar;
                        self.meta.game = video.game;
                        self.meta.thumbnail = video.thumbnail;
                        self.meta.created = video.created;
                        self.meta.duration = video.duration;
                        self.meta.recording = video.recording;
                    }
                    MetaResult::Clip(Ok((clip, sources))) => {
                        self.meta.title = clip.title;
                        self.meta.login = clip.login;
                        self.meta.channel = clip.name;
                        self.meta.game = clip.game;
                        self.meta.thumbnail = clip.thumbnail;
                        self.meta.created = clip.created;
                        self.meta.clip_video = clip.video_id.map(|id| (id, clip.video_offset));
                        // A clip is held in memory whole: 720p is plenty and fits.
                        let cap = match s.store.data.settings.max_height {
                            0 => 720,
                            height => height.min(720),
                        };
                        let height = |source: &api::ClipSource| source.quality.parse::<u32>().unwrap_or(0);
                        let best = sources.iter().filter(|source| height(source) <= cap).max_by_key(|source| height(source)).or_else(|| sources.iter().min_by_key(|source| height(source)));
                        match best {
                            Some(source) => self.meta.clip_url = source.url.clone(),
                            None => return self.fail("This clip can't be played".into()),
                        }
                    }
                    MetaResult::Live(Err(error)) | MetaResult::Video(Err(error)) => {
                        if !self.meta_loaded {
                            self.fail(error);
                        }
                        return;
                    }
                    MetaResult::Clip(Err(error)) => return self.fail(error),
                }
                if !self.meta_loaded {
                    self.meta_loaded = true;
                    self.decide_start(s);
                }
            }
            TASK_CHAPTERS => {
                if let Ok(Ok(chapters)) = value.downcast::<api::Result<Vec<api::Chapter>>>().map(|b| *b) {
                    self.chapters = chapters;
                }
            }
            TASK_COMMENTS => {
                let Ok(result) = value.downcast::<(u64, f64, api::Result<Vec<api::Comment>>)>() else { return };
                let (jumps, from, comments) = *result;
                // An answer from before a jump: the request after it is still running.
                if jumps != self.state.jumps {
                    return;
                }
                self.comments_loading = false;
                match comments {
                    Ok(comments) => {
                        // Offsets are whole seconds: the next page starts at
                        // this one's last second, so messages in it repeat —
                        // dropped by what they say and who said it.
                        let last = comments.last().map(|c| c.offset).unwrap_or(from);
                        for comment in comments {
                            let key = (comment.offset as i64, comment.name.clone(), comment.fragments.iter().map(|(text, _)| text.as_str()).collect::<String>());
                            if comment.offset < from || self.comments_seen.contains(&key) {
                                continue;
                            }
                            self.comments_seen.push_back(key);
                            self.comments.push_back(comment);
                        }
                        while self.comments_seen.len() > 400 {
                            self.comments_seen.pop_front();
                        }
                        // A page that didn't get past its first second: on to the next.
                        self.comments_until = if last > from { last } else { from + 1.0 };
                    }
                    Err(_) => self.comments_until = from + 30.0,
                }
            }
            TASK_VIEWERS => {
                if let Ok(Ok(channel)) = value.downcast::<api::Result<api::Channel>>().map(|b| *b) {
                    if let Some(stream) = channel.stream {
                        self.meta.viewers = Some(stream.viewers);
                        if !stream.title.is_empty() {
                            self.meta.title = stream.title;
                        }
                        self.meta.game = stream.game;
                    }
                }
            }
            _ => {}
        }
    }

    fn update(&mut self, s: &mut Shared) -> Action {
        if self.leave {
            self.leave = false;
            return Action::Pop;
        }
        let Some(engine) = &self.engine else { return Action::None };
        let before = self.state.phase.clone();
        self.state = engine.state();
        if let Some((_, jumps, since)) = self.seeking {
            if self.state.jumps != jumps && !matches!(self.state.phase, Phase::Loading) || s.now - since > 12.0 {
                self.seeking = None;
            }
        }
        if let Some((number, text)) = self.state.notice.clone() {
            if number != self.seen_notice {
                self.seen_notice = number;
                s.toast(text);
            }
        }
        if let Some(scrub) = self.scrub {
            if s.now - scrub.at > SCRUB_SETTLE_SECONDS {
                self.commit_scrub(s);
            }
        }
        if let Phase::Failed(message) = &self.state.phase {
            if self.failed_at.is_none() {
                self.failed_at = Some(s.now);
                self.dialog = Some(Dialog {
                    title: "Playback stopped".into(),
                    detail: message.clone(),
                    options: vec![("Try again".into(), DialogChoice::Retry), ("Back".into(), DialogChoice::Leave)],
                    focus: 0,
                    hits: Vec::new(),
                });
            }
        }
        if before != self.state.phase {
            s.animating = true;
            if matches!(self.state.phase, Phase::Ended) && self.is_live() {
                self.remember(s, true);
            }
        }
        self.take_chat(s);
        if s.now - self.saved_at > 15.0 && matches!(self.state.phase, Phase::Playing) {
            self.remember(s, true);
        }
        if self.is_live() && s.now - self.viewers_at > 120.0 {
            self.viewers_at = s.now;
            let login = self.meta.login.clone();
            s.tasks.spawn(self.id, TASK_VIEWERS, move || api::channel(&login));
        }
        // The picture goes where the layout wants it, at its real size.
        let target = self.video_target(s);
        let size = if self.state.video_size.0 > 0 { self.state.video_size } else { (1920, 1080) };
        if self.placed != Some((size, target)) {
            self.placed = Some((size, target));
            #[cfg(target_arch = "arm")]
            if let Some(window) = &self.window {
                log!("player: picture {}x{} at {:?} -> {}", size.0, size.1, target, window.place(size.0 as i32, size.1 as i32, target));
            }
        }
        // Keep drawing while something on screen moves.
        let hud = self.hud_visible(s);
        if hud && !self.paused() || matches!(self.state.phase, Phase::Loading | Phase::Buffering) || self.hud_shown > 0.0 && !hud {
            s.animating = true;
        }
        Action::None
    }

    fn closing(&mut self, s: &mut Shared) {
        self.stop_playback(s);
    }

    fn background(&mut self, s: &mut Shared) {
        if self.engine.is_some() {
            let at = if self.is_live() && self.state.at_live { None } else { Some(self.position()) };
            self.stop_playback(s);
            self.suspended = Some(at);
        }
    }

    fn foreground(&mut self, s: &mut Shared) {
        if let Some(at) = self.suspended.take() {
            self.start(s, at);
        }
    }

    fn draw(&mut self, s: &mut Shared, _focused: bool) {
        let playing = self.engine.is_some();
        // Without a video plane (the desktop simulator) or before playback:
        // the preview picture, dimmed.
        if !self.see_through() {
            s.r.rect(Rect::new(0.0, 0.0, 1920.0, 1080.0), 0.0, Color::BLACK);
            let (x, y, w, h) = self.video_target(s);
            let frame = Rect::new(x as f32, y as f32, w as f32, h as f32);
            let thumbnail = self.meta.thumbnail.clone();
            if let Some((texture, age)) = s.images.get_sized(&thumbnail, 512) {
                s.r.image(texture, frame, 0.0, if playing { 0.55 } else { 0.3 } * Images::fade(age));
            }
        } else if self.chat_mode == ChatMode::Side && self.chat_showing() {
            // Bars above and below the smaller picture.
            let (_, y, w, h) = self.video_target(s);
            s.r.rect(Rect::new(0.0, 0.0, w as f32, y as f32), 0.0, Color::BLACK);
            s.r.rect(Rect::new(0.0, (y + h) as f32, w as f32, 1080.0 - (y + h) as f32), 0.0, Color::BLACK);
        }
        if self.chat_showing() {
            self.draw_chat(s);
        }
        if !playing && self.dialog.is_none() {
            let text = if self.meta.channel.is_empty() { "Loading…".to_string() } else { format!("Opening {}…", self.meta.channel) };
            s.r.text_centered(&text, 960.0, 500.0, 36.0, Weight::Bold, TEXT, 1600.0);
            self.spinner(s, 960.0, 600.0);
        }
        if playing {
            let visible = self.hud_visible(s) && self.dialog.is_none();
            let mut shown = self.hud_shown;
            // 0…1, eased; `approach` works in pixels, so scale up.
            let mut scaled = shown * 100.0;
            if approach(&mut scaled, if visible { 100.0 } else { 0.0 }, s.dt, 16.0) {
                s.animating = true;
            }
            shown = scaled / 100.0;
            self.hud_shown = shown;
            if shown > 0.01 {
                self.draw_hud(s, shown);
            }
            if matches!(self.state.phase, Phase::Loading | Phase::Buffering) && self.dialog.is_none() {
                s.r.shadow(Rect::new(900.0, 480.0, 120.0, 120.0), 60.0, 30.0, Color::BLACK.alpha(0.5));
                self.spinner(s, 960.0, 540.0);
            }
            if self.state.ad_break {
                let text = "Ad break in the stream — kept off your screen. The stream continues in a moment.";
                let width = s.r.text_width(text, 26.0, Weight::Bold) + 60.0;
                let rect = Rect::new((1920.0 - width) / 2.0, 80.0, width, 60.0);
                s.r.rect(rect, 30.0, Color::BLACK.alpha(0.8));
                s.r.text(text, rect.x + 30.0, rect.y + 14.0, 26.0, Weight::Bold, TEXT, width);
            }
            if self.show_stats {
                self.draw_stats(s);
            }
        }
        if self.dialog.is_some() {
            self.draw_dialog(s);
        }
    }
}

impl PlayerScreen {
    fn fail(&mut self, message: String) {
        self.failed_at = Some(0.0);
        self.dialog = Some(Dialog { title: "Can't play this".into(), detail: message, options: vec![("Back".into(), DialogChoice::Leave)], focus: 0, hits: Vec::new() });
    }

    fn spinner(&mut self, s: &mut Shared, x: f32, y: f32) {
        let turn = (s.now - self.opened_at) * 1.4;
        for dot in 0..8 {
            let angle = (dot as f64 / 8.0 + turn).fract() * std::f64::consts::TAU;
            let age = ((turn * 8.0) as i64 - dot as i64).rem_euclid(8) as f32 / 8.0;
            let (dx, dy) = (angle.cos() as f32 * 34.0, angle.sin() as f32 * 34.0);
            let _ = age;
            s.r.rect(Rect::new(x + dx - 7.0, y + dy - 7.0, 14.0, 14.0), 7.0, Color::WHITE.alpha(0.25 + 0.75 * (dot as f32 / 8.0)));
        }
        s.animating = true;
    }

    fn draw_stats(&mut self, s: &mut Shared) {
        let state = &self.state;
        let mut lines = vec![
            format!("{} · {}x{}", state.quality, state.video_size.0, state.video_size.1),
            format!("Buffer {:.1} s · arriving at {:.1} Mbit/s (stream {:.1})", state.buffered, state.speed as f64 / 1000.0, state.bitrate as f64 / 1000.0),
        ];
        if state.live {
            lines.push(if state.at_live { format!("Live, {:.0} s behind the stream", (state.duration - state.position).max(0.0)) } else { format!("Recording, {} behind live", clock(state.duration - state.position)) });
        }
        lines.push(format!("{:?}", state.phase));
        let rect = Rect::new(40.0, 40.0, 620.0, 34.0 * lines.len() as f32 + 24.0);
        s.r.rect(rect, 12.0, Color::BLACK.alpha(0.75));
        for (index, line) in lines.iter().enumerate() {
            s.r.text(line, rect.x + 18.0, rect.y + 12.0 + index as f32 * 34.0, 22.0, Weight::Regular, TEXT, rect.w - 36.0);
        }
    }

    fn draw_dialog(&mut self, s: &mut Shared) {
        let Some(dialog) = &mut self.dialog else { return };
        s.r.rect(Rect::new(0.0, 0.0, 1920.0, 1080.0), 0.0, Color::BLACK.alpha(0.6));
        let width = 760.0;
        let height = 190.0 + dialog.options.len() as f32 * 86.0;
        let panel = Rect::new((1920.0 - width) / 2.0, (1080.0 - height) / 2.0, width, height);
        s.r.shadow(panel, 24.0, 40.0, Color::BLACK.alpha(0.7));
        s.r.rect(panel, 24.0, Color::hex(0x18181b));
        s.r.text(&dialog.title, panel.x + 44.0, panel.y + 38.0, 38.0, Weight::Bold, TEXT, width - 88.0);
        let detail = dialog.detail.clone();
        s.r.paragraph(&detail, panel.x + 44.0, panel.y + 94.0, 25.0, Weight::Regular, TEXT_DIM, width - 88.0, 2, 34.0);
        dialog.hits.clear();
        for (index, (label, _)) in dialog.options.iter().enumerate() {
            let rect = Rect::new(panel.x + 44.0, panel.y + 176.0 + index as f32 * 86.0, width - 88.0, 70.0);
            let on = index == dialog.focus;
            s.r.rect(rect, 14.0, if on { Color::WHITE } else { SURFACE_HIGH });
            s.r.text(label, rect.x + 28.0, rect.y + 17.0, 29.0, Weight::Bold, if on { Color::BLACK } else { TEXT }, rect.w - 56.0);
            dialog.hits.push((index, rect));
        }
    }

    fn draw_chat(&mut self, s: &mut Shared) {
        let width = self.chat_width(s);
        let size = (23.0 * s.store.data.settings.chat_size).round();
        let line_height = size * 1.5;
        let side = self.chat_mode == ChatMode::Side;
        let panel = Rect::new(1920.0 - width, 0.0, width, 1080.0);
        if side {
            s.r.rect(panel, 0.0, Color::hex(0x0e0e10));
            s.r.rect(Rect::new(panel.x, 0.0, 2.0, 1080.0), 0.0, SURFACE_HIGH);
        } else {
            // Black only, so it blends right over the video plane.
            s.r.gradient_h(Rect::new(panel.x - 80.0, 0.0, 80.0, 1080.0), 0.0, Color::BLACK.alpha(0.0), Color::BLACK.alpha(0.5));
            s.r.rect(panel, 0.0, Color::BLACK.alpha(0.5));
        }
        let inner = width - 40.0;
        let x = panel.x + 20.0;
        let mut bottom = 1080.0 - 54.0;
        s.r.push_clip(Rect::new(panel.x, 40.0, width, 1080.0 - 80.0));
        for index in (0..self.chat_lines.len()).rev() {
            if self.chat_lines[index].layout_width != inner {
                let mut line = self.chat_lines.remove(index).unwrap();
                layout_chat(s, &mut line, inner, size);
                self.chat_lines.insert(index, line);
            }
            let line = &self.chat_lines[index];
            let height = line.lines as f32 * line_height + 6.0;
            let top = bottom - height;
            if bottom < 40.0 {
                break;
            }
            for (token_x, row, token) in &line.tokens {
                let y = top + *row as f32 * line_height;
                match token {
                    ChatToken::Text(text, color, weight) => {
                        s.r.text(text, x + token_x, y, size, *weight, *color, inner - token_x);
                    }
                    ChatToken::Emote(url) => {
                        let emote = Rect::new(x + token_x, y - size * 0.12, size * 1.45, size * 1.45);
                        if let Some((texture, _)) = s.images.get_sized(url, 112) {
                            s.r.image_fit(texture, emote, 1.0);
                        }
                    }
                }
            }
            bottom = top;
        }
        s.r.pop_clip();
        if self.chat_lines.is_empty() {
            let text = if self.is_live() { "Chat appears here" } else { "Chat from the broadcast appears here" };
            s.r.text(text, x, 1080.0 - 100.0, size, Weight::Regular, TEXT_FAINT, inner);
        }
    }

    fn draw_hud(&mut self, s: &mut Shared, shown: f32) {
        let before = s.r.set_opacity(shown);
        let slide = (1.0 - shown) * 30.0;
        let right_limit = if self.chat_showing() { 1920.0 - self.chat_width(s) } else { 1920.0 };
        // Scrims are black, which reads the same over the video plane however
        // the compositor treats alpha.
        s.r.gradient(Rect::new(0.0, 0.0, right_limit, 260.0), 0.0, Color::BLACK.alpha(0.85), Color::BLACK.alpha(0.0));
        s.r.gradient(Rect::new(0.0, 700.0, right_limit, 380.0), 0.0, Color::BLACK.alpha(0.0), Color::BLACK.alpha(0.92));

        // Top: who and what.
        let top = 48.0 - slide;
        let mut x = MARGIN;
        if !self.meta.avatar.is_empty() {
            let avatar = Rect::new(x, top, 84.0, 84.0);
            s.r.rect(avatar, 42.0, SURFACE);
            let url = self.meta.avatar.clone();
            if let Some((texture, _)) = s.images.get_sized(&url, 150) {
                s.r.image(texture, avatar, 42.0, 1.0);
            }
            x += 108.0;
        }
        let text_width = right_limit - x - MARGIN;
        let title = if self.meta.title.is_empty() { self.meta.channel.clone() } else { self.meta.title.clone() };
        s.r.text(&title, x, top - 2.0, 36.0, Weight::Bold, TEXT, text_width);
        let mut detail = vec![self.meta.channel.clone()];
        if !self.meta.game.is_empty() {
            detail.push(self.meta.game.clone());
        }
        if let (true, Some(viewers)) = (self.is_live(), self.meta.viewers) {
            detail.push(format!("{} viewers", compact(viewers)));
        } else if self.meta.created > 0.0 {
            detail.push(ago(self.meta.created, s.now));
        }
        if s.store.is_favorite_channel(&self.meta.login) {
            detail.push("★".into());
        }
        s.r.text(&detail.join("  ·  "), x, top + 46.0, 25.0, Weight::Regular, TEXT_DIM, text_width);

        // Bottom: the timeline.
        let state = self.state.clone();
        let bar = Rect::new(MARGIN, 916.0 + slide, right_limit - 2.0 * MARGIN, 8.0);
        self.bar_rect = bar;
        let span = (state.duration - state.start).max(1.0);
        let fraction = |time: f64| (((time - state.start) / span).clamp(0.0, 1.0)) as f32;
        let position = self.position();
        let shown_position = self.scrub.map(|scrub| scrub.target).unwrap_or(position);
        let bar_focused = self.hud_focus == HudFocus::Bar;
        let thickness = if bar_focused { 12.0 } else { 8.0 };
        let track = Rect::new(bar.x, bar.y - (thickness - 8.0) / 2.0, bar.w, thickness);
        s.r.rect(track, thickness / 2.0, Color::WHITE.alpha(0.28));
        // What's buffered ahead, then what's played.
        let buffered_to = fraction(state.position + state.buffered);
        s.r.rect(Rect::new(track.x, track.y, track.w * buffered_to, thickness), thickness / 2.0, Color::WHITE.alpha(0.35));
        let fill = if state.live && state.at_live && self.scrub.is_none() { LIVE } else { ACCENT };
        s.r.rect(Rect::new(track.x, track.y, track.w * fraction(shown_position), thickness), thickness / 2.0, fill);
        for chapter in &self.chapters {
            if chapter.start > state.start + 1.0 {
                s.r.rect(Rect::new(track.x + track.w * fraction(chapter.start) - 1.5, track.y, 3.0, thickness), 0.0, Color::BLACK.alpha(0.8));
            }
        }
        let knob_x = track.x + track.w * fraction(shown_position);
        let knob = if bar_focused { 15.0 } else { 9.0 };
        s.r.shadow(Rect::new(knob_x - knob, bar.y + 4.0 - knob, knob * 2.0, knob * 2.0), knob, 8.0, Color::BLACK.alpha(0.5));
        s.r.rect(Rect::new(knob_x - knob, bar.y + 4.0 - knob, knob * 2.0, knob * 2.0), knob, Color::WHITE);
        if let Some(scrub) = self.scrub {
            // Where the jump lands, over the knob, and how big the steps are now.
            let target = scrub.target;
            let delta = target - position;
            let label = format!("{}  ({}{})", clock(target), if delta < 0.0 { "−" } else { "+" }, clock(delta.abs()));
            let width = s.r.text_width(&label, 26.0, Weight::Bold) + 36.0;
            let bubble = Rect::new((knob_x - width / 2.0).clamp(bar.x, bar.right() - width), bar.y - 76.0, width, 50.0);
            s.r.rect(bubble, 25.0, Color::WHITE);
            s.r.text(&label, bubble.x + 18.0, bubble.y + 9.0, 26.0, Weight::Bold, Color::BLACK, width);
            let arrows = if scrub.forward { "»" } else { "«" };
            let steps = format!("{arrows} {} steps", step_label(scrub.step));
            let chapter = self.chapters.iter().rev().find(|c| c.start <= target).map(|c| c.title.clone()).filter(|t| !t.is_empty());
            let caption = match chapter {
                Some(title) => format!("{title}  ·  {steps}"),
                None => steps,
            };
            s.r.text_centered(&caption, bubble.x + width / 2.0, bubble.y - 36.0, 22.0, Weight::Bold, TEXT, 700.0);
        }
        let times_y = bar.y + 22.0;
        s.r.text(&clock(shown_position), bar.x, times_y, 24.0, Weight::Bold, TEXT, 300.0);
        if state.live {
            let behind = (state.duration - shown_position).max(0.0);
            let live_now = state.at_live && self.scrub.is_none() && self.seeking.is_none();
            let label = if live_now { "LIVE".to_string() } else { format!("{} behind live", clock(behind)) };
            let width = s.r.text_width(&label, 22.0, Weight::Bold) + 28.0;
            let pill = Rect::new(bar.right() - width, times_y - 2.0, width, 34.0);
            s.r.rect(pill, 8.0, if live_now { LIVE } else { SURFACE_HIGH });
            s.r.text(&label, pill.x + 14.0, pill.y + 4.0, 22.0, Weight::Bold, Color::WHITE, width);
        } else {
            s.r.text_right(&format!("−{}", clock(state.duration - shown_position)), bar.right(), times_y, 24.0, Weight::Bold, TEXT, 300.0);
        }

        // The buttons.
        let buttons = self.buttons();
        self.button_hits.clear();
        let size = 76.0;
        let gap = 22.0;
        let total = buttons.len() as f32 * (size + gap) - gap;
        let mut bx = (right_limit - total) / 2.0;
        let by = 982.0 + slide;
        for (index, button) in buttons.iter().enumerate() {
            let rect = Rect::new(bx, by, size, size);
            let on = self.hud_focus == HudFocus::Buttons(index);
            let (icon, label) = match button {
                Button::Restart => ("⏮", "Start"),
                Button::Back => ("⏪", "Back"),
                Button::PlayPause => (if self.paused() || matches!(state.phase, Phase::Ended) { "▶" } else { "⏸" }, if self.paused() { "Play" } else { "Pause" }),
                Button::Forward => ("⏩", "Forward"),
                Button::Live => ("●", "Live"),
                Button::Quality => ("⚙", "Quality"),
                Button::Chat => ("💬", "Chat"),
                Button::Favorite => (if s.store.is_favorite_channel(&self.meta.login) { "★" } else { "☆" }, "Favourite"),
                Button::Channel => ("👤", "Channel"),
                Button::FullVideo => ("🎬", "Full video"),
            };
            if on {
                s.r.shadow(rect, size / 2.0, 18.0, ACCENT.alpha(0.6));
            }
            s.r.rect(rect, size / 2.0, if on { Color::WHITE } else { Color::hex(0x2b2b31) });
            let color = match (on, button) {
                (true, _) => Color::BLACK,
                (false, Button::Live) if state.at_live => LIVE,
                _ => TEXT,
            };
            s.r.text_centered(icon, rect.x + size / 2.0, rect.y + 17.0, 34.0, Weight::Regular, color, size);
            if on {
                s.r.text_centered(label, rect.x + size / 2.0, rect.y - 34.0, 20.0, Weight::Bold, TEXT, 220.0);
            }
            self.button_hits.push((index, rect));
            bx += size + gap;
        }
        s.r.set_opacity(before);
    }
}
