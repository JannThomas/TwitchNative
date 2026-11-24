//! The TV's hardware decoder, through LG's StarfishMediaAPIs (libplayerAPIs):
//! a C++ class driven here through its mangled symbols. The app feeds it
//! elementary streams (Annex-B video, ADTS audio) with timestamps and the TV
//! decodes, syncs and shows them in the video window.
//!
//! The call sequence and its hazards are those PlxNative worked out
//! (github.com/plxnative/plx-native, GPL-3.0-or-later, src/starfish.c).

use crate::platform::webos;
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

type Callback = extern "C" fn(c_int, i64, *const c_char, *mut c_void);

struct Api {
    ctor: unsafe extern "C" fn(*mut u8, *const c_char),
    dtor: unsafe extern "C" fn(*mut u8),
    load: unsafe extern "C" fn(*mut u8, *const c_char, Callback, *mut c_void) -> c_int,
    /// Returns a std::string through a hidden first argument.
    feed: unsafe extern "C" fn(*mut u8, *mut u8, *const c_char),
    play: unsafe extern "C" fn(*mut u8) -> c_int,
    pause: unsafe extern "C" fn(*mut u8) -> c_int,
    unload: unsafe extern "C" fn(*mut u8) -> c_int,
    notify_foreground: unsafe extern "C" fn(*mut u8),
    seek: unsafe extern "C" fn(*mut u8, *const c_char) -> c_int,
    set_volume: unsafe extern "C" fn(*mut u8, *const c_char) -> c_int,
    push_eos: unsafe extern "C" fn(*mut u8) -> c_int,
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        let handle = webos::library(c"libplayerAPIs.so.1");
        if handle.is_null() {
            log!("starfish: libplayerAPIs.so.1 not found");
            return None;
        }
        let find = |name: &CStr| {
            let pointer = webos::library_symbol(handle, name);
            if pointer.is_null() {
                log!("starfish: missing {}", name.to_string_lossy());
            }
            pointer
        };
        macro_rules! bind {
            ($name:literal) => {{
                let pointer = find($name);
                if pointer.is_null() {
                    return None;
                }
                unsafe { std::mem::transmute(pointer) }
            }};
        }
        Some(Api {
            ctor: bind!(c"_ZN17StarfishMediaAPIsC1EPKc"),
            dtor: bind!(c"_ZN17StarfishMediaAPIsD1Ev"),
            load: bind!(c"_ZN17StarfishMediaAPIs4LoadEPKcPFvixS1_PvES2_"),
            feed: bind!(c"_ZN17StarfishMediaAPIs4FeedB5cxx11EPKc"),
            play: bind!(c"_ZN17StarfishMediaAPIs4PlayEv"),
            pause: bind!(c"_ZN17StarfishMediaAPIs5PauseEv"),
            unload: bind!(c"_ZN17StarfishMediaAPIs6UnloadEv"),
            notify_foreground: bind!(c"_ZN17StarfishMediaAPIs16notifyForegroundEv"),
            seek: bind!(c"_ZN17StarfishMediaAPIs4SeekEPKc"),
            set_volume: bind!(c"_ZN17StarfishMediaAPIs9setVolumeEPKc"),
            push_eos: bind!(c"_ZN17StarfishMediaAPIs7pushEOSEv"),
        })
    })
    .as_ref()
}

/// What the pipeline reports, from its own threads.
#[derive(Clone, Debug)]
pub struct PipelineEvent {
    pub session: u32,
    pub kind: i32,
    pub number: i64,
    pub text: String,
}

fn events() -> &'static Mutex<VecDeque<PipelineEvent>> {
    static EVENTS: OnceLock<Mutex<VecDeque<PipelineEvent>>> = OnceLock::new();
    EVENTS.get_or_init(|| Mutex::new(VecDeque::new()))
}

static SESSIONS: AtomicU32 = AtomicU32::new(0);

extern "C" fn on_event(kind: c_int, number: i64, text: *const c_char, context: *mut c_void) {
    let text = if text.is_null() { String::new() } else { unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned() };
    if let Ok(mut queue) = events().lock() {
        if queue.len() < 512 {
            queue.push_back(PipelineEvent { session: context as usize as u32, kind, number, text });
        }
    }
}

pub const EVENT_TIME: i32 = 0;
pub const EVENT_VIDEO_INFO: i32 = 4;
pub const EVENT_ERROR: i32 = 18;
pub const EVENT_UNLOADED: i32 = 23;
/// End of stream (seen as 28 on webOS 10.3).
pub const EVENT_ENDED: i32 = 28;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedResult {
    Ok,
    Full,
    Error,
}

pub struct Config<'a> {
    pub app_id: &'a str,
    pub window_id: &'a str,
    pub video_codec: &'a str,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub live: bool,
}

pub struct Pipeline {
    object: *mut u8,
    pub session: u32,
    unloaded: bool,
    /// The TV reported the pipeline unloaded (also when it did so itself).
    saw_unloaded: std::cell::Cell<bool>,
}

// One thread drives it at a time; LG's library does its own locking.
unsafe impl Send for Pipeline {}

const OBJECT_SIZE: usize = 65536;

impl Pipeline {
    /// Loads a pipeline for elementary streams. Blocks while the TV sets up
    /// its decoder.
    pub fn load(config: &Config) -> Option<Pipeline> {
        let api = api()?;
        // The pipeline reserves the decoder for the size and rate declared
        // here, not for what arrives: 4K60 H.264 is refused on this TV.
        let payload = format!(
            concat!(
                r#"{{"args":[{{"mediaTransportType":"BUFFERSTREAM","option":{{"appId":"{app}","windowId":"{window}","#,
                r#""externalStreamingInfo":{{"contents":{{"codec":{{"video":"{video}","audio":"AAC"}},"#,
                r#""esInfo":{{"pauseAtDecodeTime":false,"ptsToDecode":0,"seperatedPTS":true}},"#,
                r#""format":"RAW","provider":"twitchnative"}},"#,
                r#""streamQualityInfo":true,"streamQualityInfoNonFlushable":true,"audioSync":true,"restartStreaming":false,"#,
                r#""bufferingCtrInfo":{{"bufferMaxLevel":0,"bufferMinLevel":0,"preBufferByte":0,"qBufferLevelAudio":0,"qBufferLevelVideo":0,"#,
                r#""srcBufferLevelAudio":{{"minimum":1,"maximum":1048576}},"srcBufferLevelVideo":{{"minimum":1,"maximum":8388608}}}}}},"#,
                r#""needAudio":true,"queryPosition":false,"lowDelayMode":false,"transmission":{{"contentsType":"{contents}"}},"#,
                r#""adaptiveStreaming":{{"audioOnly":false,"maxWidth":{width},"maxHeight":{height},"maxFrameRate":{fps}}}}}}}]}}"#
            ),
            app = config.app_id,
            window = config.window_id,
            video = config.video_codec,
            // "LIVE" for recordings too: declared as "VOD" the pipeline waits
            // and never starts until it is seeked.
            contents = "LIVE",
            width = config.width,
            height = config.height,
            fps = config.fps,
        );
        let payload = CString::new(payload).ok()?;
        // Constructed in place in a buffer larger than the class (its size
        // isn't known); never moved, and not freed while the library might
        // still call back into it.
        let layout = std::alloc::Layout::from_size_align(OBJECT_SIZE, 16).ok()?;
        let object = unsafe { std::alloc::alloc_zeroed(layout) };
        if object.is_null() {
            return None;
        }
        let session = SESSIONS.fetch_add(1, Ordering::Relaxed) + 1;
        let ok = unsafe {
            (api.ctor)(object, std::ptr::null());
            (api.notify_foreground)(object);
            (api.load)(object, payload.as_ptr(), on_event, session as usize as *mut c_void)
        };
        log!("starfish: load session {session} -> {ok}");
        let pipeline = Pipeline { object, session, unloaded: false, saw_unloaded: std::cell::Cell::new(false) };
        if ok == 0 {
            return None;
        }
        Some(pipeline)
    }

    /// One access unit or audio frame; `pts` in seconds on the pipeline's timeline.
    pub fn feed(&self, video: bool, pts: f64, data: &[u8]) -> FeedResult {
        let Some(api) = api() else { return FeedResult::Error };
        let nanoseconds = (pts.max(0.0) * 1e9) as i64;
        let payload = format!(
            "{{\"bufferAddr\":\"{:p}\",\"bufferSize\":{},\"pts\":{},\"esData\":{}}}\0",
            data.as_ptr(),
            data.len(),
            nanoseconds,
            if video { 1 } else { 2 }
        );
        // std::string's first word is its character pointer.
        let mut reply = [0u8; 32];
        unsafe { (api.feed)(reply.as_mut_ptr(), self.object, payload.as_ptr() as *const c_char) };
        let text = usize::from_ne_bytes([reply[0], reply[1], reply[2], reply[3]]) as *const c_char;
        if text.is_null() {
            return FeedResult::Error;
        }
        let text = unsafe { CStr::from_ptr(text) }.to_bytes();
        if text.windows(10).any(|w| w == b"BufferFull") {
            FeedResult::Full
        } else if text.windows(2).any(|w| w == b"Ok") {
            FeedResult::Ok
        } else {
            FeedResult::Error
        }
    }

    pub fn play(&self) -> bool {
        api().is_some_and(|api| unsafe { (api.play)(self.object) } != 0)
    }

    pub fn pause(&self) -> bool {
        api().is_some_and(|api| unsafe { (api.pause)(self.object) } != 0)
    }

    /// Flushes and re-anchors the timeline at `seconds`: what is fed next
    /// carries timestamps from there. Nothing may be fed during the call.
    pub fn seek(&self, seconds: f64) -> bool {
        let Some(api) = api() else { return false };
        let Ok(text) = CString::new(format!("{}", (seconds.max(0.0) * 1000.0) as i64)) else { return false };
        unsafe { (api.seek)(self.object, text.as_ptr()) & 0xff != 0 }
    }

    /// This pipeline's own volume, 0–100 (not the TV's).
    pub fn set_volume(&self, volume: u32) {
        if let (Some(api), Ok(text)) = (api(), CString::new(format!("{{\"volume\":{}}}", volume.min(100)))) {
            unsafe { (api.set_volume)(self.object, text.as_ptr()) };
        }
    }

    pub fn end_of_stream(&self) {
        if let Some(api) = api() {
            unsafe { (api.push_eos)(self.object) };
        }
    }

    /// Takes this session's reports, dropping those of earlier ones.
    pub fn events(&self) -> Vec<PipelineEvent> {
        let Ok(mut queue) = events().lock() else { return Vec::new() };
        let mut mine = Vec::new();
        queue.retain(|event| {
            if event.session == self.session {
                if event.kind == EVENT_UNLOADED {
                    self.saw_unloaded.set(true);
                }
                mine.push(event.clone());
            }
            event.session > self.session
        });
        mine
    }

    /// Unloads and waits for the TV to confirm, so the decoder is free for
    /// the next session.
    pub fn unload(&mut self) {
        let Some(api) = api() else { return };
        if self.unloaded {
            return;
        }
        self.unloaded = true;
        unsafe { (api.unload)(self.object) };
        let started = std::time::Instant::now();
        let mut confirmed = self.saw_unloaded.get();
        while started.elapsed().as_millis() < 1500 && !confirmed {
            self.events();
            confirmed = self.saw_unloaded.get();
            if !confirmed {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        log!("starfish: unload session {} confirmed={confirmed} in {} ms", self.session, started.elapsed().as_millis());
        if confirmed {
            unsafe { (api.dtor)(self.object) };
        }
        // The object's memory stays allocated: a late callback from the
        // library must not land in something else.
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        self.unload();
    }
}
