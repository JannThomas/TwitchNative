//! What only the TV has: the Wayland surface made see-through for the video
//! plane underneath, the "exported window" the decoder draws into, the
//! pointer, and the way back to the home screen.

use std::ffi::{c_char, c_int, c_void, CStr, CString};

extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlopen(path: *const c_char, flags: c_int) -> *mut c_void;
    fn SDL_GetVersion(version: *mut u8);
    fn SDL_GetWindowWMInfo(window: *mut c_void, info: *mut c_void) -> c_int;
}

pub fn symbol(name: &CStr) -> *mut c_void {
    // RTLD_DEFAULT is a null handle on glibc.
    unsafe { dlsym(std::ptr::null_mut(), name.as_ptr()) }
}

pub fn library(name: &CStr) -> *mut c_void {
    unsafe { dlopen(name.as_ptr(), 0x2 | 0x100) } // RTLD_NOW | RTLD_GLOBAL
}

pub fn library_symbol(handle: *mut c_void, name: &CStr) -> *mut c_void {
    unsafe { dlsym(handle, name.as_ptr()) }
}

/// Tells the compositor no part of the surface is opaque, so pixels cleared
/// to alpha 0 show the video plane. SDL commits it with the next swap.
pub fn make_see_through(window: *mut c_void) -> bool {
    type Marshal = unsafe extern "C" fn(*mut c_void, u32, ...);
    let marshal = {
        let mut found = symbol(c"wl_proxy_marshal");
        if found.is_null() {
            let handle = library(c"libwayland-client.so.0");
            if !handle.is_null() {
                found = library_symbol(handle, c"wl_proxy_marshal");
            }
        }
        found
    };
    if marshal.is_null() {
        log!("see-through: no wl_proxy_marshal");
        return false;
    }
    // LG's SDL writes more than its headers declare; it also refuses callers
    // that claim an older version than its own.
    let mut info = [0u8; 512];
    unsafe {
        SDL_GetVersion(info.as_mut_ptr());
        if SDL_GetWindowWMInfo(window, info.as_mut_ptr() as *mut c_void) == 0 {
            log!("see-through: no window info ({})", super::sdl::error());
            return false;
        }
    }
    let subsystem = i32::from_ne_bytes([info[4], info[5], info[6], info[7]]);
    let surface = usize::from_ne_bytes([info[12], info[13], info[14], info[15]]) as *mut c_void;
    if subsystem != 6 || surface.is_null() {
        log!("see-through: subsystem {subsystem}, surface {surface:?}");
        return false;
    }
    unsafe {
        let marshal: Marshal = std::mem::transmute(marshal);
        marshal(surface, 4, std::ptr::null_mut::<c_void>()); // wl_surface.set_opaque_region(NULL)
    }
    true
}

#[repr(C)]
struct Rect {
    x: c_int,
    y: c_int,
    w: c_int,
    h: c_int,
}

/// The surface the TV's decoder draws into, under the app's own.
pub struct VideoWindow {
    pub id: String,
}

impl VideoWindow {
    pub fn create() -> Option<VideoWindow> {
        let create = symbol(c"SDL_webOSCreateExportedWindow");
        if create.is_null() {
            log!("video window: SDL has no exported windows");
            return None;
        }
        let create: unsafe extern "C" fn(c_int) -> *const c_char = unsafe { std::mem::transmute(create) };
        let id = unsafe { create(0) };
        if id.is_null() {
            log!("video window: create failed");
            return None;
        }
        let window = VideoWindow { id: unsafe { CStr::from_ptr(id) }.to_string_lossy().into_owned() };
        window.place(1920, 1080, (0, 0, 1920, 1080));
        Some(window)
    }

    /// Shows the whole source (its coded size) in `target` (x, y, w, h) on
    /// the 1920x1080 screen.
    pub fn place(&self, source_width: i32, source_height: i32, target: (i32, i32, i32, i32)) -> bool {
        let set = symbol(c"SDL_webOSSetExportedWindow");
        if set.is_null() {
            return false;
        }
        let set: unsafe extern "C" fn(*const c_char, *mut Rect, *mut Rect) -> c_int = unsafe { std::mem::transmute(set) };
        let Ok(id) = CString::new(self.id.as_str()) else { return false };
        let mut source = Rect { x: 0, y: 0, w: source_width, h: source_height };
        let mut target = Rect { x: target.0, y: target.1, w: target.2, h: target.3 };
        unsafe { set(id.as_ptr(), &mut source, &mut target) != 0 }
    }
}

impl Drop for VideoWindow {
    fn drop(&mut self) {
        let destroy = symbol(c"SDL_webOSDestroyExportedWindow");
        if destroy.is_null() {
            return;
        }
        let destroy: unsafe extern "C" fn(*const c_char) = unsafe { std::mem::transmute(destroy) };
        if let Ok(id) = CString::new(self.id.as_str()) {
            unsafe { destroy(id.as_ptr()) }
        }
    }
}

/// Hides or shows the Magic Remote's pointer; it comes back by itself when
/// the remote is moved.
pub fn cursor_visible(visible: bool) {
    let function = symbol(c"SDL_webOSCursorVisibility");
    if !function.is_null() {
        let function: unsafe extern "C" fn(c_int) -> c_int = unsafe { std::mem::transmute(function) };
        unsafe { function(visible as c_int) };
    }
}

pub fn app_id() -> String {
    std::env::var("APPID").unwrap_or_else(|_| "co.fivesheep.twitchnative".into())
}
