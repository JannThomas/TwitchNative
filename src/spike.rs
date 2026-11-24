//! The first proof that this TV plays a Twitch stream through the hardware
//! decoder: no interface, one channel, a fixed number of seconds.
//! `luna-send … launch '{"id":"…","params":{"spike":true,"channel":"…"}}'`.

use crate::media::{mp4, starfish};
use crate::platform::{sdl, webos};
use crate::twitch::hls;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[link(name = "GLESv2")]
extern "C" {
    fn glClearColor(r: f32, g: f32, b: f32, a: f32);
    fn glClear(mask: u32);
    fn glViewport(x: i32, y: i32, w: i32, h: i32);
}

fn playlist_url(login: &str) -> Result<String, String> {
    let body = serde_json::json!({
        "query": "query($login:String!){streamPlaybackAccessToken(channelName:$login,params:{platform:\"web\",playerBackend:\"mediaplayer\",playerType:\"site\"}){value signature}}",
        "variables": {"login": login}
    });
    let reply = crate::net::post_json("https://gql.twitch.tv/gql", &[("Client-ID", "kimne78kx3ncx6brgo4mv6wki5h1ko")], &body)
        .map_err(|e| e.to_string())?;
    let token = &reply["data"]["streamPlaybackAccessToken"];
    let (value, signature) = (token["value"].as_str().ok_or("no token")?, token["signature"].as_str().ok_or("no signature")?);
    Ok(format!(
        "https://usher.ttvnw.net/api/channel/hls/{login}.m3u8?sig={signature}&token={}&allow_source=true&allow_audio_only=true&fast_bread=true&p=12345&player_backend=mediaplayer&playlist_include_framerate=true&supported_codecs=h264&platform=web",
        crate::net::urlencode(value)
    ))
}

fn play(login: &str, window_id: &str, stop: &AtomicBool) -> Result<(), String> {
    let started = Instant::now();
    let master = crate::net::get_text(&playlist_url(login)?).map_err(|e| e.to_string())?;
    let variants = hls::parse_master(&master);
    let variant = variants.iter().find(|v| v.height <= 1080 && !v.audio_only()).ok_or("no variant")?;
    log!("spike: {} {}x{}@{} after {} ms", variant.name, variant.width, variant.height, variant.fps, started.elapsed().as_millis());
    let app = webos::app_id();
    let mut pipeline = starfish::Pipeline::load(&starfish::Config {
        app_id: &app,
        window_id,
        video_codec: "H264",
        width: variant.width.max(1280),
        height: variant.height.max(720),
        fps: if variant.fps > 31.0 { 60 } else { 30 },
        live: true,
    })
    .ok_or("pipeline load failed")?;
    log!("spike: loaded after {} ms", started.elapsed().as_millis());
    pipeline.set_volume(12);
    let mut init: Option<(String, mp4::Init)> = None;
    let mut next_sequence = 0u64;
    let mut base: Option<f64> = None;
    let mut playing = false;
    let (mut fed_video, mut fed_audio, mut full) = (0u32, 0u32, 0u32);
    let mut ticks = 0u32;
    while !stop.load(Ordering::Relaxed) {
        let playlist = hls::parse_media(&crate::net::get_text(&variant.url).map_err(|e| e.to_string())?, &variant.url);
        let complete: Vec<&hls::Segment> = playlist.segments.iter().filter(|s| !s.prefetch).collect();
        if next_sequence == 0 {
            next_sequence = complete.iter().rev().nth(2).map(|s| s.sequence).unwrap_or(0);
        }
        let from = next_sequence;
        for segment in complete.iter().filter(|s| s.sequence >= from) {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if let Some(map) = &segment.map {
                if init.as_ref().map(|(url, _)| url) != Some(map) {
                    let bytes = crate::net::get_bytes(map).map_err(|e| e.to_string())?;
                    init = Some((map.clone(), mp4::parse_init(&bytes)));
                }
            }
            let Some((_, tracks)) = &init else { return Err("no init segment".into()) };
            let fetch = Instant::now();
            let bytes = crate::net::get_bytes(&segment.url).map_err(|e| e.to_string())?;
            let samples = mp4::parse_segment(tracks, &bytes);
            log!("spike: segment {} {} bytes in {} ms, {} samples, ad={}", segment.sequence, bytes.len(), fetch.elapsed().as_millis(), samples.len(), segment.ad);
            for sample in &samples {
                let origin = *base.get_or_insert(sample.dts);
                let pts = sample.pts - origin;
                loop {
                    match pipeline.feed(sample.video, pts, &sample.data) {
                        starfish::FeedResult::Ok => break,
                        starfish::FeedResult::Full => {
                            full += 1;
                            std::thread::sleep(Duration::from_millis(15));
                            if stop.load(Ordering::Relaxed) {
                                break;
                            }
                        }
                        starfish::FeedResult::Error => {
                            log!("spike: feed error at {pts:.3}");
                            break;
                        }
                    }
                }
                if sample.video { fed_video += 1 } else { fed_audio += 1 }
            }
            next_sequence = segment.sequence + 1;
            if !playing {
                playing = true;
                log!("spike: play -> {} after {} ms", pipeline.play(), started.elapsed().as_millis());
            }
            for event in pipeline.events() {
                if event.kind == starfish::EVENT_TIME {
                    ticks += 1;
                    if ticks % 10 != 1 {
                        continue;
                    }
                }
                let mut text = event.text.clone();
                text.truncate(300);
                log!("spike: event {} num={} {}", event.kind, event.number, text);
            }
        }
        log!("spike: fed video={fed_video} audio={fed_audio} full={full}");
        std::thread::sleep(Duration::from_millis(1000));
    }
    pipeline.unload();
    Ok(())
}

pub fn run(login: String, seconds: u64) {
    let window = match sdl::Window::open() {
        Ok(window) => window,
        Err(error) => {
            log!("window: {error}");
            return;
        }
    };
    log!("window {}x{}, see-through={}", window.width, window.height, webos::make_see_through(window.raw));
    let Some(video) = webos::VideoWindow::create() else { return };
    log!("video window {}", video.id);
    let stop = Arc::new(AtomicBool::new(false));
    let worker = {
        let stop = stop.clone();
        let id = video.id.clone();
        std::thread::spawn(move || {
            if let Err(error) = play(&login, &id, &stop) {
                log!("spike: failed: {error}");
            }
        })
    };
    let started = Instant::now();
    'main: while started.elapsed().as_secs() < seconds {
        while let Some(event) = window.poll() {
            log!("event {event:?}");
            if matches!(event, sdl::Event::Quit | sdl::Event::Key { key: sdl::Key::Back | sdl::Key::Exit, .. } | sdl::Event::Background) {
                break 'main;
            }
        }
        unsafe {
            glViewport(0, 0, window.width, window.height);
            glClearColor(0.0, 0.0, 0.0, 0.0);
            glClear(0x4000);
        }
        window.swap();
    }
    stop.store(true, Ordering::Relaxed);
    let _ = worker.join();
    drop(video);
    log!("spike: done");
}
