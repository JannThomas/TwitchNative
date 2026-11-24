//! Where decoded-to-be samples go: the TV's hardware decoder, or — on a
//! desktop, where there is none — a clock that consumes them in real time so
//! everything above it runs the same.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fed {
    Ok,
    /// The decoder's buffer is full: offer the same sample again shortly.
    Full,
    Error,
}

/// (The desktop stand-in only ever reports a size and losing the decoder.)
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(not(target_arch = "arm"), allow(dead_code))]
pub enum SinkEvent {
    VideoSize(u32, u32),
    Ended,
    /// The TV took the decoder back (it does after a few minutes of pause,
    /// or for another app): nothing more can be fed until it's reopened.
    Lost,
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct SinkConfig {
    /// "H264", "H265" or "AV1".
    pub codec: &'static str,
    /// The largest picture that will be fed.
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub live: bool,
    /// Content time the first samples will carry.
    pub start: f64,
}

pub trait Sink: Send {
    /// (Re)creates the decoder for a stream of this shape.
    fn open(&mut self, config: &SinkConfig) -> Result<(), String>;
    /// One video access unit or audio frame at `pts` seconds of content time.
    fn feed(&mut self, video: bool, pts: f64, data: &[u8]) -> Fed;
    fn play(&mut self);
    fn pause(&mut self);
    /// Drops what's buffered; what is fed next starts at `to`.
    fn flush(&mut self, to: f64);
    /// Right after a flush, before anything is fed: the first sample will
    /// carry `to` after all (the keyframe before the place asked for).
    fn rebase(&mut self, to: f64);
    /// Where playback is, in content time, once it's known.
    fn position(&mut self) -> Option<f64>;
    fn events(&mut self) -> Vec<SinkEvent>;
    fn set_volume(&mut self, volume: u32);
    fn end_of_stream(&mut self);
    fn close(&mut self);
}

/// The desktop stand-in: plays nothing, keeps time.
pub struct ClockSink {
    playing: bool,
    /// Content time at `since`.
    anchor: f64,
    since: std::time::Instant,
    /// The newest content time fed.
    fed_until: f64,
    opened: bool,
    announced: bool,
    size: (u32, u32),
    paused_at: Option<std::time::Instant>,
    /// Told the stream ends: like the TV's, it takes nothing more.
    ended: bool,
    reported_end: bool,
}

impl ClockSink {
    pub fn new() -> ClockSink {
        ClockSink { playing: false, anchor: 0.0, since: std::time::Instant::now(), fed_until: 0.0, opened: false, announced: false, size: (0, 0), paused_at: None, ended: false, reported_end: false }
    }

    fn now(&self) -> f64 {
        if self.playing {
            (self.anchor + self.since.elapsed().as_secs_f64()).min(self.fed_until.max(self.anchor))
        } else {
            self.anchor
        }
    }
}

impl Sink for ClockSink {
    fn open(&mut self, config: &SinkConfig) -> Result<(), String> {
        self.opened = true;
        self.announced = false;
        self.ended = false;
        self.reported_end = false;
        self.size = (config.width, config.height);
        self.anchor = config.start;
        self.fed_until = config.start;
        self.since = std::time::Instant::now();
        Ok(())
    }

    fn feed(&mut self, _video: bool, pts: f64, _data: &[u8]) -> Fed {
        if !self.opened || self.ended {
            return Fed::Error;
        }
        // A decoder holds a few seconds; so does this.
        if pts > self.now() + 4.0 {
            return Fed::Full;
        }
        self.fed_until = self.fed_until.max(pts);
        Fed::Ok
    }

    fn play(&mut self) {
        if !self.playing {
            self.since = std::time::Instant::now();
            self.playing = true;
        }
        self.paused_at = None;
    }

    fn pause(&mut self) {
        self.anchor = self.now();
        self.playing = false;
        self.paused_at = Some(std::time::Instant::now());
    }

    fn flush(&mut self, to: f64) {
        // Like the TV's: after end-of-stream only a new one takes data.
        self.reported_end = false;
        self.anchor = to;
        self.fed_until = to;
        self.since = std::time::Instant::now();
    }

    fn rebase(&mut self, to: f64) {
        self.flush(to);
    }

    fn position(&mut self) -> Option<f64> {
        self.opened.then(|| self.now())
    }

    fn events(&mut self) -> Vec<SinkEvent> {
        // `TN_TEST_LOSE=<seconds>`: the decoder is "taken" that long into a
        // pause, as the TV does after a few minutes.
        if let (Some(at), Some(after)) = (self.paused_at, std::env::var("TN_TEST_LOSE").ok().and_then(|v| v.parse::<f64>().ok())) {
            if self.opened && at.elapsed().as_secs_f64() > after {
                self.paused_at = None;
                self.opened = false;
                return vec![SinkEvent::Lost];
            }
        }
        if self.opened && self.ended && !self.reported_end && self.now() >= self.fed_until - 0.05 {
            self.reported_end = true;
            return vec![SinkEvent::Ended];
        }
        if self.opened && !self.announced && self.fed_until > self.anchor {
            self.announced = true;
            return vec![SinkEvent::VideoSize(self.size.0, self.size.1)];
        }
        Vec::new()
    }

    fn set_volume(&mut self, _volume: u32) {}
    fn end_of_stream(&mut self) {
        self.ended = true;
    }
    fn close(&mut self) {
        self.opened = false;
    }
}

#[cfg(target_arch = "arm")]
pub use tv::TvSink;

#[cfg(target_arch = "arm")]
mod tv {
    use super::*;
    use crate::media::starfish::{self, FeedResult, Pipeline};

    /// Samples are fed this far into the pipeline's own clock, never at its
    /// zero: a stream whose first timestamp is exactly 0 doesn't start.
    const LEAD: f64 = 1.0;

    /// The TV's decoder, drawing into the video window with ID `window`.
    pub struct TvSink {
        window: String,
        pipeline: Option<Pipeline>,
        position: Option<f64>,
        /// What the pipeline's clock reads when content time is zero.
        offset: f64,
        volume: u32,
        size: (u32, u32),
        logged: u32,
        ticks: u32,
    }

    impl TvSink {
        pub fn new(window: String) -> TvSink {
            TvSink { window, pipeline: None, position: None, offset: 0.0, volume: 100, size: (0, 0), logged: 0, ticks: 0 }
        }
    }

    impl Sink for TvSink {
        fn open(&mut self, config: &SinkConfig) -> Result<(), String> {
            self.close();
            let app = crate::platform::webos::app_id();
            let pipeline = Pipeline::load(&starfish::Config {
                app_id: &app,
                window_id: &self.window,
                video_codec: config.codec,
                // The decoder is reserved for what's declared: 1080p60 covers
                // everything Twitch sends in H.264 and loads on this TV.
                width: config.width.max(1280),
                height: config.height.max(720),
                fps: config.fps,
            })
            .ok_or("The TV's video player didn't start")?;
            pipeline.set_volume(self.volume);
            self.pipeline = Some(pipeline);
            self.position = None;
            // The pipeline's clock starts at zero: content time is carried as
            // an offset from where this session began.
            self.offset = config.start;
            self.logged = 0;
            self.ticks = 0;
            Ok(())
        }

        fn feed(&mut self, video: bool, pts: f64, data: &[u8]) -> Fed {
            let Some(pipeline) = &self.pipeline else { return Fed::Error };
            match pipeline.feed(video, pts - self.offset + LEAD, data) {
                FeedResult::Ok => Fed::Ok,
                FeedResult::Full => Fed::Full,
                FeedResult::Error => Fed::Error,
            }
        }

        fn play(&mut self) {
            if let Some(pipeline) = &self.pipeline {
                pipeline.play();
            }
        }

        fn pause(&mut self) {
            if let Some(pipeline) = &self.pipeline {
                pipeline.pause();
            }
        }

        fn flush(&mut self, to: f64) {
            if let Some(pipeline) = &self.pipeline {
                // Seeking the pipeline to its own zero empties it; content
                // time continues from `to`.
                let ok = pipeline.seek(0.0);
                log!("sink: flush to {to:.2} -> {ok}");
                self.offset = to;
                self.position = None;
                self.ticks = 0;
            }
        }

        fn rebase(&mut self, to: f64) {
            self.offset = to;
        }

        fn position(&mut self) -> Option<f64> {
            self.position
        }

        fn events(&mut self) -> Vec<SinkEvent> {
            let Some(pipeline) = &self.pipeline else { return Vec::new() };
            let mut out = Vec::new();
            for event in pipeline.events() {
                match event.kind {
                    starfish::EVENT_TIME => {
                        // Nanoseconds on the pipeline's clock.
                        self.position = Some(event.number as f64 / 1e9 + self.offset - LEAD);
                        self.ticks += 1;
                        if self.ticks <= 2 || self.ticks % 100 == 0 {
                            log!("sink: time {} -> {:.2}", event.number, self.position.unwrap_or(0.0));
                        }
                    }
                    starfish::EVENT_VIDEO_INFO => {
                        let info: serde_json::Value = serde_json::from_str(&event.text).unwrap_or_default();
                        let find = |name: &str| info["video"][name].as_u64().or_else(|| info[name].as_u64()).unwrap_or(0) as u32;
                        let size = (find("width"), find("height"));
                        log!("sink: video info {}", event.text.chars().take(200).collect::<String>());
                        if size.0 > 0 && size != self.size {
                            self.size = size;
                            out.push(SinkEvent::VideoSize(size.0, size.1));
                        }
                    }
                    starfish::EVENT_ERROR => {
                        log!("sink: error {} {}", event.number, event.text);
                        out.push(match event.number {
                            600 => SinkEvent::Lost,
                            601 => SinkEvent::Error("The TV has no free video decoder for this stream".into()),
                            other => SinkEvent::Error(format!("The TV's video player reported error {other}")),
                        });
                    }
                    starfish::EVENT_ENDED => out.push(SinkEvent::Ended),
                    // 48/49: frames shown and dropped since the last tick.
                    45 | 48 | 49 => {}
                    other => {
                        if self.logged < 60 {
                            self.logged += 1;
                            log!("sink: event {other} num={} {}", event.number, event.text.chars().take(160).collect::<String>());
                        }
                    }
                }
            }
            out
        }

        fn set_volume(&mut self, volume: u32) {
            self.volume = volume;
            if let Some(pipeline) = &self.pipeline {
                pipeline.set_volume(volume);
            }
        }

        fn end_of_stream(&mut self) {
            if let Some(pipeline) = &self.pipeline {
                pipeline.end_of_stream();
            }
        }

        fn close(&mut self) {
            if let Some(mut pipeline) = self.pipeline.take() {
                pipeline.unload();
            }
            self.size = (0, 0);
        }
    }
}
