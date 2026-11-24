//! Colours, sizes and the small formatting helpers every screen shares.

use crate::gfx::Color;

pub const BACKGROUND: Color = Color::hex(0x0e0e10);
pub const SURFACE: Color = Color::hex(0x1f1f23);
pub const SURFACE_HIGH: Color = Color::hex(0x2f2f35);
pub const ACCENT: Color = Color::hex(0x9146ff);
pub const ACCENT_LIGHT: Color = Color::hex(0xbf94ff);
pub const TEXT: Color = Color::hex(0xefeff1);
pub const TEXT_DIM: Color = Color::hex(0xadadb8);
pub const TEXT_FAINT: Color = Color::hex(0x7a7a85);
pub const LIVE: Color = Color::hex(0xeb0400);
pub const GOOD: Color = Color::hex(0x00c274);

/// Left and right page margin: inside the part of the picture every TV shows.
pub const MARGIN: f32 = 90.0;
pub const NAV_HEIGHT: f32 = 108.0;

/// 12345 → "12.3K".
pub fn compact(number: u64) -> String {
    match number {
        0..=999 => number.to_string(),
        1_000..=99_999 => format!("{:.1}K", number as f64 / 1000.0).replace(".0K", "K"),
        100_000..=999_999 => format!("{}K", number / 1000),
        _ => format!("{:.1}M", number as f64 / 1_000_000.0).replace(".0M", "M"),
    }
}

/// 3725 → "1:02:05", 65 → "1:05".
pub fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// How long ago `then` (seconds since 1970) was: "3 days ago".
pub fn ago(then: f64, now: f64) -> String {
    let seconds = (now - then).max(0.0);
    let (count, unit) = match seconds as u64 {
        0..=59 => return "just now".into(),
        60..=3599 => (seconds / 60.0, "minute"),
        3600..=86_399 => (seconds / 3600.0, "hour"),
        86_400..=2_591_999 => (seconds / 86_400.0, "day"),
        2_592_000..=31_535_999 => (seconds / 2_592_000.0, "month"),
        _ => (seconds / 31_536_000.0, "year"),
    };
    let count = count as u64;
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

/// "#FF69B4" → a colour readable on a dark background.
pub fn chat_color(hex: Option<&str>, name: &str) -> Color {
    let parsed = hex.and_then(|h| u32::from_str_radix(h.trim_start_matches('#'), 16).ok());
    let color = match parsed {
        Some(value) => Color::hex(value),
        None => {
            // Twitch's default name colours, picked by the name.
            const DEFAULTS: [u32; 15] = [
                0xff0000, 0x0000ff, 0x008000, 0xb22222, 0xff7f50, 0x9acd32, 0xff4500, 0x2e8b57, 0xdaa520, 0xd2691e, 0x5f9ea0, 0x1e90ff, 0xff69b4, 0x8a2be2, 0x00ff7f,
            ];
            let sum: u32 = name.bytes().map(|b| b as u32).sum();
            Color::hex(DEFAULTS[(sum % 15) as usize])
        }
    };
    // Dark colours are lifted towards white until they read on black.
    let luminance = 0.299 * color.r + 0.587 * color.g + 0.114 * color.b;
    if luminance < 0.45 {
        color.mix(Color::WHITE, (0.45 - luminance) * 1.4)
    } else {
        color
    }
}

/// Eases a value towards its target; true while still moving.
pub fn approach(value: &mut f32, target: f32, dt: f32, speed: f32) -> bool {
    let delta = target - *value;
    if delta.abs() < 0.5 {
        *value = target;
        return false;
    }
    *value += delta * (1.0 - (-dt * speed).exp());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_times() {
        assert_eq!(compact(999), "999");
        assert_eq!(compact(1000), "1K");
        assert_eq!(compact(12_345), "12.3K");
        assert_eq!(compact(530_748), "530K");
        assert_eq!(compact(3_266_879), "3.3M");
        assert_eq!(clock(65.0), "1:05");
        assert_eq!(clock(3725.0), "1:02:05");
        assert_eq!(ago(0.0, 30.0), "just now");
        assert_eq!(ago(0.0, 3600.0), "1 hour ago");
        assert_eq!(ago(0.0, 3.0 * 86_400.0), "3 days ago");
    }

    #[test]
    fn dark_chat_colours_are_lifted() {
        let blue = chat_color(Some("#0000FF"), "x");
        assert!(0.299 * blue.r + 0.587 * blue.g + 0.114 * blue.b > 0.3);
        assert_eq!(chat_color(Some("#FFFFFF"), "x"), Color::WHITE);
    }
}
