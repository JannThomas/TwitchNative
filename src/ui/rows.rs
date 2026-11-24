//! The browsing surface every screen is built from: titled rows of cards —
//! streams, videos, clips, categories, channels — as shelves that scroll
//! sideways or grids that wrap, with focus that travels between them.

use super::theme::*;
use super::Shared;
use crate::gfx::{Color, Images, Rect, Weight};
use crate::platform::sdl::Key;
use crate::store::{WatchKind, Watched};
use crate::twitch::api;

#[derive(Clone, Debug)]
pub enum Card {
    Stream(api::Stream),
    Video(api::Video),
    Clip(api::Clip),
    Game(api::Game),
    Channel(api::Channel),
    Watched(Watched),
    /// Something to do: sign in, search again, a setting.
    Button { id: u32, label: String, detail: String, icon: &'static str },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layout {
    Shelf,
    Grid,
}

pub struct Row {
    pub tag: u32,
    pub title: String,
    pub cards: Vec<Card>,
    pub layout: Layout,
    pub focus: usize,
    scroll: f32,
    pub loading: bool,
    /// Shown instead of cards when there are none.
    pub empty: String,
}

impl Row {
    pub fn new(tag: u32, title: &str, layout: Layout) -> Row {
        Row { tag, title: title.to_string(), cards: Vec::new(), layout, focus: 0, scroll: 0.0, loading: true, empty: String::new() }
    }

    pub fn with(tag: u32, title: &str, layout: Layout, cards: Vec<Card>) -> Row {
        Row { cards, loading: false, ..Row::new(tag, title, layout) }
    }

    pub fn set(&mut self, cards: Vec<Card>) {
        self.cards = cards;
        self.loading = false;
        self.focus = self.focus.min(self.cards.len().saturating_sub(1));
    }

    fn size(&self) -> (f32, f32) {
        match self.cards.first() {
            Some(Card::Game(_)) => (GAME_W, GAME_H),
            Some(Card::Channel(_)) => (CHANNEL_W, CHANNEL_H),
            Some(Card::Button { .. }) => (BUTTON_W, BUTTON_H),
            _ => (WIDE_W, WIDE_H),
        }
    }

    fn columns(&self) -> usize {
        let (w, _) = self.size();
        (((CONTENT_W + GAP) / (w + GAP)).floor() as usize).max(1)
    }

    fn lines(&self) -> usize {
        match self.layout {
            Layout::Shelf => 1,
            Layout::Grid => self.cards.len().div_ceil(self.columns()).max(1),
        }
    }

    fn content_height(&self) -> f32 {
        if self.cards.is_empty() {
            return 120.0;
        }
        let (_, h) = self.size();
        self.lines() as f32 * (h + LINE_GAP) - LINE_GAP
    }

    /// A row that has nothing and says nothing takes no space.
    fn visible(&self) -> bool {
        self.loading || !self.cards.is_empty() || !self.empty.is_empty()
    }

    fn height(&self) -> f32 {
        if !self.visible() {
            return 0.0;
        }
        HEADER_H + self.content_height() + ROW_GAP
    }

    /// Where a card sits within the row's content area (before scrolling).
    fn card_origin(&self, index: usize) -> (f32, f32) {
        let (w, h) = self.size();
        match self.layout {
            Layout::Shelf => (index as f32 * (w + GAP), 0.0),
            Layout::Grid => {
                let columns = self.columns();
                ((index % columns) as f32 * (w + GAP), (index / columns) as f32 * (h + LINE_GAP))
            }
        }
    }

    fn focusable(&self) -> bool {
        !self.cards.is_empty()
    }
}

const CONTENT_W: f32 = 1920.0 - 2.0 * MARGIN;
const GAP: f32 = 24.0;
const LINE_GAP: f32 = 30.0;
const ROW_GAP: f32 = 34.0;
const HEADER_H: f32 = 58.0;
const WIDE_W: f32 = 417.0;
const THUMB_H: f32 = 234.0;
const WIDE_H: f32 = THUMB_H + 92.0;
const GAME_W: f32 = 196.0;
const ART_H: f32 = 261.0;
const GAME_H: f32 = ART_H + 70.0;
const CHANNEL_W: f32 = 196.0;
const CHANNEL_H: f32 = 236.0;
const BUTTON_W: f32 = 417.0;
const BUTTON_H: f32 = 110.0;

pub enum RowsEvent {
    None,
    Activate(Card),
    /// Focus moved up out of the first row.
    Leave,
}

pub struct Rows {
    pub rows: Vec<Row>,
    pub focus: usize,
    scroll: f32,
    scroll_target: f32,
    /// 0 → 1 after focus lands on a card.
    focus_age: f32,
    /// Where content starts, below the screen's own header.
    pub top: f32,
    hits: Vec<(usize, usize, Rect)>,
    /// Scroll position jumps instead of gliding (first layout).
    settled: bool,
    /// The person has moved focus: it stays where they put it.
    touched: bool,
}

impl Rows {
    pub fn new(top: f32) -> Rows {
        Rows { rows: Vec::new(), focus: 0, scroll: 0.0, scroll_target: 0.0, focus_age: 1.0, top, hits: Vec::new(), settled: false, touched: false }
    }

    pub fn row(&mut self, tag: u32) -> Option<&mut Row> {
        self.rows.iter_mut().find(|row| row.tag == tag)
    }

    pub fn focused_card(&self) -> Option<&Card> {
        let row = self.rows.get(self.focus)?;
        row.cards.get(row.focus)
    }

    pub fn has_focusable(&self) -> bool {
        self.rows.iter().any(Row::focusable)
    }

    /// Puts focus on the first row that has cards, if the current one doesn't.
    pub fn settle_focus(&mut self) {
        // Until the person moves, focus belongs at the top, also when rows
        // above fill in later.
        if self.touched && self.rows.get(self.focus).is_some_and(Row::focusable) {
            return;
        }
        if let Some(index) = self.rows.iter().position(Row::focusable) {
            self.focus = index;
        }
    }

    /// The focused card's horizontal centre on screen.
    fn focus_x(&self) -> f32 {
        let Some(row) = self.rows.get(self.focus) else { return MARGIN };
        let (w, _) = row.size();
        MARGIN + row.card_origin(row.focus).0 - row.scroll + w / 2.0
    }

    fn enter_row(&mut self, index: usize, from_below: bool, x: f32) {
        let row = &mut self.rows[index];
        let (w, _) = row.size();
        let nearest = |candidates: &mut dyn Iterator<Item = usize>| {
            candidates
                .min_by(|a, b| {
                    let ax = (MARGIN + row.card_origin(*a).0 - row.scroll + w / 2.0 - x).abs();
                    let bx = (MARGIN + row.card_origin(*b).0 - row.scroll + w / 2.0 - x).abs();
                    ax.total_cmp(&bx)
                })
                .unwrap_or(0)
        };
        row.focus = match row.layout {
            Layout::Shelf => nearest(&mut (0..row.cards.len())),
            Layout::Grid => {
                let columns = row.columns();
                let line = if from_below { row.lines() - 1 } else { 0 };
                nearest(&mut (line * columns..((line + 1) * columns).min(row.cards.len())))
            }
        };
        self.focus = index;
        self.focus_age = 0.0;
    }

    pub fn key(&mut self, key: Key) -> RowsEvent {
        self.settle_focus();
        self.touched = true;
        let Some(row) = self.rows.get_mut(self.focus) else {
            return if key == Key::Up { RowsEvent::Leave } else { RowsEvent::None };
        };
        if !row.focusable() {
            return if key == Key::Up { RowsEvent::Leave } else { RowsEvent::None };
        }
        let columns = if row.layout == Layout::Grid { row.columns() } else { usize::MAX };
        let count = row.cards.len();
        match key {
            Key::Left => {
                if row.focus > 0 && (row.layout == Layout::Shelf || row.focus % columns > 0) {
                    row.focus -= 1;
                    self.focus_age = 0.0;
                }
            }
            Key::Right => {
                if row.focus + 1 < count && (row.layout == Layout::Shelf || (row.focus + 1) % columns > 0) {
                    row.focus += 1;
                    self.focus_age = 0.0;
                }
            }
            Key::Down | Key::ChannelDown => {
                if row.layout == Layout::Grid && row.focus / columns + 1 < row.lines() {
                    row.focus = (row.focus + columns).min(count - 1);
                    self.focus_age = 0.0;
                } else {
                    let x = self.focus_x();
                    if let Some(next) = (self.focus + 1..self.rows.len()).find(|i| self.rows[*i].focusable()) {
                        self.enter_row(next, false, x);
                    }
                }
            }
            Key::Up | Key::ChannelUp => {
                if row.layout == Layout::Grid && row.focus >= columns {
                    row.focus -= columns;
                    self.focus_age = 0.0;
                } else {
                    let x = self.focus_x();
                    match (0..self.focus).rev().find(|i| self.rows[*i].focusable()) {
                        Some(previous) => self.enter_row(previous, true, x),
                        None => return RowsEvent::Leave,
                    }
                }
            }
            Key::Ok => return RowsEvent::Activate(row.cards[row.focus].clone()),
            _ => {}
        }
        RowsEvent::None
    }

    /// The pointer moved: focus what it's over. True when focus changed.
    pub fn pointer(&mut self, x: f32, y: f32) -> bool {
        let Some((row, card, _)) = self.hits.iter().find(|(_, _, rect)| rect.contains(x, y)).copied() else { return false };
        if self.focus == row && self.rows[row].focus == card {
            return false;
        }
        self.touched = true;
        self.focus = row;
        self.rows[row].focus = card;
        self.focus_age = 0.0;
        true
    }

    pub fn click(&mut self, x: f32, y: f32) -> RowsEvent {
        self.pointer(x, y);
        match self.hits.iter().find(|(_, _, rect)| rect.contains(x, y)) {
            Some((row, card, _)) => RowsEvent::Activate(self.rows[*row].cards[*card].clone()),
            None => RowsEvent::None,
        }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.hits.iter().any(|(_, _, rect)| rect.contains(x, y))
    }

    /// Draws the rows; `focused` is whether focus is in here (not in the
    /// navigation bar or a header above).
    pub fn draw(&mut self, s: &mut Shared, focused: bool) {
        self.settle_focus();
        self.hits.clear();
        let viewport = Rect::new(0.0, self.top, 1920.0, 1080.0 - self.top);
        // Vertical positions, and where the focused line wants to be.
        let mut tops = Vec::with_capacity(self.rows.len());
        let mut y = 14.0;
        for row in &self.rows {
            tops.push(y);
            y += row.height();
        }
        let total = y + 40.0;
        if let Some(row) = self.rows.get(self.focus) {
            let line_y = row.card_origin(row.focus).1;
            let wanted = if line_y == 0.0 { tops[self.focus] - 14.0 } else { tops[self.focus] + HEADER_H + line_y - 30.0 };
            self.scroll_target = wanted.clamp(0.0, (total - viewport.h).max(0.0));
        }
        if !self.settled {
            self.scroll = self.scroll_target;
            self.settled = true;
        }
        if approach(&mut self.scroll, self.scroll_target, s.dt, 14.0) {
            s.animating = true;
        }
        if self.focus_age < 1.0 {
            self.focus_age = (self.focus_age + s.dt / 0.14).min(1.0);
            s.animating = true;
        }
        s.r.push_clip(viewport);
        for index in 0..self.rows.len() {
            let row_y = self.top + tops[index] - self.scroll;
            let height = self.rows[index].height();
            if height == 0.0 || row_y + height < self.top - 40.0 || row_y > 1080.0 + 40.0 {
                continue;
            }
            let row_focused = focused && index == self.focus;
            self.draw_row(s, index, row_y, row_focused);
        }
        s.r.pop_clip();
        // Fades at the top edge, where rows slide under the header.
        if self.scroll > 1.0 {
            s.r.gradient(Rect::new(0.0, self.top, 1920.0, 28.0), 0.0, BACKGROUND, BACKGROUND.alpha(0.0));
        }
    }

    fn draw_row(&mut self, s: &mut Shared, index: usize, y: f32, focused: bool) {
        let focus_age = self.focus_age;
        let row = &mut self.rows[index];
        if !row.title.is_empty() {
            s.r.text(&row.title, MARGIN, y + 6.0, 30.0, Weight::Bold, if focused { TEXT } else { TEXT_DIM }, CONTENT_W);
        }
        let content_y = y + HEADER_H;
        if row.cards.is_empty() {
            let message = if row.loading { "Loading…" } else { row.empty.as_str() };
            s.r.rect(Rect::new(MARGIN, content_y, CONTENT_W, 100.0), 14.0, SURFACE.alpha(0.5));
            s.r.text(message, MARGIN + 30.0, content_y + 32.0, 26.0, Weight::Regular, TEXT_FAINT, CONTENT_W - 60.0);
            if row.loading {
                s.animating = true;
            }
            return;
        }
        let (w, h) = row.size();
        if row.layout == Layout::Shelf {
            let x = row.card_origin(row.focus).0;
            let max = (row.cards.len() as f32 * (w + GAP) - GAP - CONTENT_W).max(0.0);
            let mut target = row.scroll;
            if x - target < 0.0 {
                target = x;
            } else if x + w - target > CONTENT_W {
                target = x + w - CONTENT_W + if row.focus + 1 < row.cards.len() { 70.0 } else { 0.0 };
            }
            let target = target.clamp(0.0, max + 70.0).min(max.max(0.0));
            let mut scroll = row.scroll;
            // The row's own target is kept in `scroll` once it arrives.
            if approach(&mut scroll, target, s.dt, 16.0) {
                s.animating = true;
            }
            row.scroll = scroll;
        }
        for (card_index, card) in row.cards.iter().enumerate() {
            let (ox, oy) = row.card_origin(card_index);
            let rect = Rect::new(MARGIN + ox - row.scroll, content_y + oy, w, h);
            if rect.right() < -20.0 || rect.x > 1940.0 || rect.bottom() < 0.0 || rect.y > 1100.0 {
                continue;
            }
            let is_focus = focused && card_index == row.focus;
            draw_card(s, card, rect, if is_focus { focus_age } else { 0.0 }, is_focus);
            self.hits.push((index, card_index, rect));
        }
    }
}

fn picture(s: &mut Shared, url: &str, rect: Rect, radius: f32, side: u32) {
    s.r.rect(rect, radius, SURFACE);
    if let Some((texture, age)) = s.images.get_sized(url, side) {
        let fade = Images::fade(age);
        if fade < 1.0 {
            s.animating = true;
        }
        s.r.image(texture, rect, radius, fade);
    }
}

fn focus_frame(s: &mut Shared, rect: Rect, radius: f32, amount: f32) {
    if amount <= 0.0 {
        return;
    }
    let outer = Rect::new(rect.x - 5.0, rect.y - 5.0, rect.w + 10.0, rect.h + 10.0);
    s.r.shadow(outer, radius + 5.0, 26.0, ACCENT.alpha(0.55 * amount));
    s.r.stroke(outer, radius + 5.0, 4.0, Color::WHITE.alpha(amount));
}

fn badge(s: &mut Shared, text: &str, x: f32, y: f32, background: Color, right_aligned: bool) -> f32 {
    let width = s.r.text_width(text, 20.0, Weight::Bold) + 18.0;
    let x = if right_aligned { x - width } else { x };
    s.r.rect(Rect::new(x, y, width, 30.0), 6.0, background);
    s.r.text(text, x + 9.0, y + 3.0, 20.0, Weight::Bold, Color::WHITE, 400.0);
    width
}

fn avatar(s: &mut Shared, url: &str, x: f32, y: f32, size: f32) {
    picture(s, url, Rect::new(x, y, size, size), size / 2.0, 150);
}

/// A 16:9 picture with two lines of text under it.
#[allow(clippy::too_many_arguments)]
fn wide(s: &mut Shared, rect: Rect, focus: f32, thumbnail: &str, avatar_url: Option<&str>, title: &str, detail: &str) -> Rect {
    let lift = 4.0 * focus;
    let thumb = Rect::new(rect.x - lift, rect.y - lift, rect.w + 2.0 * lift, THUMB_H + 2.0 * lift);
    focus_frame(s, thumb, 12.0, focus);
    picture(s, thumbnail, thumb, 12.0, 512);
    let text_y = rect.y + THUMB_H + 14.0;
    let mut text_x = rect.x + 2.0;
    if let Some(url) = avatar_url.filter(|u| !u.is_empty()) {
        avatar(s, url, rect.x + 2.0, text_y + 2.0, 52.0);
        text_x += 64.0;
    }
    let width = rect.right() - text_x;
    s.r.text(title, text_x, text_y, 24.0, Weight::Bold, TEXT.mix(Color::WHITE, focus), width);
    s.r.text(detail, text_x, text_y + 33.0, 21.0, Weight::Regular, TEXT_DIM, width);
    thumb
}

fn progress_bar(s: &mut Shared, thumb: Rect, fraction: f32) {
    if fraction <= 0.0 {
        return;
    }
    let track = Rect::new(thumb.x + 10.0, thumb.bottom() - 16.0, thumb.w - 20.0, 6.0);
    s.r.rect(track, 3.0, Color::WHITE.alpha(0.3));
    s.r.rect(Rect::new(track.x, track.y, track.w * fraction.clamp(0.02, 1.0), track.h), 3.0, ACCENT_LIGHT);
}

pub fn draw_card(s: &mut Shared, card: &Card, rect: Rect, focus: f32, is_focus: bool) {
    let _ = is_focus;
    match card {
        Card::Stream(stream) => {
            let bust = (s.now / 240.0) as u64;
            let detail = if stream.game.is_empty() { stream.name.clone() } else { format!("{} · {}", stream.name, stream.game) };
            let title = if stream.title.is_empty() { &stream.name } else { &stream.title };
            let thumb = wide(s, rect, focus, &stream.thumbnail(bust), Some(&stream.avatar), title, &detail);
            let live = badge(s, if stream.rerun { "RERUN" } else { "LIVE" }, thumb.x + 10.0, thumb.y + 10.0, if stream.rerun { SURFACE_HIGH } else { LIVE }, false);
            if stream.started > 0.0 {
                badge(s, &clock(s.now - stream.started), thumb.x + 16.0 + live, thumb.y + 10.0, Color::BLACK.alpha(0.7), false);
            }
            badge(s, &format!("{} viewers", compact(stream.viewers)), thumb.x + 10.0, thumb.bottom() - 40.0, Color::BLACK.alpha(0.7), false);
            if s.store.is_favorite_channel(&stream.login) {
                badge(s, "★", thumb.right() - 10.0, thumb.y + 10.0, ACCENT, true);
            }
        }
        Card::Video(video) => {
            let mut detail = if video.name.is_empty() { String::new() } else { format!("{} · ", video.name) };
            detail.push_str(&ago(video.created, s.now));
            if video.views > 0 {
                detail.push_str(&format!(" · {} views", compact(video.views)));
            }
            let avatar_url = Some(video.avatar.as_str()).filter(|a| !a.is_empty());
            let thumb = wide(s, rect, focus, &video.thumbnail, avatar_url, &video.title, &detail);
            badge(s, &clock(video.duration), thumb.right() - 10.0, thumb.bottom() - 40.0, Color::BLACK.alpha(0.75), true);
            if video.recording {
                badge(s, "LIVE NOW", thumb.x + 10.0, thumb.y + 10.0, LIVE, false);
            } else {
                let label = match video.kind {
                    api::VideoKind::Archive => "",
                    api::VideoKind::Highlight => "HIGHLIGHT",
                    api::VideoKind::Upload => "UPLOAD",
                };
                if !label.is_empty() {
                    badge(s, label, thumb.x + 10.0, thumb.y + 10.0, Color::BLACK.alpha(0.75), false);
                }
            }
            // Watched before, as a video or live while it was recorded.
            if let Some(watched) = s.store.broadcast_position(&video.id) {
                let fraction = if video.duration > 0.0 { (watched.position / video.duration).clamp(0.0, 1.0) as f32 } else { watched.progress() };
                progress_bar(s, Rect::new(thumb.x, thumb.y, thumb.w, thumb.h - 34.0), fraction);
            }
        }
        Card::Clip(clip) => {
            let detail = format!("{} · {} views · {}", clip.name, compact(clip.views), ago(clip.created, s.now));
            let thumb = wide(s, rect, focus, &clip.thumbnail, None, &clip.title, &detail);
            badge(s, &clock(clip.duration), thumb.right() - 10.0, thumb.bottom() - 40.0, Color::BLACK.alpha(0.75), true);
            badge(s, "CLIP", thumb.x + 10.0, thumb.y + 10.0, Color::BLACK.alpha(0.75), false);
        }
        Card::Watched(watched) => {
            let live_now = watched.kind == WatchKind::Live && s.live.contains_key(&watched.login.to_lowercase());
            // A live stream that's over is its recording now.
            let recording = watched.kind == WatchKind::Live && !live_now && watched.archive.is_some();
            let detail = match watched.kind {
                WatchKind::Live if recording => format!("{} · stopped at {}", watched.name, clock(watched.position)),
                WatchKind::Live => format!("{} · {}", watched.name, ago(watched.at, s.now)),
                _ if watched.duration > 0.0 => format!("{} · {} left", watched.name, clock(watched.duration - watched.position)),
                _ => watched.name.clone(),
            };
            let avatar_url = Some(watched.avatar.as_str()).filter(|a| !a.is_empty());
            let thumbnail = if live_now {
                format!("https://static-cdn.jtvnw.net/previews-ttv/live_user_{}-440x248.jpg?t={}", watched.login, (s.now / 240.0) as u64)
            } else {
                watched.thumbnail.clone()
            };
            let thumb = wide(s, rect, focus, &thumbnail, avatar_url, &watched.title, &detail);
            match watched.kind {
                WatchKind::Live if live_now => {
                    badge(s, "LIVE", thumb.x + 10.0, thumb.y + 10.0, LIVE, false);
                }
                WatchKind::Live => {
                    badge(s, if recording { "PAST BROADCAST" } else { "CHANNEL" }, thumb.x + 10.0, thumb.y + 10.0, Color::BLACK.alpha(0.75), false);
                    if recording {
                        badge(s, &clock(watched.position), thumb.right() - 10.0, thumb.bottom() - 40.0, Color::BLACK.alpha(0.75), true);
                    }
                }
                _ => {
                    badge(s, &clock(watched.position), thumb.right() - 10.0, thumb.bottom() - 54.0, Color::BLACK.alpha(0.75), true);
                    progress_bar(s, thumb, watched.progress());
                }
            }
        }
        Card::Game(game) => {
            let lift = 4.0 * focus;
            let art = Rect::new(rect.x - lift, rect.y - lift, rect.w + 2.0 * lift, ART_H + 2.0 * lift);
            focus_frame(s, art, 10.0, focus);
            picture(s, &game.box_art, art, 10.0, 400);
            if s.store.is_favorite_game(&game.id) {
                badge(s, "★", art.right() - 8.0, art.y + 8.0, ACCENT, true);
            }
            s.r.text(&game.name, rect.x + 2.0, rect.y + ART_H + 12.0, 22.0, Weight::Bold, TEXT.mix(Color::WHITE, focus), rect.w - 4.0);
            if game.viewers > 0 {
                let viewers = format!("{} viewers", compact(game.viewers));
                s.r.text(&viewers, rect.x + 2.0, rect.y + ART_H + 41.0, 19.0, Weight::Regular, TEXT_DIM, rect.w - 4.0);
            }
        }
        Card::Channel(channel) => {
            let size = 150.0 + 8.0 * focus;
            let x = rect.x + (rect.w - size) / 2.0;
            let y = rect.y + 4.0 - 4.0 * focus;
            let circle = Rect::new(x, y, size, size);
            let live = channel.stream.is_some() || s.live.contains_key(&channel.login.to_lowercase());
            if focus > 0.0 {
                focus_frame(s, circle, size / 2.0, focus);
            } else if live {
                s.r.stroke(Rect::new(x - 5.0, y - 5.0, size + 10.0, size + 10.0), size / 2.0 + 5.0, 3.0, LIVE);
            }
            picture(s, &channel.avatar, circle, size / 2.0, 300);
            if live {
                let width = s.r.text_width("LIVE", 18.0, Weight::Bold) + 18.0;
                badge(s, "LIVE", rect.x + (rect.w - width) / 2.0, rect.y + 142.0, LIVE, false);
            }
            let name = if channel.name.is_empty() { &channel.login } else { &channel.name };
            s.r.text_centered(name, rect.x + rect.w / 2.0, rect.y + 174.0, 22.0, Weight::Bold, TEXT.mix(Color::WHITE, focus), rect.w);
            let status = match (&channel.stream, s.live.get(&channel.login.to_lowercase())) {
                (Some(stream), _) | (None, Some(stream)) => {
                    if stream.game.is_empty() {
                        format!("{} viewers", compact(stream.viewers))
                    } else {
                        stream.game.clone()
                    }
                }
                _ if channel.followers > 0 => format!("{} followers", compact(channel.followers)),
                _ => "Offline".to_string(),
            };
            s.r.text_centered(&status, rect.x + rect.w / 2.0, rect.y + 203.0, 19.0, Weight::Regular, TEXT_DIM, rect.w);
        }
        Card::Button { label, detail, icon, .. } => {
            focus_frame(s, rect, 14.0, focus);
            s.r.rect(rect, 14.0, SURFACE.mix(SURFACE_HIGH, focus));
            let mut x = rect.x + 26.0;
            if !icon.is_empty() {
                s.r.text(icon, x, rect.y + rect.h / 2.0 - 22.0, 36.0, Weight::Regular, ACCENT_LIGHT, 60.0);
                x += 58.0;
            }
            let width = rect.right() - x - 20.0;
            if detail.is_empty() {
                s.r.text(label, x, rect.y + rect.h / 2.0 - 16.0, 26.0, Weight::Bold, TEXT, width);
            } else {
                s.r.text(label, x, rect.y + 22.0, 26.0, Weight::Bold, TEXT, width);
                s.r.text(detail, x, rect.y + 58.0, 21.0, Weight::Regular, TEXT_DIM, width);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn games(count: usize) -> Vec<Card> {
        (0..count).map(|i| Card::Game(api::Game { id: i.to_string(), ..Default::default() })).collect()
    }

    fn streams(count: usize) -> Vec<Card> {
        (0..count).map(|i| Card::Stream(api::Stream { id: i.to_string(), login: format!("c{i}"), ..Default::default() })).collect()
    }

    #[test]
    fn grid_wraps_and_moves_by_line() {
        let mut rows = Rows::new(100.0);
        rows.rows.push(Row::with(1, "Games", Layout::Grid, games(20)));
        let columns = rows.rows[0].columns();
        assert_eq!(columns, 8);
        assert_eq!(rows.rows[0].lines(), 3);
        rows.key(Key::Down);
        assert_eq!(rows.rows[0].focus, 8);
        rows.key(Key::Down);
        assert_eq!(rows.rows[0].focus, 16);
        rows.key(Key::Right);
        rows.key(Key::Right);
        rows.key(Key::Right);
        rows.key(Key::Right);
        assert_eq!(rows.rows[0].focus, 19, "stops at the last card");
        rows.key(Key::Up);
        assert_eq!(rows.rows[0].focus, 11);
        rows.rows[0].focus = 7;
        rows.key(Key::Right);
        assert_eq!(rows.rows[0].focus, 7, "doesn't wrap to the next line");
    }

    #[test]
    fn focus_travels_between_rows_and_leaves_at_the_top() {
        let mut rows = Rows::new(100.0);
        rows.rows.push(Row::with(1, "Live", Layout::Shelf, streams(6)));
        rows.rows.push(Row::new(2, "Loading", Layout::Shelf));
        rows.rows.push(Row::with(3, "Games", Layout::Grid, games(20)));
        rows.key(Key::Right);
        assert_eq!(rows.rows[0].focus, 1);
        rows.key(Key::Down);
        assert_eq!(rows.focus, 2, "skips the empty row");
        // Second stream card is centred near the third or fourth game column.
        assert!((1..=3).contains(&rows.rows[2].focus), "kept its place: {}", rows.rows[2].focus);
        rows.key(Key::Up);
        assert_eq!(rows.focus, 0);
        assert!(matches!(rows.key(Key::Up), RowsEvent::Leave));
        assert!(matches!(rows.key(Key::Ok), RowsEvent::Activate(Card::Stream(_))));
    }

    #[test]
    fn empty_rows_take_no_focus() {
        let mut rows = Rows::new(100.0);
        rows.rows.push(Row::new(1, "Nothing", Layout::Shelf));
        assert!(!rows.has_focusable());
        assert!(matches!(rows.key(Key::Ok), RowsEvent::None));
        assert!(matches!(rows.key(Key::Up), RowsEvent::Leave));
    }
}
