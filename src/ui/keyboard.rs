//! An on-screen keyboard for the remote's arrows. Text can also arrive from
//! the TV's own keyboard events or the remote-control interface; this one
//! always works.

use super::theme::*;
use super::Shared;
use crate::gfx::{Color, Rect, Weight};
use crate::platform::sdl::Key;

const LINES: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl-", "zxcvbnm_.'"];
const ACTIONS: [(&str, f32); 4] = [("Space", 4.0), ("⌫", 2.0), ("Clear", 2.0), ("Done", 2.0)];

pub struct Keyboard {
    pub text: String,
    line: usize,
    column: usize,
    pub done_label: &'static str,
    hits: Vec<(usize, usize, Rect)>,
}

pub enum KeyboardEvent {
    None,
    Changed,
    Done,
    /// Focus moved off an edge.
    Leave(Key),
}

const KEY_W: f32 = 84.0;
const KEY_H: f32 = 66.0;
const KEY_GAP: f32 = 10.0;

impl Keyboard {
    pub fn new(text: &str, done_label: &'static str) -> Keyboard {
        Keyboard { text: text.to_string(), line: 1, column: 0, done_label, hits: Vec::new() }
    }

    pub fn width() -> f32 {
        10.0 * KEY_W + 9.0 * KEY_GAP
    }

    pub fn height() -> f32 {
        5.0 * KEY_H + 4.0 * KEY_GAP
    }

    /// Which action key the column is over, on the bottom line.
    fn action_at(column: usize) -> usize {
        let mut start = 0.0;
        for (index, (_, span)) in ACTIONS.iter().enumerate() {
            if (column as f32) < start + span {
                return index;
            }
            start += span;
        }
        ACTIONS.len() - 1
    }

    fn action_column(action: usize) -> usize {
        ACTIONS[..action].iter().map(|(_, span)| *span as usize).sum()
    }

    fn press(&mut self) -> KeyboardEvent {
        if self.line < 4 {
            if let Some(character) = LINES[self.line].chars().nth(self.column) {
                self.text.push(character);
                return KeyboardEvent::Changed;
            }
            return KeyboardEvent::None;
        }
        match Self::action_at(self.column) {
            0 => {
                if !self.text.is_empty() && !self.text.ends_with(' ') {
                    self.text.push(' ');
                }
                KeyboardEvent::Changed
            }
            1 => {
                self.text.pop();
                KeyboardEvent::Changed
            }
            2 => {
                self.text.clear();
                KeyboardEvent::Changed
            }
            _ => KeyboardEvent::Done,
        }
    }

    pub fn key(&mut self, key: Key) -> KeyboardEvent {
        match key {
            Key::Left => {
                if self.line == 4 {
                    let action = Self::action_at(self.column);
                    if action == 0 {
                        return KeyboardEvent::Leave(key);
                    }
                    self.column = Self::action_column(action - 1);
                } else if self.column == 0 {
                    return KeyboardEvent::Leave(key);
                } else {
                    self.column -= 1;
                }
            }
            Key::Right => {
                if self.line == 4 {
                    let action = Self::action_at(self.column);
                    if action + 1 >= ACTIONS.len() {
                        return KeyboardEvent::Leave(key);
                    }
                    self.column = Self::action_column(action + 1);
                } else if self.column >= 9 {
                    return KeyboardEvent::Leave(key);
                } else {
                    self.column += 1;
                }
            }
            Key::Up => {
                if self.line == 0 {
                    return KeyboardEvent::Leave(key);
                }
                self.line -= 1;
            }
            Key::Down => {
                if self.line >= 4 {
                    return KeyboardEvent::Leave(key);
                }
                self.line += 1;
            }
            Key::Ok => return self.press(),
            Key::Backspace => {
                self.text.pop();
                return KeyboardEvent::Changed;
            }
            Key::Digit(digit) => {
                self.text.push((b'0' + digit) as char);
                return KeyboardEvent::Changed;
            }
            Key::Play | Key::PlayPause => return KeyboardEvent::Done,
            _ => {}
        }
        KeyboardEvent::None
    }

    /// Text typed elsewhere: the TV's keyboard, a phone.
    pub fn typed(&mut self, text: &str) {
        self.text.extend(text.chars().filter(|c| !c.is_control()));
    }

    pub fn click(&mut self, x: f32, y: f32) -> KeyboardEvent {
        let Some((line, column, _)) = self.hits.iter().find(|(_, _, rect)| rect.contains(x, y)).copied() else {
            return KeyboardEvent::None;
        };
        self.line = line;
        self.column = column;
        self.press()
    }

    pub fn pointer(&mut self, x: f32, y: f32) -> bool {
        if let Some((line, column, _)) = self.hits.iter().find(|(_, _, rect)| rect.contains(x, y)).copied() {
            if (self.line, self.column) != (line, column) {
                self.line = line;
                self.column = column;
                return true;
            }
        }
        false
    }

    pub fn draw(&mut self, s: &mut Shared, x: f32, y: f32, focused: bool) {
        self.hits.clear();
        for (line, keys) in LINES.iter().enumerate() {
            for (column, character) in keys.chars().enumerate() {
                let rect = Rect::new(x + column as f32 * (KEY_W + KEY_GAP), y + line as f32 * (KEY_H + KEY_GAP), KEY_W, KEY_H);
                let on = focused && self.line == line && self.column == column;
                s.r.rect(rect, 10.0, if on { Color::WHITE } else { SURFACE });
                let label = character.to_string();
                s.r.text_centered(&label, rect.x + rect.w / 2.0, rect.y + 13.0, 30.0, Weight::Bold, if on { Color::BLACK } else { TEXT }, rect.w);
                self.hits.push((line, column, rect));
            }
        }
        let mut start = 0.0;
        let current = Self::action_at(self.column);
        for (index, (label, span)) in ACTIONS.iter().enumerate() {
            let rect = Rect::new(x + start * (KEY_W + KEY_GAP), y + 4.0 * (KEY_H + KEY_GAP), span * (KEY_W + KEY_GAP) - KEY_GAP, KEY_H);
            let on = focused && self.line == 4 && current == index;
            let done = index == ACTIONS.len() - 1;
            let fill = if on { Color::WHITE } else if done { ACCENT } else { SURFACE };
            s.r.rect(rect, 10.0, fill);
            let label = if done { self.done_label } else { label };
            s.r.text_centered(label, rect.x + rect.w / 2.0, rect.y + 16.0, 26.0, Weight::Bold, if on { Color::BLACK } else { TEXT }, rect.w - 8.0);
            self.hits.push((4, Self::action_column(index), rect));
            start += span;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_with_arrows() {
        let mut keyboard = Keyboard::new("", "Search");
        // Starts on "q".
        keyboard.key(Key::Ok);
        keyboard.key(Key::Right);
        keyboard.key(Key::Ok);
        assert_eq!(keyboard.text, "qw");
        keyboard.key(Key::Up);
        keyboard.key(Key::Ok);
        assert_eq!(keyboard.text, "qw2");
        keyboard.key(Key::Backspace);
        assert_eq!(keyboard.text, "qw");
        assert!(matches!(keyboard.key(Key::Up), KeyboardEvent::Leave(Key::Up)));
    }

    #[test]
    fn bottom_line_actions() {
        let mut keyboard = Keyboard::new("ab", "Search");
        for _ in 0..4 {
            keyboard.key(Key::Down);
        }
        keyboard.key(Key::Ok); // Space
        assert_eq!(keyboard.text, "ab ");
        keyboard.key(Key::Ok);
        assert_eq!(keyboard.text, "ab ", "no double spaces");
        keyboard.key(Key::Right); // ⌫
        keyboard.key(Key::Ok);
        assert_eq!(keyboard.text, "ab");
        keyboard.key(Key::Right); // Clear
        keyboard.key(Key::Right); // Done
        assert!(matches!(keyboard.key(Key::Ok), KeyboardEvent::Done));
        assert!(matches!(keyboard.key(Key::Right), KeyboardEvent::Leave(Key::Right)));
        keyboard.key(Key::Left);
        keyboard.key(Key::Ok);
        assert_eq!(keyboard.text, "");
    }
}
