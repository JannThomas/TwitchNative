//! One log file, flushed per line: `/tmp/twitchnative.log` on the TV (inside
//! the app's jail), stderr on a desktop.

use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static SINK: OnceLock<Mutex<Option<std::fs::File>>> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();

pub fn init() {
    START.get_or_init(Instant::now);
    let file = if cfg!(target_arch = "arm") {
        std::fs::File::create("/tmp/twitchnative.log").ok()
    } else {
        None
    };
    let _ = SINK.set(Mutex::new(file));
}

pub fn write(line: std::fmt::Arguments) {
    let t = START.get_or_init(Instant::now).elapsed().as_secs_f64();
    let text = format!("{t:9.3} {line}\n");
    match SINK.get().and_then(|s| s.lock().ok()) {
        Some(mut guard) => match guard.as_mut() {
            Some(file) => {
                let _ = file.write_all(text.as_bytes());
            }
            None => eprint!("{text}"),
        },
        None => eprint!("{text}"),
    }
}

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::log::write(format_args!($($arg)*)) };
}
