//! Playback: fetches a stream's segments, takes them apart and feeds the
//! decoder, on its own thread. One engine plays one thing — a live channel,
//! a video or a clip — and is told what to do through commands; what it's
//! doing is read back as a snapshot.
//!
//! Time is "content time" throughout: seconds into the video, or into the
//! stream for a live channel. A live channel that is being recorded has two
//! sources on that same timeline — the live playlist at its edge and the
//! growing recording behind it — which is what makes pausing and rewinding
//! live possible: fall behind the live window and playback continues from
//! the recording.

use super::sink::{Fed, Sink, SinkConfig, SinkEvent};
use crate::media::{mp4, ts};
use crate::net;
use crate::twitch::{api, hls};
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// `archive`: the recording in progress, if the channel keeps them.
    /// `start`: None for the live moment, or a time into the stream.
    Live { login: String, archive: Option<String>, start: Option<f64> },
    Video { id: String, start: f64 },
    Clip { url: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Play,
    Pause,
    Seek(f64),
    /// To the live moment.
    GoLive,
    /// The tallest picture to play; 0 for the best.
    Quality(u32),
    Stop,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Phase {
    #[default]
    Loading,
    Playing,
    Paused,
    /// Playing, but waiting for data.
    Buffering,
    Ended,
    Failed(String),
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub phase: Phase,
    /// A live channel, also while watching behind the live moment.
    pub live: bool,
    pub position: f64,
    /// A video's length; for a live channel, how long the stream is by now.
    pub duration: f64,
    /// The earliest moment that can be played.
    pub start: f64,
    /// Playing the live moment itself rather than the recording behind it.
    pub at_live: bool,
    pub qualities: Vec<(String, u32)>,
    pub quality: String,
    pub video_size: (u32, u32),
    /// An ad break is running in the stream and being kept off the screen.
    pub ad_break: bool,
    /// Seconds of content waiting to be shown.
    pub buffered: f64,
    /// How fast the last segment arrived, in kbit/s.
    pub speed: u32,
    pub bitrate: u32,
    /// Something to tell the viewer once; the number changes with each.
    pub notice: Option<(u64, String)>,
    /// Counts jumps (seeks, going live): positions before one are stale.
    pub jumps: u64,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub max_height: u32,
    pub skip_ads: bool,
    pub low_latency: bool,
    pub volume: u32,
}

pub struct Engine {
    commands: Sender<Command>,
    state: Arc<Mutex<State>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Engine {
    pub fn start(source: Source, sink: Box<dyn Sink>, options: Options) -> Engine {
        let (commands, receiver) = channel();
        let state = Arc::new(Mutex::new(State { live: matches!(source, Source::Live { .. }), ..Default::default() }));
        let shared = state.clone();
        let thread = std::thread::Builder::new()
            .name("player".into())
            .spawn(move || {
                let mut worker = Worker::new(source, sink, options, receiver, shared);
                worker.run();
            })
            .ok();
        Engine { commands, state, thread }
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn state(&self) -> State {
        self.state.lock().map(|state| state.clone()).unwrap_or_default()
    }

    /// Stops playback and waits until the decoder is released.
    pub fn stop(&mut self) {
        let _ = self.commands.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The quality to play: the best one no taller than `max_height` (0: the
/// best there is) and no taller than this TV decodes in H.264.
pub fn pick_variant(variants: &[hls::Variant], max_height: u32) -> Option<usize> {
    let playable = |v: &hls::Variant| !v.audio_only() && v.height <= 1080;
    let cap = if max_height == 0 { u32::MAX } else { max_height };
    let mut best: Option<usize> = None;
    for (index, variant) in variants.iter().enumerate().filter(|(_, v)| playable(v) && v.height <= cap) {
        let better = match best {
            None => true,
            Some(current) => {
                let c = &variants[current];
                (variant.height, variant.fps as u32, variant.bandwidth) > (c.height, c.fps as u32, c.bandwidth)
            }
        };
        if better {
            best = Some(index);
        }
    }
    // Nothing small enough: the smallest picture there is.
    best.or_else(|| variants.iter().enumerate().filter(|(_, v)| playable(v)).min_by_key(|(_, v)| v.height).map(|(i, _)| i))
}

fn codec_of(variant: &hls::Variant) -> &'static str {
    let codecs = variant.codecs.to_lowercase();
    if codecs.contains("hvc1") || codecs.contains("hev1") {
        "H265"
    } else if codecs.contains("av01") {
        "AV1"
    } else {
        "H264"
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    /// The live playlist, near its edge.
    Live,
    /// The recording of the running stream.
    Archive,
    Video,
    Clip,
}

struct Queued {
    video: bool,
    pts: f64,
    data: Vec<u8>,
}

enum Interrupted {
    /// A command arrived that makes the download pointless.
    Command,
    Failed(String),
}

struct Worker {
    source: Source,
    sink: Box<dyn Sink>,
    options: Options,
    commands: Receiver<Command>,
    pending: VecDeque<Command>,
    state: Arc<Mutex<State>>,
    mode: Mode,
    /// Qualities and segment list of the live playlist and of the video or recording.
    live_variants: Vec<hls::Variant>,
    video_variants: Vec<hls::Variant>,
    variant: usize,
    playlist: hls::MediaPlaylist,
    playlist_at: Instant,
    /// Which way of asking for the live stream is in use (see `api::PLAYER_TYPES`).
    player_type: usize,
    tried_alternatives_at: Option<Instant>,
    inits: HashMap<String, mp4::Init>,
    queue: VecDeque<Queued>,
    queue_bytes: usize,
    /// Content time up to which samples were fetched.
    fetched_until: f64,
    next_sequence: Option<u64>,
    next_time: f64,
    /// Sample timestamps plus this are content time, within a continuous run.
    run_offset: Option<f64>,
    /// After a jump: samples before the keyframe at or before this are dropped.
    skip_before: Option<f64>,
    want_play: bool,
    started: bool,
    opened: Option<SinkConfig>,
    /// The decoder `opened` describes is gone.
    sink_stale: bool,
    position: f64,
    position_at: Instant,
    last_progress: Instant,
    live_edge: f64,
    live_edge_at: Instant,
    ad_break: bool,
    clip: Vec<mp4::Sample>,
    clip_next: usize,
    /// Everything there is has been fetched (a video's or clip's end, or a
    /// live stream that's over): end-of-stream goes out once it's all fed.
    all_fetched: bool,
    /// The decoder has been told the stream ends; it takes nothing more.
    eos_sent: bool,
    /// The decoder has shown the last frame.
    finished: bool,
    /// The live broadcast is over (the playlist ended or is gone).
    stream_over: bool,
    notices: u64,
    failures: u32,
    /// The TV took the decoder: playback waits, at `position`, for a new one.
    parked: bool,
    recoveries: Vec<Instant>,
    stop: bool,
}

const VOD_BUFFER: f64 = 14.0;
const QUEUE_LIMIT: usize = 28 * 1024 * 1024;

impl Worker {
    fn new(source: Source, sink: Box<dyn Sink>, options: Options, commands: Receiver<Command>, state: Arc<Mutex<State>>) -> Worker {
        let mode = match source {
            Source::Live { .. } => Mode::Live,
            Source::Video { .. } => Mode::Video,
            Source::Clip { .. } => Mode::Clip,
        };
        Worker {
            source,
            sink,
            options,
            commands,
            pending: VecDeque::new(),
            state,
            mode,
            live_variants: Vec::new(),
            video_variants: Vec::new(),
            variant: 0,
            playlist: hls::MediaPlaylist::default(),
            playlist_at: Instant::now(),
            player_type: 0,
            tried_alternatives_at: None,
            inits: HashMap::new(),
            queue: VecDeque::new(),
            queue_bytes: 0,
            fetched_until: 0.0,
            next_sequence: None,
            next_time: 0.0,
            run_offset: None,
            skip_before: None,
            want_play: true,
            started: false,
            opened: None,
            sink_stale: false,
            position: 0.0,
            position_at: Instant::now(),
            last_progress: Instant::now(),
            live_edge: 0.0,
            live_edge_at: Instant::now(),
            ad_break: false,
            clip: Vec::new(),
            clip_next: 0,
            all_fetched: false,
            eos_sent: false,
            finished: false,
            stream_over: false,
            notices: 0,
            failures: 0,
            parked: false,
            recoveries: Vec::new(),
            stop: false,
        }
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        if let Ok(mut state) = self.state.lock() {
            change(&mut state);
        }
    }

    fn notice(&mut self, text: &str) {
        self.notices += 1;
        let notice = Some((self.notices, text.to_string()));
        self.update(|state| state.notice = notice);
    }

    fn fail(&mut self, message: String) {
        log!("player: failed: {message}");
        self.update(|state| state.phase = Phase::Failed(message));
    }

    fn run(&mut self) {
        if let Err(error) = self.prepare() {
            self.fail(error);
            // Stay around for Stop, so the owner's join is orderly.
            while !self.stop {
                match self.commands.recv() {
                    Ok(Command::Stop) | Err(_) => self.stop = true,
                    _ => {}
                }
            }
            self.sink.close();
            return;
        }
        while !self.stop {
            self.take_commands();
            self.handle_commands();
            if self.stop {
                break;
            }
            self.pump();
            // A lost decoder is replaced as soon as playback is wanted: at
            // once while playing, on resume after a pause.
            if self.parked && self.want_play {
                if let Err(error) = self.recover() {
                    self.fail(error);
                }
                continue;
            }
            if self.wants_more() {
                self.fetch_next();
            } else {
                std::thread::sleep(Duration::from_millis(12));
            }
        }
        self.sink.close();
    }

    // ------------------------------------------------------------ setup

    fn variants(&self) -> &Vec<hls::Variant> {
        if self.mode == Mode::Live {
            &self.live_variants
        } else {
            &self.video_variants
        }
    }

    fn prepare(&mut self) -> Result<(), String> {
        let started = Instant::now();
        match self.source.clone() {
            Source::Live { login, archive, start } => {
                self.load_live(&login)?;
                match (start, archive) {
                    (Some(time), Some(archive)) => {
                        self.enter_archive(&archive, time)?;
                    }
                    _ => self.start_at_edge(),
                }
            }
            Source::Video { id, start } => {
                self.video_variants = self.load_master(&api::video_playlist_url(&id)?)?;
                self.mode = Mode::Video;
                self.choose_variant()?;
                self.reload_playlist()?;
                let start = start.clamp(0.0, (self.playlist.total.max(self.duration_of_list()) - 5.0).max(0.0));
                self.jump_target(start);
            }
            Source::Clip { url } => {
                // Whole, before anything else: a seek pressed meanwhile is
                // carried out once it's here.
                let bytes = net::get_bytes(&url).map_err(|error| format!("Couldn't load the clip: {error}"))?;
                let (init, samples) = mp4::parse_progressive(&bytes);
                let video = init.video().ok_or("This clip has no picture this TV can play")?;
                let duration = samples.last().map(|s| s.pts + s.duration).unwrap_or(0.0);
                let config = SinkConfig {
                    codec: match video.codec {
                        mp4::Codec::H265 => "H265",
                        mp4::Codec::Av1 => "AV1",
                        _ => "H264",
                    },
                    width: video.width.min(1920),
                    height: video.height.min(1080),
                    fps: 60,
                    live: false,
                    start: 0.0,
                };
                self.clip = samples;
                self.clip_next = 0;
                self.sink.open(&config)?;
                self.opened = Some(config);
                self.update(|state| {
                    state.duration = duration;
                    state.quality = format!("{}p", video.height);
                });
            }
        }
        if self.mode != Mode::Clip {
            self.open_sink()?;
        }
        log!("player: ready in {} ms ({:?})", started.elapsed().as_millis(), self.mode);
        Ok(())
    }

    fn load_master(&mut self, url: &str) -> Result<Vec<hls::Variant>, String> {
        let text = net::get_text(url).map_err(|error| match error.status {
            403 => "Twitch doesn't allow this to be played here (subscribers only, or not available in your region)".to_string(),
            404 => "This isn't available: the stream is offline or the video was removed".to_string(),
            _ => format!("Couldn't reach Twitch: {error}"),
        })?;
        let variants = hls::parse_master(&text);
        if variants.is_empty() {
            return Err("Twitch sent nothing playable".into());
        }
        Ok(variants)
    }

    fn load_live(&mut self, login: &str) -> Result<(), String> {
        // Asking as the embedded player is where streams come without
        // stitched-in ads; the plain site player is the fallback order's end.
        let order: Vec<usize> = if self.options.skip_ads { vec![1, 2, 0] } else { vec![0] };
        let mut last_error = String::from("The stream couldn't be opened");
        for (attempt, kind) in order.iter().enumerate() {
            let url = match api::live_playlist_url(login, api::PLAYER_TYPES[*kind]) {
                Ok(url) => url,
                Err(error) => {
                    last_error = error;
                    continue;
                }
            };
            match self.load_master(&url) {
                Ok(variants) => {
                    self.live_variants = variants;
                    self.player_type = *kind;
                    self.mode = Mode::Live;
                    self.choose_variant()?;
                    self.reload_playlist()?;
                    if !self.playlist.has_ads || attempt + 1 == order.len() {
                        return Ok(());
                    }
                    log!("player: ads when asking as {}, trying another way", api::PLAYER_TYPES[*kind]);
                }
                Err(error) => last_error = error,
            }
        }
        if self.live_variants.is_empty() {
            return Err(last_error);
        }
        Ok(())
    }

    fn choose_variant(&mut self) -> Result<(), String> {
        let index = pick_variant(self.variants(), self.options.max_height).ok_or("No quality of this stream can be played on this TV")?;
        self.variant = index;
        let qualities: Vec<(String, u32)> = self.variants().iter().filter(|v| !v.audio_only() && v.height <= 1080).map(|v| (v.name.clone(), v.height)).collect();
        let (name, bitrate) = (self.variants()[index].name.clone(), self.variants()[index].bandwidth / 1000);
        self.update(|state| {
            state.qualities = qualities;
            state.quality = name;
            state.bitrate = bitrate;
        });
        Ok(())
    }

    fn reload_playlist(&mut self) -> Result<(), String> {
        let url = self.variants().get(self.variant).map(|v| v.url.clone()).ok_or("no quality chosen")?;
        let text = match net::get_text(&url) {
            Ok(text) => text,
            // A live stream's playlist goes away when the stream ends.
            // (Replaced, not marked: what's loaded may be the recording's list.)
            Err(error) if error.status == 404 && self.mode == Mode::Live && self.ever_played() => {
                self.playlist = hls::MediaPlaylist { ended: true, ..Default::default() };
                self.playlist_at = Instant::now();
                self.stream_over = true;
                return Ok(());
            }
            Err(error) => return Err(format!("Couldn't load the stream: {error}")),
        };
        self.playlist = hls::parse_media(&text, &url);
        self.playlist_at = Instant::now();
        match self.mode {
            Mode::Live => {
                let complete_end = self.playlist.segments.iter().filter(|s| !s.prefetch).map(|s| s.start + s.duration).fold(0.0, f64::max);
                self.live_edge = self.playlist.elapsed + complete_end;
                self.live_edge_at = Instant::now();
            }
            Mode::Archive => {
                // The recording trails the stream; the live edge is kept from
                // the live playlist and the clock.
                let total = self.playlist.total.max(self.duration_of_list());
                if total > self.edge_now() {
                    self.live_edge = total;
                    self.live_edge_at = Instant::now();
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn duration_of_list(&self) -> f64 {
        self.playlist.segments.last().map(|s| s.start + s.duration).unwrap_or(0.0)
    }

    /// Watching the live moment: the live playlist, near its edge (where
    /// playback starts is a few segments back).
    fn at_live(&self) -> bool {
        self.mode == Mode::Live && !self.stream_over && self.edge_now() - self.position < 15.0
    }

    fn edge_now(&self) -> f64 {
        self.live_edge + self.live_edge_at.elapsed().as_secs_f64()
    }

    /// A segment's place in content time.
    fn segment_start(&self, segment: &hls::Segment) -> f64 {
        match self.mode {
            Mode::Live => self.playlist.elapsed + segment.start,
            _ => segment.start,
        }
    }

    fn start_at_edge(&mut self) {
        self.mode = Mode::Live;
        let complete: Vec<&hls::Segment> = self.playlist.segments.iter().filter(|s| !s.prefetch && !(s.ad && self.options.skip_ads)).collect();
        let back = if self.options.low_latency { 2 } else { 3 };
        let first = complete.iter().rev().nth(back - 1).or(complete.first()).copied();
        self.next_sequence = first.map(|s| s.sequence).or_else(|| self.playlist.segments.first().map(|s| s.sequence));
        let start = first.map(|s| self.segment_start(s)).unwrap_or(self.live_edge);
        self.reset_run(start);
    }

    fn enter_archive(&mut self, archive: &str, time: f64) -> Result<(), String> {
        if self.video_variants.is_empty() {
            self.video_variants = self.load_master(&api::video_playlist_url(archive)?)?;
        }
        self.mode = Mode::Archive;
        self.choose_variant()?;
        self.reload_playlist()?;
        let available = self.duration_of_list();
        self.jump_target(time.clamp(0.0, (available - 4.0).max(0.0)));
        Ok(())
    }

    /// Once told the stream is over, the decoder takes nothing more: a jump
    /// after that needs a fresh one. True when it was replaced.
    fn revive_sink(&mut self, at: f64) -> bool {
        if !self.eos_sent {
            return false;
        }
        self.eos_sent = false;
        let Some(mut config) = self.opened.clone() else { return false };
        config.start = at;
        if let Err(error) = self.sink.open(&config) {
            self.fail(error);
            return false;
        }
        self.sink.set_volume(self.options.volume);
        self.opened = Some(config);
        true
    }

    /// Everything that depends on where playback continues from.
    fn reset_run(&mut self, time: f64) {
        self.queue.clear();
        self.queue_bytes = 0;
        self.fetched_until = time;
        self.run_offset = None;
        self.position = time;
        self.position_at = Instant::now();
        self.last_progress = Instant::now();
        self.all_fetched = false;
        self.finished = false;
    }

    /// After a jump: a decoder ready for data from `self.position` — a new
    /// one when the old is gone or has been told the stream ended, else the
    /// old one emptied.
    fn refresh_sink(&mut self) -> Result<(), String> {
        if self.sink_stale {
            return self.open_sink();
        }
        if !self.revive_sink(self.position) {
            self.sink.flush(self.position);
        }
        Ok(())
    }

    fn jump_target(&mut self, time: f64) {
        self.next_time = time;
        self.next_sequence = None;
        self.skip_before = Some(time);
        self.reset_run(time);
    }

    fn open_sink(&mut self) -> Result<(), String> {
        let variants = self.variants();
        let variant = variants.get(self.variant).ok_or("no quality chosen")?;
        let config = SinkConfig {
            codec: codec_of(variant),
            // Declared for the largest picture this stream has, so changing
            // quality doesn't need a new decoder.
            width: variants.iter().filter(|v| v.height <= 1080).map(|v| v.width).max().unwrap_or(1920).clamp(1280, 1920),
            height: variants.iter().filter(|v| v.height <= 1080).map(|v| v.height).max().unwrap_or(1080).clamp(720, 1080),
            fps: if variants.iter().any(|v| v.fps > 31.0) { 60 } else { 30 },
            live: self.mode == Mode::Live,
            start: self.position,
        };
        if !self.sink_stale && !self.eos_sent && self.opened.as_ref().is_some_and(|open| open.codec == config.codec && open.fps == config.fps && open.width == config.width) {
            self.sink.flush(self.position);
        } else {
            self.sink_stale = false;
            self.eos_sent = false;
            self.sink.open(&config)?;
            self.sink.set_volume(self.options.volume);
            self.opened = Some(config);
        }
        self.started = false;
        Ok(())
    }

    /// The decoder is gone: keep the place and wait.
    fn park(&mut self) {
        if self.parked {
            return;
        }
        log!("player: the TV took the decoder at {:.1} (playing: {})", self.position, self.want_play);
        self.parked = true;
        self.started = false;
        self.failures = 0;
        self.queue.clear();
        self.queue_bytes = 0;
        self.sink.close();
        self.opened_closed();
    }

    fn opened_closed(&mut self) {
        // Marked stale so the next jump makes a new decoder rather than
        // flushing a dead one.
        self.sink_stale = true;
    }

    /// A fresh decoder, continuing where playback was.
    fn recover(&mut self) -> Result<(), String> {
        let now = Instant::now();
        self.recoveries.retain(|at| now.duration_since(*at).as_secs() < 30);
        if self.recoveries.len() >= 4 {
            return Err("The TV keeps taking the video decoder away".into());
        }
        self.recoveries.push(now);
        self.parked = false;
        self.sink_stale = true;
        let position = self.position;
        log!("player: getting a new decoder, continuing at {position:.1}");
        self.relocate(position)
    }

    // ------------------------------------------------------------ commands

    fn take_commands(&mut self) {
        while let Ok(command) = self.commands.try_recv() {
            self.pending.push_back(command);
        }
    }

    /// Commands that don't disturb a download are carried out at once.
    fn light_commands(&mut self) -> bool {
        self.take_commands();
        let mut disruptive = false;
        let mut keep = VecDeque::new();
        while let Some(command) = self.pending.pop_front() {
            match command {
                Command::Play => self.set_playing(true),
                Command::Pause => self.set_playing(false),
                other => {
                    disruptive = true;
                    keep.push_back(other);
                }
            }
        }
        self.pending = keep;
        disruptive
    }

    fn set_playing(&mut self, playing: bool) {
        self.want_play = playing;
        if playing {
            if self.started {
                self.sink.play();
            }
            self.position_at = Instant::now();
            self.last_progress = Instant::now();
        } else {
            self.sink.pause();
        }
    }

    fn handle_commands(&mut self) {
        self.light_commands();
        while let Some(command) = self.pending.pop_front() {
            let result = match command {
                Command::Stop => {
                    self.stop = true;
                    return;
                }
                Command::Seek(time) => self.seek(time),
                Command::GoLive => self.go_live(),
                Command::Quality(height) => self.set_quality(height),
                _ => Ok(()),
            };
            if let Err(error) = result {
                self.fail(error);
            }
        }
    }

    fn jumped(&mut self) {
        self.started = false;
        self.failures = 0;
        let (position, at_live) = (self.position, self.at_live());
        self.update(|state| {
            state.jumps += 1;
            state.position = position;
            state.at_live = at_live;
            state.ad_break = false;
            if matches!(state.phase, Phase::Ended | Phase::Failed(_)) {
                state.phase = Phase::Buffering;
            }
        });
    }

    fn seek(&mut self, time: f64) -> Result<(), String> {
        if self.parked {
            // No decoder to empty: get a new one there.
            self.parked = false;
            self.sink_stale = true;
            self.recoveries.clear();
        }
        self.relocate(time)
    }

    /// Continues playback from `time`, wherever that is: in the clip, the
    /// video, the live playlist or the recording behind it.
    fn relocate(&mut self, time: f64) -> Result<(), String> {
        match self.mode {
            Mode::Clip => {
                let duration = self.clip.last().map(|s| s.pts + s.duration).unwrap_or(0.0);
                let time = time.clamp(0.0, (duration - 1.0).max(0.0));
                // From the keyframe at or before the target.
                self.clip_next = self.clip.iter().rposition(|s| s.video && s.keyframe && s.pts <= time).unwrap_or(0);
                let from = self.clip.get(self.clip_next).map(|s| s.dts).unwrap_or(0.0);
                self.reset_run(from);
                if self.sink_stale {
                    let mut config = self.opened.clone().ok_or("no decoder settings")?;
                    config.start = from;
                    self.sink.open(&config)?;
                    self.sink.set_volume(self.options.volume);
                    self.opened = Some(config);
                    self.sink_stale = false;
                    self.eos_sent = false;
                } else if !self.revive_sink(from) {
                    self.sink.flush(from);
                }
            }
            Mode::Video => {
                let time = time.clamp(0.0, (self.playlist.total.max(self.duration_of_list()) - 3.0).max(0.0));
                self.jump_target(time);
                self.refresh_sink()?;
            }
            Mode::Live | Mode::Archive => return self.relocate_live(time),
        }
        self.jumped();
        Ok(())
    }

    fn relocate_live(&mut self, time: f64) -> Result<(), String> {
        let Source::Live { archive, .. } = self.source.clone() else { return Ok(()) };
        if time >= self.edge_now() - 12.0 && !self.stream_over {
            return self.go_live();
        }
        // Still in the live playlist (the last half minute or so): from there.
        if self.mode != Mode::Live && !self.stream_over {
            let before = (self.mode, self.variant, self.playlist.clone());
            self.mode = Mode::Live;
            if self.choose_variant().and_then(|_| self.reload_playlist()).is_err() {
                (self.mode, self.variant, self.playlist) = before;
            }
        }
        if self.mode == Mode::Live {
            let listed = self.playlist.segments.iter().filter(|s| !s.prefetch).find(|s| self.segment_start(s) + s.duration > time).map(|s| (s.sequence, self.segment_start(s)));
            let covered = self.playlist.segments.first().is_some_and(|s| self.segment_start(s) <= time);
            if let (Some((sequence, _)), true) = (listed, covered) {
                self.reset_run(time);
                self.next_sequence = Some(sequence);
                self.skip_before = Some(time);
                self.refresh_sink()?;
                self.jumped();
                return Ok(());
            }
        }
        match archive {
            Some(archive) => {
                self.enter_archive(&archive, time.max(0.0))?;
                self.refresh_sink()?;
            }
            None => {
                // No recording: only what the live playlist still lists.
                let first = self.playlist.segments.iter().find(|s| !s.prefetch).map(|s| (s.sequence, self.segment_start(s)));
                let Some((sequence, start)) = first else {
                    self.notice(if self.stream_over { "The stream has ended" } else { "Nothing of the stream can be played from there" });
                    return Ok(());
                };
                self.reset_run(start);
                self.next_sequence = Some(sequence);
                self.skip_before = None;
                self.refresh_sink()?;
                self.notice("This channel keeps no recordings: only the last moments can be rewound");
            }
        }
        self.jumped();
        Ok(())
    }

    fn go_live(&mut self) -> Result<(), String> {
        if !matches!(self.source, Source::Live { .. }) {
            return Ok(());
        }
        if self.stream_over {
            self.notice("The stream has ended");
            return Ok(());
        }
        if self.parked {
            self.parked = false;
            self.sink_stale = true;
        }
        self.mode = Mode::Live;
        self.choose_variant()?;
        self.reload_playlist()?;
        self.start_at_edge();
        self.skip_before = None;
        self.refresh_sink()?;
        self.jumped();
        Ok(())
    }

    fn set_quality(&mut self, max_height: u32) -> Result<(), String> {
        self.options.max_height = max_height;
        if self.mode == Mode::Clip {
            return Ok(());
        }
        let before = self.variant;
        self.choose_variant()?;
        if self.variant == before {
            return Ok(());
        }
        // Continue from where playback is, in the new quality.
        let position = self.position;
        self.reload_playlist()?;
        if self.mode == Mode::Live {
            let segment = self.playlist.segments.iter().find(|s| !s.prefetch && self.segment_start(s) + s.duration > position).or(self.playlist.segments.first());
            let Some((sequence, start)) = segment.map(|s| (s.sequence, self.segment_start(s))) else { return Ok(()) };
            self.next_sequence = Some(sequence);
            self.reset_run(start);
        } else {
            self.jump_target(position);
        }
        self.open_sink()?;
        self.jumped();
        Ok(())
    }

    // ------------------------------------------------------------ feeding

    /// Moves queued samples into the decoder and reads back where it is.
    fn pump(&mut self) {
        if self.parked {
            // Nothing to feed or read; the phase says what the viewer sees.
            let phase = if self.want_play { Phase::Buffering } else { Phase::Paused };
            let position = self.position;
            self.update(|state| {
                if !matches!(state.phase, Phase::Failed(_)) {
                    state.phase = phase;
                }
                state.position = position;
                state.buffered = 0.0;
            });
            return;
        }
        let mut fed_any = false;
        let mut full = false;
        while let Some(sample) = self.queue.front() {
            match self.sink.feed(sample.video, sample.pts, &sample.data) {
                Fed::Ok => {
                    fed_any = true;
                    if let Some(done) = self.queue.pop_front() {
                        self.queue_bytes -= done.data.len();
                    }
                }
                Fed::Full => {
                    full = true;
                    break;
                }
                Fed::Error => {
                    // One bad sample isn't the end; a run of them is.
                    self.failures += 1;
                    if let Some(done) = self.queue.pop_front() {
                        self.queue_bytes -= done.data.len();
                    }
                    if self.failures > 100 {
                        // It has stopped taking data: the same cure as a lost decoder.
                        self.park();
                        return;
                    }
                    break;
                }
            }
        }
        if fed_any {
            self.failures = 0;
        }
        if self.all_fetched && !self.eos_sent && self.queue.is_empty() {
            self.eos_sent = true;
            self.sink.end_of_stream();
            log!("player: end of stream at {:.2}", self.fetched_until);
        }
        // Start once there's something to show: the decoder is full, or the
        // first stretch has been handed over.
        let fed_ahead = self.queue.front().map(|s| s.pts).unwrap_or(self.fetched_until) - self.position;
        if !self.started && self.want_play && (full || fed_ahead > 0.7) {
            self.started = true;
            self.sink.play();
            self.position_at = Instant::now();
            self.last_progress = Instant::now();
            log!("player: play at {:.2}", self.position);
        }
        let mut failed = None;
        let mut size = None;
        let mut ended = false;
        for event in self.sink.events() {
            match event {
                SinkEvent::VideoSize(w, h) => size = Some((w, h)),
                SinkEvent::Error(message) => failed = Some(message),
                SinkEvent::Ended => ended = true,
                SinkEvent::Lost => {
                    self.park();
                    return;
                }
            }
        }
        if let Some(position) = self.sink.position() {
            if (position - self.position).abs() > 0.001 {
                self.last_progress = Instant::now();
            }
            // Positions from before a jump can still trickle in.
            if self.started && position >= self.position - 1.5 && position <= self.fetched_until + 1.0 {
                self.position = position;
                self.position_at = Instant::now();
            }
        }
        let duration = match self.mode {
            Mode::Video => self.playlist.total.max(self.duration_of_list()),
            Mode::Clip => self.clip.last().map(|s| s.pts + s.duration).unwrap_or(0.0),
            // Over: the clock stops at the end.
            _ if self.stream_over => self.live_edge,
            _ => self.edge_now(),
        };
        if ended {
            self.finished = true;
        }
        // Over: the decoder says so, or it has everything and has stopped
        // near the end of it.
        let finished = self.finished || (self.eos_sent && self.position >= self.fetched_until - 1.0 && self.last_progress.elapsed().as_millis() > 600);
        let stalled = self.started && self.want_play && self.last_progress.elapsed().as_millis() > 900;
        let can_end = matches!(self.mode, Mode::Video | Mode::Clip) || self.stream_over;
        let phase = if finished && can_end {
            Phase::Ended
        } else if !self.want_play {
            Phase::Paused
        } else if !self.started || stalled {
            if self.ever_played() {
                Phase::Buffering
            } else {
                Phase::Loading
            }
        } else {
            Phase::Playing
        };
        let start = match (&self.source, self.mode) {
            (Source::Live { archive: Some(_), .. }, _) => 0.0,
            (Source::Live { .. }, Mode::Live) => self.playlist.segments.first().map(|s| self.segment_start(s)).unwrap_or(self.position).min(self.position),
            (Source::Live { .. }, _) => 0.0,
            _ => 0.0,
        };
        let (position, buffered, ad_break, at_live) = (self.position, (self.fetched_until - self.position).max(0.0), self.ad_break, self.at_live());
        self.update(|state| {
            if !matches!(state.phase, Phase::Failed(_)) {
                state.phase = match failed {
                    Some(message) => Phase::Failed(message),
                    None => phase,
                };
            }
            state.position = position;
            state.duration = duration.max(position);
            state.start = start;
            state.buffered = buffered;
            state.ad_break = ad_break;
            state.at_live = at_live;
            if let Some(size) = size {
                state.video_size = size;
            }
        });
    }

    fn ever_played(&self) -> bool {
        self.state.lock().map(|state| state.jumps > 0 || matches!(state.phase, Phase::Playing | Phase::Buffering | Phase::Paused)).unwrap_or(false)
    }

    fn wants_more(&self) -> bool {
        if matches!(self.state.lock().map(|s| s.phase.clone()), Ok(Phase::Failed(_))) {
            return false;
        }
        if self.queue_bytes > QUEUE_LIMIT || self.parked {
            return false;
        }
        let ahead = self.fetched_until - self.position;
        match self.mode {
            Mode::Clip => self.clip_next < self.clip.len() && ahead < 6.0,
            // Live: whatever there is, unless paused with plenty in hand.
            Mode::Live => ahead < 10.0,
            Mode::Archive | Mode::Video => ahead < VOD_BUFFER,
        }
    }

    // ------------------------------------------------------------ fetching

    fn download(&mut self, url: &str) -> Result<Vec<u8>, Interrupted> {
        let started = Instant::now();
        let response = net::agent().get(url).call().map_err(|error| Interrupted::Failed(error.to_string()))?;
        let mut bytes = Vec::with_capacity(response.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(256 * 1024));
        let mut reader = response.into_reader().take(96 * 1024 * 1024);
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => bytes.extend_from_slice(&chunk[..count]),
                Err(error) => return Err(Interrupted::Failed(error.to_string())),
            }
            // Keep the decoder fed and the remote answered while this runs.
            if self.light_commands() {
                return Err(Interrupted::Command);
            }
            self.pump();
        }
        let seconds = started.elapsed().as_secs_f64().max(0.001);
        let speed = (bytes.len() as f64 * 8.0 / seconds / 1000.0) as u32;
        self.update(|state| state.speed = speed);
        Ok(bytes)
    }

    fn fetch_next(&mut self) {
        if self.mode == Mode::Clip {
            self.queue_clip();
            return;
        }
        let Some(segment) = self.next_segment() else {
            std::thread::sleep(Duration::from_millis(40));
            return;
        };
        if segment.ad && self.options.skip_ads {
            self.skip_ad(&segment);
            return;
        }
        if self.ad_break {
            self.ad_break = false;
            log!("player: ad break over");
        }
        // With an init segment it's fragmented MP4; without, a transport stream.
        let init = if segment.map.is_some() {
            match self.init_for(&segment) {
                Ok(init) => Some(init),
                Err(Interrupted::Command) => return,
                Err(Interrupted::Failed(error)) => return self.fetch_failed(error),
            }
        } else {
            None
        };
        let bytes = match self.download(&segment.url) {
            Ok(bytes) => bytes,
            Err(Interrupted::Command) => return,
            Err(Interrupted::Failed(error)) => return self.fetch_failed(error),
        };
        let samples = match &init {
            Some(init) => mp4::parse_segment(init, &bytes),
            None => ts::parse_segment(&bytes),
        };
        drop(bytes);
        if samples.is_empty() {
            return self.fetch_failed("a segment had nothing playable in it".into());
        }
        self.failures = 0;
        let start = self.segment_start(&segment);
        self.enqueue(samples, start, segment.duration);
        self.next_sequence = Some(segment.sequence + 1);
        self.next_time = start + segment.duration;
    }

    fn fetch_failed(&mut self, error: String) {
        self.failures += 1;
        log!("player: segment failed ({}): {error}", self.failures);
        if self.failures >= 6 {
            self.fail(format!("The stream stopped arriving: {error}"));
            return;
        }
        // The list may have moved on (live), or the network hiccuped.
        std::thread::sleep(Duration::from_millis(300));
        let _ = self.reload_playlist();
    }

    fn init_for(&mut self, segment: &hls::Segment) -> Result<mp4::Init, Interrupted> {
        let Some(map) = &segment.map else {
            return Err(Interrupted::Failed("this segment has no init segment".into()));
        };
        if let Some(init) = self.inits.get(map) {
            return Ok(init.clone());
        }
        let bytes = self.download(map)?;
        let init = mp4::parse_init(&bytes);
        if init.video().is_none() {
            return Err(Interrupted::Failed("This stream has no picture this TV can play".into()));
        }
        if self.inits.len() > 12 {
            self.inits.clear();
        }
        self.inits.insert(map.clone(), init.clone());
        Ok(init)
    }

    /// The segment to fetch next, reloading the list when it has run out.
    fn next_segment(&mut self) -> Option<hls::Segment> {
        for attempt in 0..2 {
            let found = match self.mode {
                Mode::Live => {
                    // Opened before the stream listed anything: start at its edge once it does.
                    if self.next_sequence.is_none() && self.playlist.segments.iter().any(|s| !s.prefetch) {
                        self.start_at_edge();
                    }
                    match self.next_sequence {
                        None => None,
                        Some(wanted) => {
                            let first = self.playlist.segments.first().map(|s| s.sequence).unwrap_or(0);
                            if wanted < first {
                                // Paused or stalled past what the live list still has.
                                self.fell_behind();
                                return None;
                            }
                            let low_latency = self.options.low_latency;
                            let found = self.playlist.segments.iter().find(|s| s.sequence == wanted && (!s.prefetch || low_latency)).cloned();
                            if found.is_none() && self.playlist.ended && !self.playlist.segments.iter().any(|s| s.sequence >= wanted) {
                                self.stream_ended();
                                return None;
                            }
                            found
                        }
                    }
                }
                _ => {
                    let time = self.next_time;
                    self.playlist.segments.iter().find(|s| s.start + s.duration > time + 0.05).cloned()
                }
            };
            if found.is_some() {
                return found;
            }
            if attempt == 1 {
                break;
            }
            // Nothing new listed: look again, not more often than is useful.
            let wait = match self.mode {
                Mode::Live => 900,
                _ => 4000,
            };
            if self.mode != Mode::Live && self.playlist.ended {
                if self.mode == Mode::Archive && !self.stream_over {
                    // The recording is complete: the stream has ended.
                    self.stream_ended();
                }
                self.finish();
                return None;
            }
            if self.playlist_at.elapsed().as_millis() < wait {
                return None;
            }
            if let Err(error) = self.reload_playlist() {
                self.fetch_failed(error);
                return None;
            }
            if self.mode == Mode::Archive && !self.playlist.segments.iter().any(|s| s.start + s.duration > self.next_time + 0.05) {
                // Caught up with the recording: on to the live playlist.
                self.catch_up_to_live();
                return None;
            }
            if self.mode == Mode::Live && self.playlist.ended && self.next_sequence.is_none_or(|wanted| !self.playlist.segments.iter().any(|s| s.sequence >= wanted)) {
                self.stream_ended();
                return None;
            }
        }
        None
    }

    /// Nothing more to fetch; end-of-stream follows once the queue is fed.
    fn finish(&mut self) {
        if !self.all_fetched {
            self.all_fetched = true;
            log!("player: all segments fetched");
        }
        std::thread::sleep(Duration::from_millis(60));
    }

    fn stream_ended(&mut self) {
        if !self.stream_over {
            self.stream_over = true;
            self.notice("The stream has ended");
        }
        self.finish();
    }

    /// The recording has no more: continue in the live playlist where it
    /// lines up, or at its edge.
    fn catch_up_to_live(&mut self) {
        let time = self.next_time;
        let before = (self.variant, self.playlist.clone());
        self.mode = Mode::Live;
        if self.choose_variant().and_then(|_| self.reload_playlist()).is_err() {
            // Stay with the recording; try again at the next reload.
            self.mode = Mode::Archive;
            (self.variant, self.playlist) = before;
            self.playlist_at = Instant::now();
            return;
        }
        let aligned = self.playlist.segments.iter().find(|s| !s.prefetch && self.segment_start(s) + s.duration > time + 0.05).map(|s| s.sequence);
        match aligned {
            Some(sequence) if self.playlist.segments.first().is_some_and(|s| self.segment_start(s) <= time + 1.0) => {
                self.next_sequence = Some(sequence);
                log!("player: caught up, continuing live at {time:.1}");
            }
            _ => {
                // A gap between the recording and what's live now.
                self.start_at_edge();
                if let Err(error) = self.refresh_sink() {
                    self.fail(error);
                }
                self.jumped();
            }
        }
    }

    fn fell_behind(&mut self) {
        let Source::Live { archive, .. } = self.source.clone() else { return };
        let position = self.position;
        match archive {
            Some(archive) => {
                log!("player: behind the live window, continuing from the recording at {position:.1}");
                // What's queued continues seamlessly into the recording.
                let time = self.fetched_until;
                self.mode = Mode::Archive;
                let entered = (|| -> Result<(), String> {
                    if self.video_variants.is_empty() {
                        self.video_variants = self.load_master(&api::video_playlist_url(&archive)?)?;
                    }
                    self.choose_variant()?;
                    self.reload_playlist()
                })();
                match entered {
                    Ok(()) if self.duration_of_list() > time => {
                        self.next_time = time;
                        self.next_sequence = None;
                    }
                    _ => {
                        // The recording isn't there yet (or at all): back to live.
                        match self.go_live() {
                            Ok(()) => self.notice("Back to live: this moment isn't in the recording yet"),
                            Err(error) => self.fail(error),
                        }
                    }
                }
            }
            None => match self.go_live() {
                Ok(()) => self.notice("Back to live: this channel keeps no recordings to continue from"),
                Err(error) => self.fail(error),
            },
        }
    }

    fn skip_ad(&mut self, segment: &hls::Segment) {
        if !self.ad_break {
            self.ad_break = true;
            log!("player: ad break in the stream ({}), keeping it off screen", segment.title);
        }
        // Another way of asking may come without the break.
        let due = self.tried_alternatives_at.is_none_or(|at| at.elapsed().as_secs() > 20);
        if due {
            self.tried_alternatives_at = Some(Instant::now());
            if self.try_alternative() {
                return;
            }
        }
        self.next_sequence = Some(segment.sequence + 1);
        self.next_time = self.segment_start(segment) + segment.duration;
    }

    /// Looks for a copy of the live stream without the ad break. True when
    /// playback now continues from one.
    fn try_alternative(&mut self) -> bool {
        let Source::Live { login, .. } = self.source.clone() else { return false };
        let current = self.variants().get(self.variant).map(|v| v.id.clone()).unwrap_or_default();
        for kind in (0..api::PLAYER_TYPES.len()).filter(|k| *k != self.player_type) {
            let Ok(url) = api::live_playlist_url(&login, api::PLAYER_TYPES[kind]) else { continue };
            let Ok(text) = net::get_text(&url) else { continue };
            let variants = hls::parse_master(&text);
            let Some(index) = variants.iter().position(|v| v.id == current).or_else(|| pick_variant(&variants, self.options.max_height)) else { continue };
            let Ok(media) = net::get_text(&variants[index].url) else { continue };
            let playlist = hls::parse_media(&media, &variants[index].url);
            if playlist.has_ads || playlist.segments.is_empty() {
                continue;
            }
            log!("player: asking as {} comes without the ad break", api::PLAYER_TYPES[kind]);
            self.player_type = kind;
            self.live_variants = variants;
            self.variant = index;
            self.playlist = playlist;
            self.playlist_at = Instant::now();
            self.ad_break = false;
            // Continue where the stream is now; a different picture size
            // needs nothing new from the decoder.
            let time = self.fetched_until;
            let aligned = self.playlist.segments.iter().find(|s| !s.prefetch && self.playlist.elapsed + s.start + s.duration > time + 0.05).map(|s| s.sequence);
            match aligned {
                Some(sequence) => self.next_sequence = Some(sequence),
                None => {
                    self.start_at_edge();
                    if let Err(error) = self.refresh_sink() {
                        self.fail(error);
                    }
                    self.jumped();
                }
            }
            let _ = self.choose_variant_keeping(index);
            return true;
        }
        false
    }

    fn choose_variant_keeping(&mut self, index: usize) -> Result<(), String> {
        self.variant = index;
        let qualities: Vec<(String, u32)> = self.variants().iter().filter(|v| !v.audio_only() && v.height <= 1080).map(|v| (v.name.clone(), v.height)).collect();
        let name = self.variants().get(index).map(|v| v.name.clone()).unwrap_or_default();
        self.update(|state| {
            state.qualities = qualities;
            state.quality = name;
        });
        Ok(())
    }

    /// Puts a segment's samples on the queue, on the content timeline.
    fn enqueue(&mut self, samples: Vec<mp4::Sample>, segment_start: f64, segment_duration: f64) {
        let Some(first_dts) = samples.first().map(|s| s.dts) else { return };
        let expected = self.fetched_until;
        // Samples before this (content time) are already fed: dropped.
        let mut fed_until = f64::MIN;
        let offset = match self.run_offset {
            // The run continues: this segment follows the last one.
            Some(offset) if (first_dts + offset - expected).abs() < 0.5 => offset,
            // Another source on the same timeline (live ↔ the recording, a
            // copy without ads): its segment covers where the last one ended.
            Some(_) if segment_start - 0.5 <= expected && expected < segment_start + segment_duration => {
                fed_until = expected;
                segment_start - first_dts
            }
            _ => {
                let offset = segment_start - first_dts;
                // A break in the stream's own timeline mid-play (after an ad
                // break, a reconnect of the streamer): jump with it.
                if self.run_offset.is_some() && (segment_start - expected).abs() > 0.5 {
                    log!("player: timeline jumps from {expected:.2} to {segment_start:.2}");
                    self.reset_run(segment_start);
                    if let Err(error) = self.refresh_sink() {
                        self.fail(error);
                    }
                    self.jumped();
                }
                offset
            }
        };
        self.run_offset = Some(offset);
        let mut from_dts = f64::MIN;
        let mut from_pts = f64::MIN;
        if let Some(target) = self.skip_before.take() {
            // After a jump: from the last keyframe at or before the target.
            let keyframe = samples.iter().filter(|s| s.video && s.keyframe && s.pts + offset <= target + 0.01).last().or_else(|| samples.iter().find(|s| s.video && s.keyframe));
            if let Some(keyframe) = keyframe {
                from_dts = keyframe.dts;
                from_pts = keyframe.pts;
                self.position = keyframe.pts + offset;
                self.sink.rebase(self.position);
            }
        } else if fed_until > f64::MIN {
            // Joining another source: the picture resumes at its first
            // keyframe after what's fed (a decoder can't start mid-way),
            // the sound right where it left off.
            if let Some(keyframe) = samples.iter().find(|s| s.video && s.keyframe && s.pts + offset >= fed_until - 0.01) {
                from_dts = keyframe.dts;
            } else {
                from_dts = f64::MAX;
            }
            from_pts = fed_until - offset;
            log!("player: joining another source at {fed_until:.2}");
        }
        let mut until = self.fetched_until;
        for sample in samples {
            if (sample.video && sample.dts < from_dts) || (!sample.video && sample.pts < from_pts) {
                continue;
            }
            let pts = sample.pts + offset;
            until = until.max(sample.dts + offset + sample.duration);
            self.queue_bytes += sample.data.len();
            self.queue.push_back(Queued { video: sample.video, pts, data: sample.data });
        }
        self.fetched_until = until;
    }

    fn queue_clip(&mut self) {
        let end = (self.clip_next + 240).min(self.clip.len());
        let mut until = self.fetched_until;
        for sample in &self.clip[self.clip_next..end] {
            until = until.max(sample.dts + sample.duration);
            self.queue_bytes += sample.data.len();
            self.queue.push_back(Queued { video: sample.video, pts: sample.pts, data: sample.data.clone() });
        }
        self.clip_next = end;
        self.fetched_until = until;
        if self.clip_next >= self.clip.len() {
            self.finish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant(id: &str, height: u32, fps: f32) -> hls::Variant {
        hls::Variant { id: id.into(), name: id.into(), url: format!("https://x/{id}"), bandwidth: height * 4000, width: height * 16 / 9, height, fps, codecs: "avc1.4D401F,mp4a.40.2".into() }
    }

    #[test]
    fn picks_the_best_quality_under_the_cap() {
        let variants = vec![variant("1080p60", 1080, 60.0), variant("720p60", 720, 60.0), variant("720p30", 720, 30.0), variant("480p30", 480, 30.0), variant("audio_only", 0, 0.0)];
        assert_eq!(pick_variant(&variants, 0), Some(0));
        assert_eq!(pick_variant(&variants, 1080), Some(0));
        assert_eq!(pick_variant(&variants, 720), Some(1), "60 fps over 30 at the same size");
        assert_eq!(pick_variant(&variants, 480), Some(3));
        assert_eq!(pick_variant(&variants, 360), Some(3), "nothing that small: the smallest there is");
    }

    #[test]
    fn leaves_out_what_the_tv_cannot_decode() {
        let variants = vec![variant("1440p60", 1440, 60.0), variant("1080p60", 1080, 60.0), variant("audio_only", 0, 0.0)];
        assert_eq!(pick_variant(&variants, 0), Some(1));
        assert_eq!(pick_variant(&[variant("audio_only", 0, 0.0)], 0), None);
    }

    #[test]
    fn codec_from_the_playlist() {
        assert_eq!(codec_of(&variant("a", 720, 30.0)), "H264");
        let mut hevc = variant("b", 1080, 60.0);
        hevc.codecs = "hev1.1.6.L123,mp4a.40.2".into();
        assert_eq!(codec_of(&hevc), "H265");
    }
}
