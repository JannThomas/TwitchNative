//! The window, the GL context and input, through SDL2 — LG's fork on the TV,
//! stock SDL2 on a desktop. Events are read as raw bytes: LG's fork lays some
//! of them out differently from the headers.

use std::ffi::{c_char, c_int, c_void, CStr};

#[cfg_attr(target_os = "macos", link(name = "SDL2"))]
#[cfg_attr(target_arch = "arm", link(name = "SDL2"))]
extern "C" {
    fn SDL_SetMainReady();
    fn SDL_SetHint(name: *const c_char, value: *const c_char) -> c_int;
    fn SDL_Init(flags: u32) -> c_int;
    fn SDL_GetError() -> *const c_char;
    fn SDL_GL_SetAttribute(attr: c_int, value: c_int) -> c_int;
    fn SDL_CreateWindow(title: *const c_char, x: c_int, y: c_int, w: c_int, h: c_int, flags: u32) -> *mut c_void;
    fn SDL_GL_CreateContext(window: *mut c_void) -> *mut c_void;
    fn SDL_GL_SetSwapInterval(interval: c_int) -> c_int;
    fn SDL_GL_GetDrawableSize(window: *mut c_void, w: *mut c_int, h: *mut c_int);
    fn SDL_GL_SwapWindow(window: *mut c_void);
    fn SDL_PollEvent(event: *mut c_void) -> c_int;
    fn SDL_Delay(ms: u32);
    fn SDL_StartTextInput();
    fn SDL_StopTextInput();
    fn SDL_GetWindowSize(window: *mut c_void, w: *mut c_int, h: *mut c_int);
}

/// A button on the remote (or its keyboard stand-in on a desktop).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    Play,
    Pause,
    PlayPause,
    Stop,
    Rewind,
    FastForward,
    Red,
    Green,
    Yellow,
    Blue,
    ChannelUp,
    ChannelDown,
    Digit(u8),
    Backspace,
    Exit,
    Info,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Key { key: Key, repeat: bool },
    KeyUp(Key),
    Text(String),
    /// Pointer position on the 1920x1080 canvas.
    Pointer { x: f32, y: f32 },
    Click { x: f32, y: f32 },
    Wheel(f32),
    Background,
    Foreground,
    Quit,
}

pub struct Window {
    pub raw: *mut c_void,
    pub width: i32,
    pub height: i32,
    /// Window points to canvas units, for pointer positions.
    scale_x: f32,
    scale_y: f32,
}

pub fn error() -> String {
    unsafe { CStr::from_ptr(SDL_GetError()).to_string_lossy().into_owned() }
}

impl Window {
    pub fn open() -> Result<Window, String> {
        unsafe {
            // Without this policy the Back key never reaches the app.
            SDL_SetHint(c"SDL_WEBOS_ACCESS_POLICY_KEYS_BACK".as_ptr(), c"true".as_ptr());
            SDL_SetMainReady();
            if SDL_Init(0x20) != 0 {
                return Err(format!("SDL_Init: {}", error()));
            }
            let es = cfg!(target_arch = "arm");
            // RED, GREEN, BLUE, ALPHA, BUFFER_SIZE, DEPTH, STENCIL: 8-bit alpha
            // so the video plane shows through, and no depth buffer to clear.
            for (attr, value) in [(0, 8), (1, 8), (2, 8), (3, 8), (4, 32), (6, 0), (7, 0)] {
                SDL_GL_SetAttribute(attr, value);
            }
            if es {
                SDL_GL_SetAttribute(21, 0x0004); // PROFILE_MASK = ES
                SDL_GL_SetAttribute(17, 2);
                SDL_GL_SetAttribute(18, 0);
            } else {
                SDL_GL_SetAttribute(21, 0x0001); // core
                SDL_GL_SetAttribute(17, 3);
                SDL_GL_SetAttribute(18, 3);
                SDL_GL_SetAttribute(20, 0x0002); // forward compatible (macOS)
            }
            let (w, h, flags) = if es {
                (1920, 1080, 0x2 | 0x1) // OPENGL | FULLSCREEN
            } else {
                let size = std::env::var("TN_WINDOW").ok().and_then(|v| {
                    let (w, h) = v.split_once('x')?;
                    Some((w.parse().ok()?, h.parse().ok()?))
                });
                let (w, h) = size.unwrap_or((1280, 720));
                (w, h, 0x2 | 0x2000 | 0x4) // OPENGL | ALLOW_HIGHDPI | SHOWN
            };
            let centered = 0x2FFF0000u32 as c_int;
            let raw = SDL_CreateWindow(c"Twitch Native".as_ptr(), if es { 0 } else { centered }, if es { 0 } else { centered }, w, h, flags);
            if raw.is_null() {
                return Err(format!("SDL_CreateWindow: {}", error()));
            }
            if SDL_GL_CreateContext(raw).is_null() {
                return Err(format!("SDL_GL_CreateContext: {}", error()));
            }
            SDL_GL_SetSwapInterval(1);
            let (mut dw, mut dh) = (0, 0);
            SDL_GL_GetDrawableSize(raw, &mut dw, &mut dh);
            let (mut ww, mut wh) = (0, 0);
            SDL_GetWindowSize(raw, &mut ww, &mut wh);
            Ok(Window { raw, width: dw, height: dh, scale_x: 1920.0 / ww.max(1) as f32, scale_y: 1080.0 / wh.max(1) as f32 })
        }
    }

    pub fn swap(&self) {
        unsafe { SDL_GL_SwapWindow(self.raw) }
    }

    pub fn poll(&self) -> Option<Event> {
        let mut raw = [0u8; 128];
        loop {
            if unsafe { SDL_PollEvent(raw.as_mut_ptr() as *mut c_void) } == 0 {
                return None;
            }
            if let Some(event) = self.decode(&raw) {
                return Some(event);
            }
        }
    }

    fn decode(&self, raw: &[u8; 128]) -> Option<Event> {
        let u32_at = |at: usize| u32::from_ne_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]);
        let i32_at = |at: usize| u32_at(at) as i32;
        let lg = cfg!(target_arch = "arm");
        match u32_at(0) {
            0x100 => Some(Event::Quit),
            0x103 | 0x104 => Some(Event::Background),
            0x106 => Some(Event::Foreground),
            kind @ (0x300 | 0x301) => {
                // LG shifts the key fields by four bytes.
                let (repeat, scancode, sym) = if lg {
                    (u32_at(16) & 0x100 != 0, u32_at(20), u32_at(24))
                } else {
                    (raw[13] != 0, u32_at(16), u32_at(20))
                };
                let key = map_key(scancode, sym);
                // 484/485: the pointer hiding and showing, not buttons.
                if kind == 0x300 && key.is_none() && !matches!(scancode, 484 | 485) {
                    log!("key: unknown, scancode {scancode} symbol {sym:#x}");
                }
                let key = key?;
                Some(if kind == 0x300 { Event::Key { key, repeat } } else { Event::KeyUp(key) })
            }
            0x303 => {
                let start = if lg { 16 } else { 12 };
                let bytes = &raw[start..start + 32];
                let end = bytes.iter().position(|b| *b == 0).unwrap_or(32);
                let text = String::from_utf8_lossy(&bytes[..end]).into_owned();
                (!text.is_empty()).then_some(Event::Text(text))
            }
            0x400 => Some(Event::Pointer { x: i32_at(20) as f32 * self.scale_x, y: i32_at(24) as f32 * self.scale_y }),
            0x401 => Some(Event::Click { x: i32_at(20) as f32 * self.scale_x, y: i32_at(24) as f32 * self.scale_y }),
            0x403 => Some(Event::Wheel(i32_at(if lg { 20 } else { 20 }) as f32)),
            _ => None,
        }
    }
}

pub fn delay(ms: u32) {
    unsafe { SDL_Delay(ms) }
}

pub fn text_input(on: bool) {
    unsafe {
        if on {
            SDL_StartTextInput()
        } else {
            SDL_StopTextInput()
        }
    }
}

const SCANCODE_MASK: u32 = 1 << 30;

fn map_key(scancode: u32, sym: u32) -> Option<Key> {
    // LG's own keys arrive as scancodes with no symbol.
    let by_scancode = match scancode {
        482 | 461 => Some(Key::Back),
        450 => Some(Key::Play),
        72 if sym == 0 || sym == (72 | SCANCODE_MASK) => Some(Key::Pause),
        261 => Some(Key::PlayPause),
        451 => Some(Key::FastForward),
        452 => Some(Key::Rewind),
        120 | 260 => Some(Key::Stop),
        505 => Some(Key::Exit),
        300 | 480 => Some(Key::ChannelUp),
        301 | 481 => Some(Key::ChannelDown),
        499 => Some(Key::Info),
        486 => Some(Key::Red),
        487 => Some(Key::Green),
        488 => Some(Key::Yellow),
        489 => Some(Key::Blue),
        _ => None,
    };
    if by_scancode.is_some() {
        return by_scancode;
    }
    Some(match sym {
        s if s == (82 | SCANCODE_MASK) => Key::Up,
        s if s == (81 | SCANCODE_MASK) => Key::Down,
        s if s == (80 | SCANCODE_MASK) => Key::Left,
        s if s == (79 | SCANCODE_MASK) => Key::Right,
        13 => Key::Ok,
        s if s == (88 | SCANCODE_MASK) || s == (77 | SCANCODE_MASK) => Key::Ok,
        s if s == (75 | SCANCODE_MASK) => Key::ChannelUp,
        s if s == (78 | SCANCODE_MASK) => Key::ChannelDown,
        8 => Key::Backspace,
        27 => Key::Back,
        48..=57 => Key::Digit((sym - 48) as u8),
        // Desktop stand-ins for the remote's own keys.
        32 => Key::PlayPause,
        91 => Key::Rewind,      // [
        93 => Key::FastForward, // ]
        s if s == (58 | SCANCODE_MASK) => Key::Red,    // F1
        s if s == (59 | SCANCODE_MASK) => Key::Green,  // F2
        s if s == (60 | SCANCODE_MASK) => Key::Yellow, // F3
        s if s == (61 | SCANCODE_MASK) => Key::Blue,   // F4
        _ => return None,
    })
}
