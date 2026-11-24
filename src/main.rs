/// The toolchain's glibc predates `getauxval` (2.16), which Rust's runtime
/// calls: answer it from /proc/self/auxv.
#[cfg(target_arch = "arm")]
#[no_mangle]
pub extern "C" fn getauxval(kind: std::ffi::c_ulong) -> std::ffi::c_ulong {
    extern "C" {
        fn open(path: *const std::ffi::c_char, flags: i32, ...) -> i32;
        fn read(fd: i32, buf: *mut u8, n: usize) -> isize;
        fn close(fd: i32) -> i32;
    }
    unsafe {
        let fd = open(c"/proc/self/auxv".as_ptr(), 0);
        if fd < 0 {
            return 0;
        }
        let mut pair = [0u8; 8];
        let mut found = 0;
        while read(fd, pair.as_mut_ptr(), 8) == 8 {
            let key = u32::from_ne_bytes([pair[0], pair[1], pair[2], pair[3]]);
            if key as std::ffi::c_ulong == kind {
                found = u32::from_ne_bytes([pair[4], pair[5], pair[6], pair[7]]) as std::ffi::c_ulong;
                break;
            }
        }
        close(fd);
        found
    }
}

#[macro_use]
mod log;
mod gfx;
mod media;
mod net;
mod platform;
mod player;
mod remote;
#[cfg(target_arch = "arm")]
mod spike;
mod store;
mod twitch;
mod ui;

use platform::sdl::{self, Event, Key};

/// Steps through `TN_SCRIPT` (or the launch parameter `script`): a way to
/// drive the app without a remote, for screenshots and checks.
/// `wait:1.5,key:down,key:ok,text:chess,shot:/tmp/a.png,quit`
pub(crate) struct Script {
    steps: std::collections::VecDeque<String>,
    wait_until: std::time::Instant,
}

impl Script {
    fn new(text: &str) -> Script {
        Script { steps: text.split(',').map(|step| step.trim().to_string()).filter(|step| !step.is_empty()).collect(), wait_until: std::time::Instant::now() }
    }

    pub(crate) fn key(name: &str) -> Option<Key> {
        Some(match name {
            "up" => Key::Up,
            "down" => Key::Down,
            "left" => Key::Left,
            "right" => Key::Right,
            "ok" => Key::Ok,
            "back" => Key::Back,
            "red" => Key::Red,
            "green" => Key::Green,
            "yellow" => Key::Yellow,
            "blue" => Key::Blue,
            "play" => Key::Play,
            "pause" => Key::Pause,
            "playpause" => Key::PlayPause,
            "rew" => Key::Rewind,
            "ff" => Key::FastForward,
            "stop" => Key::Stop,
            "chup" => Key::ChannelUp,
            "chdown" => Key::ChannelDown,
            "info" => Key::Info,
            digit if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() => Key::Digit(digit.as_bytes()[0] - b'0'),
            _ => return None,
        })
    }

    /// Runs the steps that are due. Returns a path when a screenshot is wanted.
    fn step(&mut self, app: &mut ui::App) -> Option<String> {
        while std::time::Instant::now() >= self.wait_until {
            let step = self.steps.pop_front()?;
            let (command, argument) = step.split_once(':').unwrap_or((step.as_str(), ""));
            match command {
                "wait" => self.wait_until = std::time::Instant::now() + std::time::Duration::from_secs_f64(argument.parse().unwrap_or(1.0)),
                "key" => match Self::key(argument) {
                    Some(key) => app.event(Event::Key { key, repeat: false }),
                    None => log!("script: unknown key {argument}"),
                },
                "text" => app.event(Event::Text(argument.to_string())),
                "click" => {
                    if let Some((x, y)) = argument.split_once('x') {
                        app.event(Event::Click { x: x.parse().unwrap_or(0.0), y: y.parse().unwrap_or(0.0) });
                    }
                }
                "shot" => return Some(argument.to_string()),
                "quit" => app.quit = true,
                other => log!("script: unknown step {other}"),
            }
        }
        None
    }
}

fn save_screenshot(app: &mut ui::App, path: &str) {
    let (width, height, pixels) = app.shared().r.read_pixels();
    match image::RgbaImage::from_raw(width, height, pixels) {
        Some(picture) => {
            // Opaque: a see-through frame would otherwise save as nothing.
            let mut picture = image::DynamicImage::ImageRgba8(picture).to_rgb8();
            if width > 1920 {
                picture = image::imageops::resize(&picture, 1920, 1080, image::imageops::FilterType::Triangle);
            }
            match picture.save(path) {
                Ok(()) => log!("screenshot: {path}"),
                Err(error) => log!("screenshot: {error}"),
            }
        }
        None => log!("screenshot: bad frame"),
    }
}

fn resources() -> std::path::PathBuf {
    if let Ok(custom) = std::env::var("TN_RESOURCES") {
        return custom.into();
    }
    let beside = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()));
    match beside {
        Some(dir) if dir.join("fonts").exists() => dir,
        _ => std::path::PathBuf::from("pkg"),
    }
}

fn run(launch: &serde_json::Value) {
    let window = match sdl::Window::open() {
        Ok(window) => window,
        Err(error) => {
            log!("window: {error}");
            return;
        }
    };
    #[cfg(target_arch = "arm")]
    log!("window {}x{}, see-through={}", window.width, window.height, platform::webos::make_see_through(window.raw));
    let mut app = ui::App::new(window.width, window.height, &resources());
    let parameters = &launch["parameters"];
    if let Some(login) = parameters["channel"].as_str() {
        app.play(ui::PlayRequest::Live { login: login.to_lowercase(), from_start: false });
    } else if let Some(id) = parameters["video"].as_str() {
        app.play(ui::PlayRequest::Video { id: id.to_string(), start: parameters["position"].as_f64() });
    } else if let Some(slug) = parameters["clip"].as_str() {
        app.play(ui::PlayRequest::Clip { slug: slug.to_string() });
    }
    let script_text = std::env::var("TN_SCRIPT").ok().or_else(|| parameters["script"].as_str().map(str::to_string));
    let mut script = script_text.map(|text| Script::new(&text));
    let remote = if app.shared().store.data.settings.remote_control { remote::Remote::start() } else { None };
    let mut background = false;
    let mut last_present = std::time::Instant::now();
    loop {
        while let Some(event) = window.poll() {
            match event {
                Event::Background => background = true,
                Event::Foreground => {
                    background = false;
                    #[cfg(target_arch = "arm")]
                    platform::webos::make_see_through(window.raw);
                }
                _ => {}
            }
            app.event(event);
        }
        let asked = remote.as_ref().is_some_and(|remote| remote.poll(&mut app));
        let shot = script.as_mut().and_then(|script| script.step(&mut app));
        if app.quit {
            break;
        }
        let wanted = app.update() || asked;
        if background {
            sdl::delay(50);
            continue;
        }
        // Still screens aren't redrawn; with video behind, a slow heartbeat
        // keeps the surface presented.
        let heartbeat = last_present.elapsed().as_millis() > if app.see_through() { 500 } else { 2000 };
        if wanted || heartbeat || shot.is_some() {
            app.draw();
            if let Some(path) = shot {
                save_screenshot(&mut app, &path);
            }
            window.swap();
            last_present = std::time::Instant::now();
        } else {
            sdl::delay(8);
        }
    }
    app.shutdown();
}

fn main() {
    log::init();
    let args: Vec<String> = std::env::args().collect();
    log!("twitchnative {} starting {args:?}", env!("CARGO_PKG_VERSION"));
    if args.get(1).map(String::as_str) == Some("probe") {
        probe();
        return;
    }
    // The TV's app manager passes the launch as JSON in the first argument.
    let launch: serde_json::Value = args.get(1).and_then(|a| serde_json::from_str(a).ok()).unwrap_or_default();
    #[cfg(target_arch = "arm")]
    if launch["parameters"]["spike"].as_bool() == Some(true) {
        let login = launch["parameters"]["channel"].as_str().unwrap_or("twitch").to_string();
        spike::run(login, launch["parameters"]["seconds"].as_u64().unwrap_or(25));
        leave();
    }
    run(&launch);
    leave();
}

/// Ends the process without running exit handlers under live library threads.
fn leave() -> ! {
    extern "C" {
        fn _exit(code: i32) -> !;
    }
    unsafe { _exit(0) }
}

/// `twitchnative probe`: asks Twitch each kind of question once and prints
/// what came back, to check the queries against the real service.
fn probe() {
    use twitch::api;
    macro_rules! show {
        ($name:expr, $result:expr, $describe:expr) => {
            match $result {
                Ok(value) => println!("ok   {:<18} {}", $name, $describe(&value)),
                Err(error) => println!("FAIL {:<18} {error}", $name),
            }
        };
    }
    let streams = api::top_streams(None, 30);
    show!("top_streams", &streams, |p: &api::Page<api::Stream>| format!("{} streams, more={}, first={:?}", p.items.len(), p.cursor.is_some(), p.items.first().map(|s| (&s.login, s.viewers, &s.game))));
    let first = streams.ok().and_then(|p| p.items.into_iter().next());
    show!("featured_streams", api::featured_streams(), |v: &Vec<api::Stream>| format!("{} streams", v.len()));
    let games = api::top_games(None, 30);
    show!("top_games", &games, |p: &api::Page<api::Game>| format!("{} games, first={:?}", p.items.len(), p.items.first().map(|g| (&g.name, g.viewers, &g.box_art))));
    if let Some(game) = games.ok().and_then(|p| p.items.into_iter().next()) {
        show!("game_by_id", api::game_by_id(&game.id), |g: &api::Game| g.name.clone());
        show!("game_streams", api::game_streams(&game.id, None, 100), |p: &api::Page<api::Stream>| format!("{} streams, more={}", p.items.len(), p.cursor.is_some()));
        show!("game_videos", api::game_videos(&game.id, None, 20), |p: &api::Page<api::Video>| format!("{} videos, first={:?}", p.items.len(), p.items.first().map(|v| (&v.title, v.duration, &v.login))));
        show!("game_clips", api::game_clips(&game.id, "LAST_WEEK", None, 20), |p: &api::Page<api::Clip>| format!("{} clips, first={:?}", p.items.len(), p.items.first().map(|c| (&c.title, c.duration, c.views))));
    }
    let Some(stream) = first else { return };
    let login = stream.login.clone();
    show!("channel", api::channel(&login), |c: &api::Channel| format!("{} followers={} live={} archive={:?}", c.name, c.followers, c.stream.is_some(), c.stream.as_ref().and_then(|s| s.archive_id.clone())));
    show!("channels", api::channels(&[login.clone(), "twitch".into(), "nosuchuser00112233".into()]), |v: &Vec<api::Channel>| format!("{} of 3", v.len()));
    let videos = api::channel_videos(&login, "ARCHIVE", None, 10);
    show!("channel_videos", &videos, |p: &api::Page<api::Video>| format!("{} videos, first={:?}", p.items.len(), p.items.first().map(|v| (&v.id, v.duration, v.recording, &v.storyboard))));
    show!("channel_highlights", api::channel_videos(&login, "HIGHLIGHT", None, 10), |p: &api::Page<api::Video>| format!("{} videos", p.items.len()));
    let clips = api::channel_clips(&login, "LAST_WEEK", None, 10);
    show!("channel_clips", &clips, |p: &api::Page<api::Clip>| format!("{} clips", p.items.len()));
    show!("search", api::search("chess"), |r: &api::SearchResults| format!("{} channels, {} games, {} streams", r.channels.len(), r.games.len(), r.streams.len()));
    for kind in api::PLAYER_TYPES {
        let url = api::live_playlist_url(&login, kind);
        let described = url.and_then(|url| net::get_text(&url).map_err(|e| e.to_string())).map(|master| {
            let variants = twitch::hls::parse_master(&master);
            let media = variants.first().and_then(|v| net::get_text(&v.url).ok().map(|text| twitch::hls::parse_media(&text, &v.url)));
            format!("{} qualities {:?}, segments={:?} ads={:?}", variants.len(), variants.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), media.as_ref().map(|m| m.segments.len()), media.as_ref().map(|m| m.has_ads))
        });
        show!(format!("live as {kind}"), described, |s: &String| s.clone());
    }
    if let Some(video) = videos.ok().and_then(|p| p.items.into_iter().find(|v| !v.recording)) {
        show!("video_by_id", api::video_by_id(&video.id), |v: &api::Video| format!("{} {}s", v.title, v.duration));
        show!("video_chapters", api::video_chapters(&video.id), |c: &Vec<api::Chapter>| format!("{} chapters {:?}", c.len(), c.first()));
        show!("video_comments", api::video_comments(&video.id, 600.0), |c: &Vec<api::Comment>| format!("{} comments, first={:?}", c.len(), c.first().map(|c| (&c.name, c.offset))));
        let described = api::video_playlist_url(&video.id).and_then(|url| net::get_text(&url).map_err(|e| e.to_string())).map(|master| {
            let variants = twitch::hls::parse_master(&master);
            let media = variants.first().and_then(|v| net::get_text(&v.url).ok().map(|text| twitch::hls::parse_media(&text, &v.url)));
            format!("{} qualities, segments={:?} ended={:?} total={:?}", variants.len(), media.as_ref().map(|m| m.segments.len()), media.as_ref().map(|m| m.ended), media.as_ref().map(|m| m.total))
        });
        show!("video playlist", described, |s: &String| s.clone());
    }
    if let Some(clip) = clips.ok().and_then(|p| p.items.into_iter().next()) {
        show!("clip_sources", api::clip_sources(&clip.slug), |(c, sources): &(api::Clip, Vec<api::ClipSource>)| format!("{} {:?}", c.title, sources.iter().map(|s| (&s.quality, s.fps)).collect::<Vec<_>>()));
    }
    show!("current_user", api::current_user(), |a: &api::Account| a.login.clone());
}
