//! The browsing screens: Home, Following, Browse, a category, a channel,
//! Search, Settings and signing in.

use super::keyboard::{Keyboard, KeyboardEvent};
use super::rows::{Card, Layout, Row, Rows, RowsEvent};
use super::theme::*;
use super::{Action, PlayRequest, Screen, Shared, Tab};
use crate::gfx::{Color, Images, Rect, Weight};
use crate::platform::sdl::Key;
use crate::store::{AdMode, ChatMode, FavoriteChannel, FavoriteGame, LiveStart, ResumeMode, SignIn, WatchKind};
use crate::twitch::{api, auth};
use std::any::Any;

fn take<T: 'static>(value: Box<dyn Any + Send>) -> Option<T> {
    value.downcast::<T>().ok().map(|boxed| *boxed)
}

/// Fills a row from a finished request, or says why it's empty.
fn fill<T>(rows: &mut Rows, tag: u32, result: Option<api::Result<Vec<T>>>, card: impl Fn(T) -> Card, nothing: &str) {
    let Some(row) = rows.row(tag) else { return };
    match result {
        Some(Ok(items)) => {
            row.set(items.into_iter().map(card).collect());
            row.empty = nothing.to_string();
        }
        Some(Err(error)) => {
            row.loading = false;
            row.empty = error;
        }
        None => row.loading = false,
    }
}

fn channel_of(card: &Card) -> Option<FavoriteChannel> {
    match card {
        Card::Stream(stream) => Some(FavoriteChannel { login: stream.login.clone(), name: stream.name.clone(), avatar: stream.avatar.clone() }),
        Card::Video(video) if !video.login.is_empty() => Some(FavoriteChannel { login: video.login.clone(), name: video.name.clone(), avatar: video.avatar.clone() }),
        Card::Clip(clip) if !clip.login.is_empty() => Some(FavoriteChannel { login: clip.login.clone(), name: clip.name.clone(), avatar: String::new() }),
        Card::Channel(channel) => Some(FavoriteChannel { login: channel.login.clone(), name: channel.name.clone(), avatar: channel.avatar.clone() }),
        Card::Watched(watched) if !watched.login.is_empty() => Some(FavoriteChannel { login: watched.login.clone(), name: watched.name.clone(), avatar: watched.avatar.clone() }),
        _ => None,
    }
}

/// What OK does on a card.
fn open(s: &mut Shared, card: &Card) -> Action {
    match card {
        Card::Stream(stream) => Action::Play(PlayRequest::Live { login: stream.login.clone(), from_start: false }),
        Card::Video(video) => Action::Play(PlayRequest::Video { id: video.id.clone(), start: None }),
        Card::Clip(clip) => Action::Play(PlayRequest::Clip { slug: clip.slug.clone() }),
        Card::Game(game) => {
            let id = s.tasks.screen_id();
            Action::Push(Box::new(Category::new(s, id, game.clone())))
        }
        Card::Channel(channel) => {
            let id = s.tasks.screen_id();
            Action::Push(Box::new(ChannelScreen::new(s, id, &channel.login, &channel.name, &channel.avatar)))
        }
        Card::Watched(watched) => match watched.kind {
            WatchKind::Video => Action::Play(PlayRequest::Video { id: watched.id.clone(), start: None }),
            WatchKind::Clip => Action::Play(PlayRequest::Clip { slug: watched.id.clone() }),
            WatchKind::Live => {
                if s.live.contains_key(&watched.login.to_lowercase()) {
                    Action::Play(PlayRequest::Live { login: watched.login.clone(), from_start: false })
                } else if let Some(archive) = &watched.archive {
                    // Over (or not known to be live): its recording, which
                    // offers to continue where the live stream was left.
                    Action::Play(PlayRequest::Video { id: archive.clone(), start: None })
                } else {
                    let id = s.tasks.screen_id();
                    Action::Push(Box::new(ChannelScreen::new(s, id, &watched.login, &watched.name, &watched.avatar)))
                }
            }
        },
        Card::Button { .. } => Action::None,
    }
}

/// The colour keys on a card: yellow keeps or drops a favourite, blue opens
/// the channel, red forgets something watched.
fn shortcut(s: &mut Shared, key: Key, card: Option<&Card>) -> Option<Action> {
    let card = card?;
    match key {
        Key::Yellow => {
            if let Card::Game(game) = card {
                let added = s.store.toggle_game(FavoriteGame { id: game.id.clone(), name: game.name.clone(), box_art: game.box_art.clone() });
                s.toast(if added { format!("{} added to favourites", game.name) } else { format!("{} removed from favourites", game.name) });
            } else if let Some(channel) = channel_of(card) {
                let name = if channel.name.is_empty() { channel.login.clone() } else { channel.name.clone() };
                let added = s.store.toggle_channel(channel);
                s.toast(if added { format!("{name} added to favourites") } else { format!("{name} removed from favourites") });
                s.wants_live_refresh();
            } else {
                return None;
            }
            s.generation += 1;
            Some(Action::None)
        }
        Key::Blue => {
            if matches!(card, Card::Channel(_)) {
                return None;
            }
            let channel = channel_of(card)?;
            let id = s.tasks.screen_id();
            Some(Action::Push(Box::new(ChannelScreen::new(s, id, &channel.login, &channel.name, &channel.avatar))))
        }
        Key::Red => {
            if let Card::Watched(watched) = card {
                s.store.forget_watched(watched.kind, &watched.id);
                s.generation += 1;
                s.toast("Removed from Continue watching");
                return Some(Action::None);
            }
            None
        }
        _ => None,
    }
}

/// The colour-key legend at the bottom of a screen, for the focused card.
fn hints(s: &mut Shared, card: Option<&Card>) {
    let Some(card) = card else { return };
    let mut items: Vec<(Color, String)> = Vec::new();
    if let Card::Watched(_) = card {
        items.push((Color::hex(0xe03131), "Remove".into()));
    }
    match card {
        Card::Game(game) => items.push((Color::hex(0xf2c200), if s.store.is_favorite_game(&game.id) { "Unfavourite" } else { "Favourite" }.into())),
        _ => {
            if let Some(channel) = channel_of(card) {
                items.push((Color::hex(0xf2c200), if s.store.is_favorite_channel(&channel.login) { "Unfavourite" } else { "Favourite" }.into()));
                if !matches!(card, Card::Channel(_)) {
                    items.push((Color::hex(0x3b82f6), "Channel".into()));
                }
            }
        }
    }
    if items.is_empty() {
        return;
    }
    let total: f32 = items.iter().map(|(_, label)| s.r.text_width(label, 21.0, Weight::Regular) + 62.0).sum();
    let mut x = 1920.0 - MARGIN - total + 20.0;
    s.r.rect(Rect::new(x - 26.0, 1012.0, total + 12.0, 44.0), 22.0, Color::hex(0x18181b).alpha(0.94));
    for (color, label) in items {
        s.r.rect(Rect::new(x, 1025.0, 18.0, 18.0), 9.0, color);
        let width = s.r.text(&label, x + 28.0, 1021.0, 21.0, Weight::Regular, TEXT_DIM, 300.0);
        x += width + 62.0;
    }
}

fn rows_key(s: &mut Shared, rows: &mut Rows, key: Key) -> Result<Action, Card> {
    if let Some(action) = shortcut(s, key, rows.focused_card()) {
        return Ok(action);
    }
    match key {
        Key::Back => Ok(Action::Pop),
        _ => match rows.key(key) {
            RowsEvent::Activate(card) => match card {
                Card::Button { .. } => Err(card),
                other => Ok(open(s, &other)),
            },
            RowsEvent::Leave => Ok(Action::FocusNav),
            RowsEvent::None => Ok(Action::None),
        },
    }
}

fn rows_click(s: &mut Shared, rows: &mut Rows, x: f32, y: f32) -> Result<Action, Card> {
    match rows.click(x, y) {
        RowsEvent::Activate(Card::Button { id, label, detail, icon }) => Err(Card::Button { id, label, detail, icon }),
        RowsEvent::Activate(card) => Ok(open(s, &card)),
        _ => Ok(Action::None),
    }
}

fn wheel_key(amount: f32) -> Key {
    if amount < 0.0 {
        Key::Down
    } else {
        Key::Up
    }
}

// ---------------------------------------------------------------- Home

const HOME_CONTINUE: u32 = 1;
const HOME_MINE: u32 = 2;
const HOME_FEATURED: u32 = 3;
const HOME_TOP: u32 = 4;
const HOME_GAMES: u32 = 5;

pub struct Home {
    id: u64,
    rows: Rows,
    generation: u64,
    loaded_at: f64,
}

impl Home {
    pub fn new(s: &mut Shared, id: u64) -> Home {
        let mut rows = Rows::new(NAV_HEIGHT);
        let mut continue_row = Row::new(HOME_CONTINUE, "Continue watching", Layout::Shelf);
        continue_row.loading = false;
        let mut mine = Row::new(HOME_MINE, "Your channels, live now", Layout::Shelf);
        mine.loading = false;
        rows.rows.push(continue_row);
        rows.rows.push(mine);
        rows.rows.push(Row::new(HOME_FEATURED, "Featured", Layout::Shelf));
        rows.rows.push(Row::new(HOME_GAMES, "Popular categories", Layout::Shelf));
        rows.rows.push(Row::new(HOME_TOP, "Most watched right now", Layout::Grid));
        let mut home = Home { id, rows, generation: u64::MAX, loaded_at: 0.0 };
        home.load(s);
        home.personal(s);
        home
    }

    fn load(&mut self, s: &mut Shared) {
        self.loaded_at = s.now;
        s.tasks.spawn(self.id, HOME_FEATURED, api::featured_streams);
        s.tasks.spawn(self.id, HOME_TOP, || api::top_streams(None, 30).map(|page| page.items));
        s.tasks.spawn(self.id, HOME_GAMES, || api::top_games(None, 24).map(|page| page.items));
    }

    /// The rows that come from this TV: what was watched, who is live.
    fn personal(&mut self, s: &mut Shared) {
        if self.generation == s.generation {
            return;
        }
        self.generation = s.generation;
        // One card per broadcast: watched live and as a recording is the
        // same thing, and the newest entry says where it was left.
        let mut seen: Vec<String> = Vec::new();
        let watched: Vec<Card> = s
            .store
            .data
            .watched
            .iter()
            .filter(|w| w.kind == WatchKind::Live || w.resumable())
            .filter(|w| match w.broadcast() {
                Some(broadcast) if seen.iter().any(|b| b == broadcast) => false,
                Some(broadcast) => {
                    seen.push(broadcast.to_string());
                    true
                }
                None => true,
            })
            .take(12)
            .cloned()
            .map(Card::Watched)
            .collect();
        if let Some(row) = self.rows.row(HOME_CONTINUE) {
            row.set(watched);
        }
        let mut live: Vec<api::Stream> = s.live.values().cloned().collect();
        live.sort_by(|a, b| b.viewers.cmp(&a.viewers));
        if let Some(row) = self.rows.row(HOME_MINE) {
            row.set(live.into_iter().map(Card::Stream).collect());
        }
    }
}

impl Screen for Home {
    fn id(&self) -> u64 {
        self.id
    }

    fn key(&mut self, s: &mut Shared, key: Key, _repeat: bool) -> Action {
        rows_key(s, &mut self.rows, key).unwrap_or(Action::None)
    }

    fn pointer(&mut self, _s: &mut Shared, x: f32, y: f32) {
        self.rows.pointer(x, y);
    }

    fn click(&mut self, s: &mut Shared, x: f32, y: f32) -> Action {
        rows_click(s, &mut self.rows, x, y).unwrap_or(Action::None)
    }

    fn wheel(&mut self, s: &mut Shared, amount: f32) -> Action {
        self.key(s, wheel_key(amount), false)
    }

    fn done(&mut self, _s: &mut Shared, tag: u32, value: Box<dyn Any + Send>) {
        match tag {
            HOME_FEATURED | HOME_TOP => fill(&mut self.rows, tag, take::<api::Result<Vec<api::Stream>>>(value), Card::Stream, "Nothing is live right now."),
            HOME_GAMES => fill(&mut self.rows, tag, take::<api::Result<Vec<api::Game>>>(value), Card::Game, ""),
            _ => {}
        }
    }

    fn resumed(&mut self, s: &mut Shared) {
        // Viewer counts and previews age: reload after a few minutes away.
        if s.now - self.loaded_at > 180.0 {
            self.load(s);
        }
        self.generation = u64::MAX;
    }

    fn draw(&mut self, s: &mut Shared, focused: bool) {
        self.personal(s);
        self.rows.draw(s, focused);
        if focused {
            hints(s, self.rows.focused_card().cloned().as_ref());
        }
    }
}

// ---------------------------------------------------------------- Following

const FOLLOWING_LIVE: u32 = 1;
const FOLLOWING_CHANNELS: u32 = 2;
const FOLLOWING_GAMES: u32 = 3;
const FOLLOWING_ACTIONS: u32 = 4;
const BUTTON_SIGN_IN: u32 = 1;
const BUTTON_SEARCH: u32 = 2;

pub struct Following {
    id: u64,
    rows: Rows,
    generation: u64,
    channels: Vec<api::Channel>,
}

impl Following {
    pub fn new(s: &mut Shared, id: u64) -> Following {
        let mut rows = Rows::new(NAV_HEIGHT);
        for (tag, title, layout) in [
            (FOLLOWING_LIVE, "Live now", Layout::Grid),
            (FOLLOWING_CHANNELS, "Channels", Layout::Grid),
            (FOLLOWING_GAMES, "Categories", Layout::Shelf),
            (FOLLOWING_ACTIONS, "", Layout::Shelf),
        ] {
            let mut row = Row::new(tag, title, layout);
            row.loading = false;
            rows.rows.push(row);
        }
        let mut screen = Following { id, rows, generation: u64::MAX, channels: Vec::new() };
        screen.rebuild(s);
        screen
    }

    fn rebuild(&mut self, s: &mut Shared) {
        if self.generation == s.generation {
            return;
        }
        self.generation = s.generation;
        let logins = s.my_channels();
        if !logins.is_empty() {
            s.tasks.spawn(self.id, FOLLOWING_CHANNELS, move || api::channels(&logins));
        } else {
            self.channels.clear();
        }
        self.fill(s);
    }

    fn fill(&mut self, s: &mut Shared) {
        let logins = s.my_channels();
        let mut live: Vec<api::Stream> = s.live.values().cloned().collect();
        live.sort_by(|a, b| b.viewers.cmp(&a.viewers));
        let nobody = logins.is_empty();
        if let Some(row) = self.rows.row(FOLLOWING_LIVE) {
            row.set(live.into_iter().map(Card::Stream).collect());
            row.empty = if nobody { String::new() } else { "None of your channels is live right now.".into() };
        }
        // Known details first; favourites not looked up yet show what was saved.
        let cards: Vec<Card> = logins
            .iter()
            .map(|login| match self.channels.iter().find(|c| c.login.eq_ignore_ascii_case(login)) {
                Some(channel) => Card::Channel(channel.clone()),
                None => {
                    let saved = s.store.data.channels.iter().find(|c| c.login.eq_ignore_ascii_case(login));
                    Card::Channel(api::Channel {
                        login: login.clone(),
                        name: saved.map(|c| c.name.clone()).unwrap_or_else(|| login.clone()),
                        avatar: saved.map(|c| c.avatar.clone()).unwrap_or_default(),
                        ..Default::default()
                    })
                }
            })
            .collect();
        if let Some(row) = self.rows.row(FOLLOWING_CHANNELS) {
            row.set(cards);
            row.empty = "No favourite channels yet. Press the yellow button on any stream or channel to keep it here.".into();
        }
        let games: Vec<Card> = s.store.data.games.iter().map(|g| Card::Game(api::Game { id: g.id.clone(), name: g.name.clone(), box_art: g.box_art.clone(), viewers: 0 })).collect();
        if let Some(row) = self.rows.row(FOLLOWING_GAMES) {
            row.set(games);
        }
        let mut actions = Vec::new();
        if s.account.is_none() {
            actions.push(Card::Button { id: BUTTON_SIGN_IN, label: "Sign in to Twitch".into(), detail: "See the channels you follow".into(), icon: "👤" });
        }
        actions.push(Card::Button { id: BUTTON_SEARCH, label: "Find channels".into(), detail: "Search and add favourites".into(), icon: "🔍" });
        if let Some(row) = self.rows.row(FOLLOWING_ACTIONS) {
            row.set(actions);
        }
    }

    fn button(&mut self, s: &mut Shared, card: Card) -> Action {
        match card {
            Card::Button { id: BUTTON_SIGN_IN, .. } => {
                let id = s.tasks.screen_id();
                Action::Push(Box::new(SignInScreen::new(s, id)))
            }
            Card::Button { id: BUTTON_SEARCH, .. } => Action::Tab(Tab::Search),
            _ => Action::None,
        }
    }
}

impl Screen for Following {
    fn id(&self) -> u64 {
        self.id
    }

    fn key(&mut self, s: &mut Shared, key: Key, _repeat: bool) -> Action {
        match rows_key(s, &mut self.rows, key) {
            Ok(action) => action,
            Err(card) => self.button(s, card),
        }
    }

    fn pointer(&mut self, _s: &mut Shared, x: f32, y: f32) {
        self.rows.pointer(x, y);
    }

    fn click(&mut self, s: &mut Shared, x: f32, y: f32) -> Action {
        match rows_click(s, &mut self.rows, x, y) {
            Ok(action) => action,
            Err(card) => self.button(s, card),
        }
    }

    fn wheel(&mut self, s: &mut Shared, amount: f32) -> Action {
        self.key(s, wheel_key(amount), false)
    }

    fn done(&mut self, s: &mut Shared, tag: u32, value: Box<dyn Any + Send>) {
        if tag == FOLLOWING_CHANNELS {
            if let Some(Ok(channels)) = take::<api::Result<Vec<api::Channel>>>(value) {
                self.channels = channels;
                self.fill(s);
            }
        }
    }

    fn resumed(&mut self, _s: &mut Shared) {
        self.generation = u64::MAX;
    }

    fn draw(&mut self, s: &mut Shared, focused: bool) {
        self.rebuild(s);
        self.rows.draw(s, focused);
        if focused {
            hints(s, self.rows.focused_card().cloned().as_ref());
        }
    }
}

// ---------------------------------------------------------------- Browse

const BROWSE_MINE: u32 = 1;
const BROWSE_ALL: u32 = 2;

pub struct Browse {
    id: u64,
    rows: Rows,
    generation: u64,
}

impl Browse {
    pub fn new(s: &mut Shared, id: u64) -> Browse {
        let mut rows = Rows::new(NAV_HEIGHT);
        let mut mine = Row::new(BROWSE_MINE, "Your categories", Layout::Shelf);
        mine.loading = false;
        rows.rows.push(mine);
        rows.rows.push(Row::new(BROWSE_ALL, "Categories by viewers", Layout::Grid));
        s.tasks.spawn(id, BROWSE_ALL, || api::top_games(None, 100).map(|page| page.items));
        Browse { id, rows, generation: u64::MAX }
    }
}

impl Screen for Browse {
    fn id(&self) -> u64 {
        self.id
    }

    fn key(&mut self, s: &mut Shared, key: Key, _repeat: bool) -> Action {
        rows_key(s, &mut self.rows, key).unwrap_or(Action::None)
    }

    fn pointer(&mut self, _s: &mut Shared, x: f32, y: f32) {
        self.rows.pointer(x, y);
    }

    fn click(&mut self, s: &mut Shared, x: f32, y: f32) -> Action {
        rows_click(s, &mut self.rows, x, y).unwrap_or(Action::None)
    }

    fn wheel(&mut self, s: &mut Shared, amount: f32) -> Action {
        self.key(s, wheel_key(amount), false)
    }

    fn done(&mut self, _s: &mut Shared, tag: u32, value: Box<dyn Any + Send>) {
        if tag == BROWSE_ALL {
            fill(&mut self.rows, tag, take::<api::Result<Vec<api::Game>>>(value), Card::Game, "");
        }
    }

    fn resumed(&mut self, _s: &mut Shared) {
        self.generation = u64::MAX;
    }

    fn draw(&mut self, s: &mut Shared, focused: bool) {
        if self.generation != s.generation {
            self.generation = s.generation;
            let games: Vec<Card> = s.store.data.games.iter().map(|g| Card::Game(api::Game { id: g.id.clone(), name: g.name.clone(), box_art: g.box_art.clone(), viewers: 0 })).collect();
            if let Some(row) = self.rows.row(BROWSE_MINE) {
                row.set(games);
            }
        }
        self.rows.draw(s, focused);
        if focused {
            hints(s, self.rows.focused_card().cloned().as_ref());
        }
    }
}

// ---------------------------------------------------------------- Category

const CATEGORY_LIVE: u32 = 1;
const CATEGORY_VIDEOS: u32 = 2;
const CATEGORY_CLIPS: u32 = 3;

pub struct Category {
    id: u64,
    game: api::Game,
    rows: Rows,
}

impl Category {
    pub fn new(s: &mut Shared, id: u64, game: api::Game) -> Category {
        let mut rows = Rows::new(250.0);
        rows.rows.push(Row::new(CATEGORY_LIVE, "Live channels", Layout::Grid));
        rows.rows.push(Row::new(CATEGORY_CLIPS, "Top clips this week", Layout::Shelf));
        rows.rows.push(Row::new(CATEGORY_VIDEOS, "Popular videos", Layout::Shelf));
        let game_id = game.id.clone();
        s.tasks.spawn(id, CATEGORY_LIVE, move || api::game_streams(&game_id, None, 100).map(|page| page.items));
        let game_id = game.id.clone();
        s.tasks.spawn(id, CATEGORY_VIDEOS, move || api::game_videos(&game_id, None, 20).map(|page| page.items));
        let game_id = game.id.clone();
        s.tasks.spawn(id, CATEGORY_CLIPS, move || api::game_clips(&game_id, "LAST_WEEK", None, 20).map(|page| page.items));
        Category { id, game, rows }
    }
}

impl Screen for Category {
    fn id(&self) -> u64 {
        self.id
    }

    fn key(&mut self, s: &mut Shared, key: Key, _repeat: bool) -> Action {
        // With no card to act on, yellow is the category itself.
        if key == Key::Yellow && !matches!(self.rows.focused_card(), Some(Card::Game(_))) && self.rows.focused_card().and_then(channel_of).is_none() {
            return shortcut(s, key, Some(&Card::Game(self.game.clone()))).unwrap_or(Action::None);
        }
        match rows_key(s, &mut self.rows, key) {
            Ok(Action::FocusNav) => Action::None,
            Ok(action) => action,
            Err(_) => Action::None,
        }
    }

    fn pointer(&mut self, _s: &mut Shared, x: f32, y: f32) {
        self.rows.pointer(x, y);
    }

    fn click(&mut self, s: &mut Shared, x: f32, y: f32) -> Action {
        rows_click(s, &mut self.rows, x, y).unwrap_or(Action::None)
    }

    fn wheel(&mut self, s: &mut Shared, amount: f32) -> Action {
        self.key(s, wheel_key(amount), false)
    }

    fn done(&mut self, _s: &mut Shared, tag: u32, value: Box<dyn Any + Send>) {
        match tag {
            CATEGORY_LIVE => fill(&mut self.rows, tag, take::<api::Result<Vec<api::Stream>>>(value), Card::Stream, "Nobody is live in this category right now."),
            CATEGORY_VIDEOS => fill(&mut self.rows, tag, take::<api::Result<Vec<api::Video>>>(value), Card::Video, ""),
            CATEGORY_CLIPS => fill(&mut self.rows, tag, take::<api::Result<Vec<api::Clip>>>(value), Card::Clip, ""),
            _ => {}
        }
    }

    fn draw(&mut self, s: &mut Shared, focused: bool) {
        self.rows.draw(s, focused);
        // Header.
        s.r.rect(Rect::new(0.0, 0.0, 1920.0, 250.0), 0.0, BACKGROUND);
        let art = Rect::new(MARGIN, 40.0, 140.0, 187.0);
        s.r.rect(art, 10.0, SURFACE);
        if let Some((texture, age)) = s.images.get_sized(&self.game.box_art, 400) {
            s.r.image(texture, art, 10.0, Images::fade(age));
        }
        let x = MARGIN + 176.0;
        s.r.text("CATEGORY", x, 52.0, 20.0, Weight::Bold, ACCENT_LIGHT, 600.0);
        s.r.text(&self.game.name, x, 80.0, 54.0, Weight::Bold, TEXT, 1920.0 - x - MARGIN);
        let mut detail = String::new();
        if self.game.viewers > 0 {
            detail = format!("{} watching now", compact(self.game.viewers));
        }
        if s.store.is_favorite_game(&self.game.id) {
            detail.push_str(if detail.is_empty() { "★ In your favourites" } else { "  ·  ★ In your favourites" });
        }
        s.r.text(&detail, x, 156.0, 26.0, Weight::Regular, TEXT_DIM, 1200.0);
        if focused {
            let card = self.rows.focused_card().cloned().unwrap_or(Card::Game(self.game.clone()));
            hints(s, Some(&card));
        }
    }
}

// ---------------------------------------------------------------- Channel

const CHANNEL_INFO: u32 = 1;
const CHANNEL_LIVE: u32 = 2;
const CHANNEL_ACTIONS: u32 = 3;
const CHANNEL_BROADCASTS: u32 = 4;
const CHANNEL_HIGHLIGHTS: u32 = 5;
const CHANNEL_CLIPS: u32 = 6;
const CHANNEL_TOP_CLIPS: u32 = 7;
const CHANNEL_UPLOADS: u32 = 8;
const BUTTON_FAVORITE: u32 = 10;
const BUTTON_FROM_START: u32 = 11;

pub struct ChannelScreen {
    id: u64,
    login: String,
    channel: api::Channel,
    rows: Rows,
    generation: u64,
}

impl ChannelScreen {
    pub fn new(s: &mut Shared, id: u64, login: &str, name: &str, avatar: &str) -> ChannelScreen {
        let mut rows = Rows::new(290.0);
        let mut live = Row::new(CHANNEL_LIVE, "Live now", Layout::Shelf);
        live.loading = false;
        rows.rows.push(live);
        rows.rows.push(Row::new(CHANNEL_BROADCASTS, "Past broadcasts", Layout::Shelf));
        rows.rows.push(Row::new(CHANNEL_CLIPS, "Clips this week", Layout::Shelf));
        rows.rows.push(Row::new(CHANNEL_HIGHLIGHTS, "Highlights", Layout::Shelf));
        rows.rows.push(Row::new(CHANNEL_TOP_CLIPS, "Most watched clips", Layout::Shelf));
        rows.rows.push(Row::new(CHANNEL_UPLOADS, "Uploads", Layout::Shelf));
        let mut actions = Row::new(CHANNEL_ACTIONS, "", Layout::Shelf);
        actions.loading = false;
        rows.rows.push(actions);
        let login = login.to_lowercase();
        macro_rules! load {
            ($tag:expr, $work:expr) => {{
                let login = login.clone();
                s.tasks.spawn(id, $tag, move || $work(&login));
            }};
        }
        load!(CHANNEL_INFO, |login: &str| api::channel(login));
        load!(CHANNEL_BROADCASTS, |login: &str| api::channel_videos(login, "ARCHIVE", None, 30).map(|p| p.items));
        load!(CHANNEL_HIGHLIGHTS, |login: &str| api::channel_videos(login, "HIGHLIGHT", None, 20).map(|p| p.items));
        load!(CHANNEL_UPLOADS, |login: &str| api::channel_videos(login, "UPLOAD", None, 20).map(|p| p.items));
        load!(CHANNEL_CLIPS, |login: &str| api::channel_clips(login, "LAST_WEEK", None, 20).map(|p| p.items));
        load!(CHANNEL_TOP_CLIPS, |login: &str| api::channel_clips(login, "ALL_TIME", None, 20).map(|p| p.items));
        let channel = api::Channel { login: login.clone(), name: if name.is_empty() { login.clone() } else { name.to_string() }, avatar: avatar.to_string(), ..Default::default() };
        ChannelScreen { id, login, channel, rows, generation: u64::MAX }
    }

    fn personal(&mut self, s: &mut Shared) {
        if self.generation == s.generation {
            return;
        }
        self.generation = s.generation;
        let favorite = s.store.is_favorite_channel(&self.login);
        let button = Card::Button {
            id: BUTTON_FAVORITE,
            label: if favorite { "Remove from favourites".into() } else { "Add to favourites".into() },
            detail: if favorite { "It's on Home and Following".into() } else { "Keep it on Home and Following".into() },
            icon: "★",
        };
        if let Some(row) = self.rows.row(CHANNEL_ACTIONS) {
            row.set(vec![button]);
        }
    }

    fn live_row(&mut self) {
        let mut cards = Vec::new();
        if let Some(stream) = &self.channel.stream {
            cards.push(Card::Stream(stream.clone()));
            if stream.archive_id.is_some() {
                cards.push(Card::Button { id: BUTTON_FROM_START, label: "Watch from the beginning".into(), detail: format!("Started {}", ago(stream.started, crate::store::now())), icon: "⏮" });
            }
        }
        if let Some(row) = self.rows.row(CHANNEL_LIVE) {
            row.set(cards);
        }
    }

    fn favorite(&self) -> FavoriteChannel {
        FavoriteChannel { login: self.login.clone(), name: self.channel.name.clone(), avatar: self.channel.avatar.clone() }
    }

    fn button(&mut self, s: &mut Shared, card: Card) -> Action {
        match card {
            Card::Button { id: BUTTON_FAVORITE, .. } => {
                let card = Card::Channel(self.channel.clone());
                shortcut(s, Key::Yellow, Some(&card)).unwrap_or(Action::None)
            }
            Card::Button { id: BUTTON_FROM_START, .. } => Action::Play(PlayRequest::Live { login: self.login.clone(), from_start: true }),
            _ => Action::None,
        }
    }
}

impl Screen for ChannelScreen {
    fn id(&self) -> u64 {
        self.id
    }

    fn key(&mut self, s: &mut Shared, key: Key, _repeat: bool) -> Action {
        if key == Key::Yellow {
            let name = self.channel.name.clone();
            let added = s.store.toggle_channel(self.favorite());
            s.toast(if added { format!("{name} added to favourites") } else { format!("{name} removed from favourites") });
            s.generation += 1;
            s.wants_live_refresh();
            return Action::None;
        }
        if key == Key::Blue {
            return Action::None;
        }
        match rows_key(s, &mut self.rows, key) {
            Ok(Action::FocusNav) => Action::None,
            Ok(action) => action,
            Err(card) => self.button(s, card),
        }
    }

    fn pointer(&mut self, _s: &mut Shared, x: f32, y: f32) {
        self.rows.pointer(x, y);
    }

    fn click(&mut self, s: &mut Shared, x: f32, y: f32) -> Action {
        match rows_click(s, &mut self.rows, x, y) {
            Ok(action) => action,
            Err(card) => self.button(s, card),
        }
    }

    fn wheel(&mut self, s: &mut Shared, amount: f32) -> Action {
        self.key(s, wheel_key(amount), false)
    }

    fn done(&mut self, _s: &mut Shared, tag: u32, value: Box<dyn Any + Send>) {
        let with_owner = |mut video: api::Video, channel: &api::Channel| {
            // A channel's own videos don't need its picture on every card.
            video.avatar.clear();
            if video.name.is_empty() {
                video.name = channel.name.clone();
            }
            Card::Video(video)
        };
        match tag {
            CHANNEL_INFO => {
                if let Some(Ok(channel)) = take::<api::Result<api::Channel>>(value) {
                    self.channel = channel;
                    self.live_row();
                }
            }
            CHANNEL_BROADCASTS | CHANNEL_HIGHLIGHTS | CHANNEL_UPLOADS => {
                let channel = self.channel.clone();
                let nothing = if tag == CHANNEL_BROADCASTS { "This channel keeps no past broadcasts." } else { "" };
                fill(&mut self.rows, tag, take::<api::Result<Vec<api::Video>>>(value), |video| with_owner(video, &channel), nothing);
            }
            CHANNEL_CLIPS | CHANNEL_TOP_CLIPS => fill(&mut self.rows, tag, take::<api::Result<Vec<api::Clip>>>(value), Card::Clip, ""),
            _ => {}
        }
    }

    fn resumed(&mut self, _s: &mut Shared) {
        self.generation = u64::MAX;
    }

    fn draw(&mut self, s: &mut Shared, focused: bool) {
        self.personal(s);
        self.rows.draw(s, focused);
        // Header: the banner, dimmed, with the channel over it.
        s.r.rect(Rect::new(0.0, 0.0, 1920.0, 290.0), 0.0, BACKGROUND);
        if let Some((texture, age)) = s.images.get_sized(&self.channel.banner, 1024) {
            s.r.image(texture, Rect::new(0.0, 0.0, 1920.0, 290.0), 0.0, 0.42 * Images::fade(age));
        }
        s.r.gradient(Rect::new(0.0, 130.0, 1920.0, 160.0), 0.0, BACKGROUND.alpha(0.0), BACKGROUND);
        let avatar = Rect::new(MARGIN, 60.0, 180.0, 180.0);
        let live = self.channel.stream.is_some();
        if live {
            s.r.stroke(Rect::new(avatar.x - 6.0, avatar.y - 6.0, 192.0, 192.0), 96.0, 4.0, LIVE);
        }
        s.r.rect(avatar, 90.0, SURFACE);
        if let Some((texture, age)) = s.images.get_sized(&self.channel.avatar, 300) {
            s.r.image(texture, avatar, 90.0, Images::fade(age));
        }
        let x = MARGIN + 220.0;
        let width = 1920.0 - x - MARGIN;
        let name_width = s.r.text(&self.channel.name, x, 62.0, 54.0, Weight::Bold, TEXT, width - 200.0);
        let mut badge_x = x + name_width + 20.0;
        if self.channel.partner {
            s.r.rect(Rect::new(badge_x, 80.0, 34.0, 34.0), 17.0, ACCENT);
            s.r.text("✓", badge_x + 8.0, 82.0, 22.0, Weight::Bold, Color::WHITE, 30.0);
            badge_x += 48.0;
        }
        if live {
            s.r.rect(Rect::new(badge_x, 82.0, 74.0, 32.0), 6.0, LIVE);
            s.r.text("LIVE", badge_x + 12.0, 85.0, 21.0, Weight::Bold, Color::WHITE, 80.0);
        }
        let mut detail = Vec::new();
        if self.channel.followers > 0 {
            detail.push(format!("{} followers", compact(self.channel.followers)));
        }
        match (&self.channel.stream, self.channel.last_live) {
            (Some(stream), _) => detail.push(format!("{} watching{}", compact(stream.viewers), if stream.game.is_empty() { String::new() } else { format!(" {}", stream.game) })),
            (None, Some(last)) => detail.push(format!("Last live {}", ago(last, s.now))),
            _ => {}
        }
        if s.store.is_favorite_channel(&self.login) {
            detail.push("★ Favourite".into());
        }
        s.r.text(&detail.join("  ·  "), x, 136.0, 26.0, Weight::Regular, TEXT_DIM, width);
        let description = self.channel.description.clone();
        s.r.paragraph(&description, x, 180.0, 23.0, Weight::Regular, TEXT_DIM, width.min(1200.0), 2, 32.0);
        if focused {
            let favorite = s.store.is_favorite_channel(&self.login);
            let card = Card::Channel(self.channel.clone());
            let _ = favorite;
            hints(s, Some(&card));
        }
    }
}

// ---------------------------------------------------------------- Search

const SEARCH_CHANNELS: u32 = 1;
const SEARCH_STREAMS: u32 = 2;
const SEARCH_GAMES: u32 = 3;
const SEARCH_RESULT: u32 = 9;

#[derive(Clone, Copy, PartialEq)]
enum SearchFocus {
    Keyboard,
    Recent(usize),
    Results,
}

pub struct Search {
    id: u64,
    keyboard: Keyboard,
    rows: Rows,
    focus: SearchFocus,
    searched: String,
    changed_at: f64,
    searching: bool,
    recent_hits: Vec<(usize, Rect)>,
}

const SEARCH_FIELD_Y: f32 = NAV_HEIGHT + 14.0;
const SEARCH_KEYS_Y: f32 = NAV_HEIGHT + 104.0;
const RESULTS_COLLAPSED_Y: f32 = NAV_HEIGHT + 96.0;

impl Search {
    pub fn new(_s: &mut Shared, id: u64) -> Search {
        let rows = Rows::new(SEARCH_KEYS_Y + Keyboard::height() + 24.0);
        Search { id, keyboard: Keyboard::new("", "Search"), rows, focus: SearchFocus::Keyboard, searched: String::new(), changed_at: 0.0, searching: false, recent_hits: Vec::new() }
    }

    fn run(&mut self, s: &mut Shared) {
        let query = self.keyboard.text.trim().to_string();
        self.searched = query.clone();
        if query.is_empty() {
            self.rows.rows.clear();
            self.searching = false;
            return;
        }
        self.searching = true;
        s.tasks.spawn(self.id, SEARCH_RESULT, move || (query.clone(), api::search(&query)));
    }

    fn changed(&mut self, s: &mut Shared) {
        self.changed_at = s.now;
        s.animating = true;
    }

    /// The query is worth remembering once something from its results is opened.
    fn remember(&mut self, s: &mut Shared) {
        let query = self.searched.clone();
        s.store.remember_search(&query);
    }
}

impl Screen for Search {
    fn id(&self) -> u64 {
        self.id
    }

    fn key(&mut self, s: &mut Shared, key: Key, _repeat: bool) -> Action {
        match self.focus {
            SearchFocus::Keyboard => {
                if key == Key::Back {
                    return Action::Pop;
                }
                match self.keyboard.key(key) {
                    KeyboardEvent::Changed => self.changed(s),
                    KeyboardEvent::Done => {
                        self.run(s);
                        self.remember(s);
                    }
                    KeyboardEvent::Leave(Key::Up) => return Action::FocusNav,
                    KeyboardEvent::Leave(Key::Right) if !s.store.data.searches.is_empty() => self.focus = SearchFocus::Recent(0),
                    KeyboardEvent::Leave(Key::Down) if self.rows.has_focusable() => self.focus = SearchFocus::Results,
                    _ => {}
                }
                Action::None
            }
            SearchFocus::Recent(index) => {
                let count = s.store.data.searches.len();
                match key {
                    Key::Up if index == 0 => return Action::FocusNav,
                    Key::Up => self.focus = SearchFocus::Recent(index - 1),
                    Key::Down if index + 1 < count.min(6) => self.focus = SearchFocus::Recent(index + 1),
                    Key::Down if self.rows.has_focusable() => self.focus = SearchFocus::Results,
                    Key::Left | Key::Back => self.focus = SearchFocus::Keyboard,
                    Key::Ok => {
                        if let Some(query) = s.store.data.searches.get(index).cloned() {
                            self.keyboard.text = query;
                            self.run(s);
                            self.remember(s);
                            self.focus = SearchFocus::Keyboard;
                        }
                    }
                    _ => {}
                }
                Action::None
            }
            SearchFocus::Results => {
                if key == Key::Back {
                    self.focus = SearchFocus::Keyboard;
                    return Action::None;
                }
                match rows_key(s, &mut self.rows, key) {
                    Ok(Action::FocusNav) => {
                        self.focus = SearchFocus::Keyboard;
                        Action::None
                    }
                    Ok(action) => {
                        if matches!(action, Action::Push(_) | Action::Play(_)) {
                            self.remember(s);
                        }
                        action
                    }
                    Err(_) => Action::None,
                }
            }
        }
    }

    fn text(&mut self, s: &mut Shared, text: &str) {
        self.keyboard.typed(text);
        self.focus = SearchFocus::Keyboard;
        self.changed(s);
    }

    fn text_field(&self) -> Option<String> {
        Some(self.keyboard.text.clone())
    }

    fn set_text(&mut self, s: &mut Shared, text: &str) {
        self.keyboard.text = text.chars().filter(|c| !c.is_control()).collect();
        if self.focus == SearchFocus::Results {
            self.focus = SearchFocus::Keyboard;
        }
        self.changed(s);
    }

    fn submit_text(&mut self, s: &mut Shared) {
        self.run(s);
        self.remember(s);
    }

    fn pointer(&mut self, _s: &mut Shared, x: f32, y: f32) {
        if self.focus != SearchFocus::Results && self.keyboard.pointer(x, y) {
            self.focus = SearchFocus::Keyboard;
        } else if let Some((index, _)) = self.recent_hits.iter().find(|(_, rect)| rect.contains(x, y)) {
            self.focus = SearchFocus::Recent(*index);
        } else if self.rows.contains(x, y) {
            self.rows.pointer(x, y);
            self.focus = SearchFocus::Results;
        }
    }

    fn click(&mut self, s: &mut Shared, x: f32, y: f32) -> Action {
        if let Some((index, _)) = self.recent_hits.iter().find(|(_, rect)| rect.contains(x, y)).copied() {
            self.focus = SearchFocus::Recent(index);
            return self.key(s, Key::Ok, false);
        }
        if self.focus != SearchFocus::Results {
            match self.keyboard.click(x, y) {
                KeyboardEvent::Changed => {
                    self.changed(s);
                    return Action::None;
                }
                KeyboardEvent::Done => {
                    self.run(s);
                    return Action::None;
                }
                _ => {}
            }
        }
        if self.rows.contains(x, y) {
            self.focus = SearchFocus::Results;
            return rows_click(s, &mut self.rows, x, y).unwrap_or(Action::None);
        }
        Action::None
    }

    fn wheel(&mut self, s: &mut Shared, amount: f32) -> Action {
        if self.focus == SearchFocus::Results || amount < 0.0 && self.rows.has_focusable() {
            self.focus = SearchFocus::Results;
            return self.key(s, wheel_key(amount), false);
        }
        Action::None
    }

    fn update(&mut self, s: &mut Shared) -> Action {
        // Search as the query settles, without waiting for "Search".
        let query = self.keyboard.text.trim();
        if query != self.searched && s.now - self.changed_at > 0.6 {
            self.run(s);
        } else if query != self.searched {
            s.animating = true;
        }
        Action::None
    }

    fn done(&mut self, _s: &mut Shared, tag: u32, value: Box<dyn Any + Send>) {
        if tag != SEARCH_RESULT {
            return;
        }
        let Some((query, result)) = take::<(String, api::Result<api::SearchResults>)>(value) else { return };
        if query != self.searched {
            return;
        }
        self.searching = false;
        self.rows.rows.clear();
        self.rows.focus = 0;
        match result {
            Ok(results) => {
                if !results.channels.is_empty() {
                    self.rows.rows.push(Row::with(SEARCH_CHANNELS, "Channels", Layout::Shelf, results.channels.into_iter().map(Card::Channel).collect()));
                }
                if !results.streams.is_empty() {
                    self.rows.rows.push(Row::with(SEARCH_STREAMS, "Live streams", Layout::Shelf, results.streams.into_iter().map(Card::Stream).collect()));
                }
                if !results.games.is_empty() {
                    self.rows.rows.push(Row::with(SEARCH_GAMES, "Categories", Layout::Shelf, results.games.into_iter().map(Card::Game).collect()));
                }
                if self.rows.rows.is_empty() {
                    let mut row = Row::new(SEARCH_CHANNELS, "", Layout::Shelf);
                    row.loading = false;
                    row.empty = format!("Nothing found for “{query}”.");
                    self.rows.rows.push(row);
                }
            }
            Err(error) => {
                let mut row = Row::new(SEARCH_CHANNELS, "", Layout::Shelf);
                row.loading = false;
                row.empty = error;
                self.rows.rows.push(row);
            }
        }
        if self.focus == SearchFocus::Results && !self.rows.has_focusable() {
            self.focus = SearchFocus::Keyboard;
        }
    }

    fn draw(&mut self, s: &mut Shared, focused: bool) {
        let in_results = self.focus == SearchFocus::Results;
        let expanded_top = SEARCH_KEYS_Y + Keyboard::height() + 24.0;
        let mut top = self.rows.top;
        if approach(&mut top, if in_results { RESULTS_COLLAPSED_Y } else { expanded_top }, s.dt, 14.0) {
            s.animating = true;
        }
        self.rows.top = top;
        self.rows.draw(s, focused && in_results);
        // What's above the results covers rows scrolled under it.
        s.r.rect(Rect::new(0.0, 0.0, 1920.0, top), 0.0, BACKGROUND);
        let field = Rect::new(MARGIN, SEARCH_FIELD_Y, Keyboard::width(), 72.0);
        s.r.rect(field, 14.0, SURFACE);
        if focused && self.focus == SearchFocus::Keyboard {
            s.r.stroke(field, 14.0, 3.0, ACCENT);
        }
        s.r.text("🔍", field.x + 20.0, field.y + 16.0, 30.0, Weight::Regular, TEXT_DIM, 50.0);
        let query = self.keyboard.text.clone();
        if query.is_empty() {
            s.r.text("Search channels, streams and categories", field.x + 72.0, field.y + 19.0, 28.0, Weight::Regular, TEXT_FAINT, field.w - 100.0);
        } else {
            let width = s.r.text(&query, field.x + 72.0, field.y + 17.0, 30.0, Weight::Bold, TEXT, field.w - 110.0);
            if focused && self.focus == SearchFocus::Keyboard && (s.now * 2.0) as u64 % 2 == 0 {
                s.r.rect(Rect::new(field.x + 76.0 + width, field.y + 18.0, 3.0, 36.0), 1.0, ACCENT_LIGHT);
            }
            s.animating |= focused && self.focus == SearchFocus::Keyboard;
        }
        if self.searching {
            s.r.text("Searching…", field.right() + 30.0, field.y + 21.0, 24.0, Weight::Regular, TEXT_FAINT, 300.0);
        }
        self.recent_hits.clear();
        if top > SEARCH_KEYS_Y + 40.0 {
            let fade = ((top - SEARCH_KEYS_Y - 40.0) / (expanded_top - SEARCH_KEYS_Y - 40.0)).clamp(0.0, 1.0);
            let before = s.r.set_opacity(fade);
            s.r.push_clip(Rect::new(0.0, SEARCH_KEYS_Y - 6.0, 1920.0, (top - SEARCH_KEYS_Y).max(0.0)));
            self.keyboard.draw(s, MARGIN, SEARCH_KEYS_Y, focused && self.focus == SearchFocus::Keyboard);
            // Recent searches beside the keyboard.
            let x = MARGIN + Keyboard::width() + 70.0;
            let searches = s.store.data.searches.clone();
            if searches.is_empty() {
                s.r.text("Tips", x, SEARCH_KEYS_Y, 24.0, Weight::Bold, TEXT_DIM, 600.0);
                let tip = "Type with the arrows and OK, or with a phone remote's keyboard. Results appear as you type; press Down to go to them. The yellow button on a result keeps it as a favourite.";
                s.r.paragraph(tip, x, SEARCH_KEYS_Y + 44.0, 23.0, Weight::Regular, TEXT_FAINT, 700.0, 6, 34.0);
            } else {
                s.r.text("Recent searches", x, SEARCH_KEYS_Y, 24.0, Weight::Bold, TEXT_DIM, 600.0);
                for (index, query) in searches.iter().take(6).enumerate() {
                    let rect = Rect::new(x - 16.0, SEARCH_KEYS_Y + 44.0 + index as f32 * 54.0, 560.0, 48.0);
                    let on = focused && self.focus == SearchFocus::Recent(index);
                    if on {
                        s.r.rect(rect, 10.0, Color::WHITE);
                    }
                    s.r.text(query, rect.x + 16.0, rect.y + 8.0, 26.0, Weight::Regular, if on { Color::BLACK } else { TEXT }, rect.w - 32.0);
                    self.recent_hits.push((index, rect));
                }
            }
            s.r.pop_clip();
            s.r.set_opacity(before);
        }
        if focused && in_results {
            hints(s, self.rows.focused_card().cloned().as_ref());
        }
    }
}

// ---------------------------------------------------------------- Settings

#[derive(Clone, Copy, PartialEq, Debug)]
enum Setting {
    Account,
    Quality,
    Ads,
    LiveStart,
    Resume,
    Skip,
    LowLatency,
    Chat,
    ChatSize,
    Stats,
    RemoteControl,
    ClearWatched,
    ClearSearches,
    About,
}

const SETTINGS: [Setting; 14] = [
    Setting::Account,
    Setting::Quality,
    Setting::Ads,
    Setting::LiveStart,
    Setting::Resume,
    Setting::Skip,
    Setting::LowLatency,
    Setting::Chat,
    Setting::ChatSize,
    Setting::Stats,
    Setting::RemoteControl,
    Setting::ClearWatched,
    Setting::ClearSearches,
    Setting::About,
];

pub const QUALITIES: [(u32, &str); 6] = [(0, "Best available"), (1080, "Up to 1080p"), (720, "Up to 720p"), (480, "Up to 480p"), (360, "Up to 360p"), (1, "Audio only")];

pub struct SettingsScreen {
    id: u64,
    focus: usize,
    scroll: f32,
    hits: Vec<(usize, Rect)>,
}

impl SettingsScreen {
    pub fn new(_s: &mut Shared, id: u64) -> SettingsScreen {
        SettingsScreen { id, focus: 0, scroll: 0.0, hits: Vec::new() }
    }

    fn describe(s: &Shared, setting: Setting) -> (&'static str, String, &'static str) {
        let data = &s.store.data.settings;
        let on_off = |on: bool| if on { "On".to_string() } else { "Off".to_string() };
        match setting {
            Setting::Account => match &s.account {
                Some(account) => ("Account", format!("Signed in as {}", account.name), "Press OK to sign out. Favourites on this TV stay."),
                None => ("Account", "Not signed in".into(), "Sign in to see the channels you follow on Twitch."),
            },
            Setting::Quality => (
                "Picture quality",
                QUALITIES.iter().find(|(height, _)| *height == data.max_height).map(|(_, label)| label.to_string()).unwrap_or_else(|| format!("Up to {}p", data.max_height)),
                "The largest picture to play. It can be changed during playback too.",
            ),
            Setting::Ads => (
                "Ad breaks",
                match data.ads {
                    AdMode::Skip => "Skip".into(),
                    AdMode::Show => "Show".into(),
                },
                "Skip: during an ad break the app plays another copy of the stream without it, or waits the break out.",
            ),
            Setting::LiveStart => (
                "Opening a live stream",
                match data.live_start {
                    LiveStart::Ask => "Ask".into(),
                    LiveStart::Live => "Start live".into(),
                    LiveStart::Beginning => "Start at the beginning".into(),
                },
                "Streams that are being recorded can be watched from the start. Ask: choose each time.",
            ),
            Setting::Resume => (
                "Videos watched before",
                match data.resume {
                    ResumeMode::Ask => "Ask".into(),
                    ResumeMode::Always => "Continue where I stopped".into(),
                    ResumeMode::Never => "Start over".into(),
                },
                "Where a video or stream you already watched part of begins.",
            ),
            Setting::Skip => ("Skip step", format!("{} seconds", data.skip_seconds), "How far Left and Right jump during playback. Rewind and Fast-forward jump three times as far."),
            Setting::LowLatency => ("Low latency", on_off(data.low_latency), "Play closer to the live moment, with less buffer against a slow connection."),
            Setting::Chat => (
                "Chat",
                match data.chat {
                    ChatMode::Off => "Hidden".into(),
                    ChatMode::Overlay => "Over the picture".into(),
                    ChatMode::Side => "Beside the picture".into(),
                },
                "Whether and where chat shows when a stream opens. The red button hides or shows it during playback.",
            ),
            Setting::ChatSize => ("Chat text size", format!("{}%", (data.chat_size * 100.0).round()), "How large chat messages are."),
            Setting::Stats => ("Playback statistics", on_off(data.show_stats), "Quality, buffer and delay in a corner during playback."),
            Setting::RemoteControl => ("Remote control from the network", on_off(data.remote_control), "Lets Shepherd and other apps on your network see what plays and control it (port 8779)."),
            Setting::ClearWatched => ("Clear Continue watching", format!("{} entries", s.store.data.watched.len()), "Forgets what was watched and where it was left."),
            Setting::ClearSearches => ("Clear recent searches", format!("{} searches", s.store.data.searches.len()), "Forgets the searches kept on the Search screen."),
            Setting::About => ("About", format!("Twitch Native {}", env!("CARGO_PKG_VERSION")), "An unofficial Twitch player, not affiliated with Twitch. Free software under the GPL 3; its video path follows PlxNative's."),
        }
    }

    fn activate(&mut self, s: &mut Shared, direction: i32) -> Action {
        fn cycle<T: Copy + PartialEq>(options: &[T], current: T, direction: i32) -> T {
            let index = options.iter().position(|o| *o == current).unwrap_or(0) as i32;
            options[(index + direction).rem_euclid(options.len() as i32) as usize]
        }
        let setting = SETTINGS[self.focus];
        let data = &mut s.store.data.settings;
        match setting {
            Setting::Account => {
                if direction == 0 {
                    return Action::None;
                }
                if s.account.is_some() {
                    s.sign_out();
                    s.toast("Signed out");
                } else {
                    let id = s.tasks.screen_id();
                    return Action::Push(Box::new(SignInScreen::new(s, id)));
                }
            }
            Setting::Quality => {
                let heights: Vec<u32> = QUALITIES.iter().map(|(height, _)| *height).collect();
                data.max_height = cycle(&heights, data.max_height, direction);
            }
            Setting::Ads => data.ads = cycle(&[AdMode::Skip, AdMode::Show], data.ads, direction),
            Setting::LiveStart => data.live_start = cycle(&[LiveStart::Ask, LiveStart::Live, LiveStart::Beginning], data.live_start, direction),
            Setting::Resume => data.resume = cycle(&[ResumeMode::Ask, ResumeMode::Always, ResumeMode::Never], data.resume, direction),
            Setting::Skip => data.skip_seconds = cycle(&[5, 10, 15, 30], data.skip_seconds, direction),
            Setting::LowLatency => data.low_latency = !data.low_latency,
            Setting::Chat => data.chat = cycle(&[ChatMode::Overlay, ChatMode::Off, ChatMode::Side], data.chat, direction),
            Setting::ChatSize => data.chat_size = cycle(&[0.85, 1.0, 1.15, 1.3], data.chat_size, direction),
            Setting::Stats => data.show_stats = !data.show_stats,
            Setting::RemoteControl => {
                data.remote_control = !data.remote_control;
                s.toast("Takes effect the next time the app starts");
            }
            Setting::ClearWatched => {
                if direction == 0 {
                    return Action::None;
                }
                s.store.data.watched.clear();
                s.generation += 1;
                s.toast("Continue watching cleared");
            }
            Setting::ClearSearches => {
                if direction == 0 {
                    return Action::None;
                }
                s.store.data.searches.clear();
                s.toast("Recent searches cleared");
            }
            Setting::About => {}
        }
        s.store.save();
        Action::None
    }
}

impl Screen for SettingsScreen {
    fn id(&self) -> u64 {
        self.id
    }

    fn key(&mut self, s: &mut Shared, key: Key, _repeat: bool) -> Action {
        match key {
            Key::Up if self.focus == 0 => return Action::FocusNav,
            Key::Up => self.focus -= 1,
            Key::Down if self.focus + 1 < SETTINGS.len() => self.focus += 1,
            Key::Ok | Key::Right => return self.activate(s, 1),
            Key::Left => {
                // Left only steps values back; it doesn't press buttons.
                if !matches!(SETTINGS[self.focus], Setting::Account | Setting::ClearWatched | Setting::ClearSearches) {
                    return self.activate(s, -1);
                }
            }
            Key::Back => return Action::Pop,
            _ => {}
        }
        Action::None
    }

    fn pointer(&mut self, _s: &mut Shared, x: f32, y: f32) {
        if let Some((index, _)) = self.hits.iter().find(|(_, rect)| rect.contains(x, y)) {
            self.focus = *index;
        }
    }

    fn click(&mut self, s: &mut Shared, x: f32, y: f32) -> Action {
        if let Some((index, _)) = self.hits.iter().find(|(_, rect)| rect.contains(x, y)).copied() {
            self.focus = index;
            return self.activate(s, 1);
        }
        Action::None
    }

    fn wheel(&mut self, s: &mut Shared, amount: f32) -> Action {
        self.key(s, wheel_key(amount), false)
    }

    fn draw(&mut self, s: &mut Shared, focused: bool) {
        const ITEM_H: f32 = 84.0;
        let top = NAV_HEIGHT + 20.0;
        let visible = 1080.0 - top - 30.0;
        let target = ((self.focus as f32 + 0.5) * ITEM_H - visible / 2.0).clamp(0.0, (SETTINGS.len() as f32 * ITEM_H - visible).max(0.0));
        if approach(&mut self.scroll, target, s.dt, 14.0) {
            s.animating = true;
        }
        self.hits.clear();
        let list_w = 1040.0;
        s.r.push_clip(Rect::new(0.0, top, 1920.0, visible + 20.0));
        for (index, setting) in SETTINGS.iter().enumerate() {
            let rect = Rect::new(MARGIN, top + index as f32 * ITEM_H - self.scroll, list_w, ITEM_H - 10.0);
            if rect.bottom() < top || rect.y > 1080.0 {
                continue;
            }
            let on = focused && index == self.focus;
            s.r.rect(rect, 14.0, if on { Color::WHITE } else { SURFACE });
            let (label, value, _) = Self::describe(s, *setting);
            s.r.text(label, rect.x + 28.0, rect.y + 20.0, 28.0, Weight::Bold, if on { Color::BLACK } else { TEXT }, 520.0);
            s.r.text_right(&value, rect.right() - 28.0, rect.y + 22.0, 26.0, Weight::Regular, if on { Color::hex(0x5c16c5) } else { TEXT_DIM }, 440.0);
            self.hits.push((index, rect));
        }
        s.r.pop_clip();
        // The focused setting, explained.
        let (label, _, help) = Self::describe(s, SETTINGS[self.focus]);
        let x = MARGIN + list_w + 60.0;
        let width = 1920.0 - MARGIN - x;
        s.r.text(label, x, top + 10.0, 34.0, Weight::Bold, TEXT, width);
        s.r.paragraph(help, x, top + 66.0, 25.0, Weight::Regular, TEXT_DIM, width, 8, 37.0);
        if matches!(SETTINGS[self.focus], Setting::RemoteControl) {
            if let Some(address) = crate::remote::address() {
                s.r.text(&format!("http://{address}/status"), x, top + 230.0, 25.0, Weight::Bold, ACCENT_LIGHT, width);
            }
        }
    }
}

// ---------------------------------------------------------------- Sign in

const SIGN_IN_CODE: u32 = 1;
const SIGN_IN_POLL: u32 = 2;
const SIGN_IN_ACCOUNT: u32 = 3;

enum SignInState {
    /// No client ID yet: it's typed in here.
    NeedClientId,
    Starting,
    Code { code: auth::DeviceCode, started: f64, last_poll: f64, polling: bool },
    Finishing,
    Failed(String),
}

pub struct SignInScreen {
    id: u64,
    state: SignInState,
    keyboard: Keyboard,
    tokens: Option<auth::Tokens>,
    finished: bool,
}

impl SignInScreen {
    pub fn new(s: &mut Shared, id: u64) -> SignInScreen {
        let mut screen = SignInScreen { id, state: SignInState::NeedClientId, keyboard: Keyboard::new(s.store.data.client_id.trim(), "Continue"), tokens: None, finished: false };
        if s.client_id().is_some() {
            screen.start(s);
        }
        screen
    }

    fn start(&mut self, s: &mut Shared) {
        let Some(client_id) = s.client_id() else {
            self.state = SignInState::NeedClientId;
            return;
        };
        self.state = SignInState::Starting;
        s.tasks.spawn(self.id, SIGN_IN_CODE, move || auth::start(&client_id));
    }

    fn submit_client_id(&mut self, s: &mut Shared) {
        let id = self.keyboard.text.trim().to_lowercase();
        if !auth::plausible_client_id(&id) {
            s.toast(format!("A client ID has 30 letters and digits; this has {}", id.len()));
            return;
        }
        s.store.data.client_id = id;
        s.store.save();
        self.start(s);
    }
}

impl Screen for SignInScreen {
    fn id(&self) -> u64 {
        self.id
    }

    fn key(&mut self, s: &mut Shared, key: Key, _repeat: bool) -> Action {
        if key == Key::Back {
            return Action::Pop;
        }
        match &self.state {
            SignInState::NeedClientId => match self.keyboard.key(key) {
                KeyboardEvent::Done => self.submit_client_id(s),
                KeyboardEvent::Changed => s.animating = true,
                _ => {}
            },
            SignInState::Failed(_) if key == Key::Ok => {
                // A wrong client ID is the usual reason: let it be corrected.
                self.state = SignInState::NeedClientId;
                self.keyboard.text = s.store.data.client_id.clone();
            }
            _ => {}
        }
        Action::None
    }

    fn text(&mut self, _s: &mut Shared, text: &str) {
        if matches!(self.state, SignInState::NeedClientId) {
            self.keyboard.typed(&text.to_lowercase());
        }
    }

    fn text_field(&self) -> Option<String> {
        matches!(self.state, SignInState::NeedClientId).then(|| self.keyboard.text.clone())
    }

    fn set_text(&mut self, s: &mut Shared, text: &str) {
        if matches!(self.state, SignInState::NeedClientId) {
            self.keyboard.text = text.trim().to_lowercase();
            s.animating = true;
        }
    }

    fn submit_text(&mut self, s: &mut Shared) {
        if matches!(self.state, SignInState::NeedClientId) {
            self.submit_client_id(s);
        }
    }

    fn click(&mut self, s: &mut Shared, x: f32, y: f32) -> Action {
        if matches!(self.state, SignInState::NeedClientId) {
            if let KeyboardEvent::Done = self.keyboard.click(x, y) {
                self.submit_client_id(s);
            }
        }
        Action::None
    }

    fn pointer(&mut self, _s: &mut Shared, x: f32, y: f32) {
        self.keyboard.pointer(x, y);
    }

    fn update(&mut self, s: &mut Shared) -> Action {
        if self.finished {
            return Action::Pop;
        }
        let client_id = s.client_id();
        if let SignInState::Code { code, started, last_poll, polling } = &mut self.state {
            if s.now - *started > code.expires_in as f64 {
                self.state = SignInState::Failed("The code expired. Press OK to try again.".into());
            } else if !*polling && s.now - *last_poll > code.interval as f64 + 0.5 {
                *polling = true;
                *last_poll = s.now;
                let (code, client_id) = (code.clone(), client_id.unwrap_or_default());
                s.tasks.spawn(self.id, SIGN_IN_POLL, move || auth::poll(&client_id, &code));
            }
            s.animating = true;
        }
        Action::None
    }

    fn done(&mut self, s: &mut Shared, tag: u32, value: Box<dyn Any + Send>) {
        match tag {
            SIGN_IN_CODE => match take::<Result<auth::DeviceCode, String>>(value) {
                Some(Ok(code)) => self.state = SignInState::Code { code, started: s.now, last_poll: s.now, polling: false },
                Some(Err(error)) => self.state = SignInState::Failed(format!("{error}. Press OK to check the client ID.")),
                None => {}
            },
            SIGN_IN_POLL => {
                let Some(result) = take::<auth::Poll>(value) else { return };
                match result {
                    auth::Poll::Pending => {
                        if let SignInState::Code { polling, .. } = &mut self.state {
                            *polling = false;
                        }
                    }
                    auth::Poll::Done(tokens) => {
                        self.state = SignInState::Finishing;
                        if let Some(client_id) = s.client_id() {
                            api::set_session(Some((client_id, tokens.access.clone())));
                        }
                        self.tokens = Some(tokens);
                        s.tasks.spawn(self.id, SIGN_IN_ACCOUNT, api::current_user);
                    }
                    auth::Poll::Failed(error) => self.state = SignInState::Failed(format!("{error}. Press OK to try again.")),
                }
            }
            SIGN_IN_ACCOUNT => match (take::<api::Result<api::Account>>(value), self.tokens.take()) {
                (Some(Ok(account)), Some(tokens)) => {
                    s.store.data.sign_in = Some(SignIn { access: tokens.access, refresh: tokens.refresh, user_id: account.id.clone(), login: account.login.clone(), name: account.name.clone(), avatar: account.avatar.clone() });
                    s.store.save();
                    s.toast(format!("Signed in as {}", account.name));
                    s.account = Some(account);
                    s.generation += 1;
                    s.wants_followed_refresh();
                    self.finished = true;
                }
                (Some(Err(error)), _) => {
                    api::set_session(None);
                    self.state = SignInState::Failed(error);
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn draw(&mut self, s: &mut Shared, _focused: bool) {
        s.r.text("Sign in to Twitch", MARGIN, 70.0, 54.0, Weight::Bold, TEXT, 1200.0);
        match &self.state {
            SignInState::NeedClientId => {
                let intro = "Twitch gives sign-ins to registered apps, so this one needs a Client ID of your own. It's free and takes two minutes, once:";
                s.r.paragraph(intro, MARGIN, 160.0, 27.0, Weight::Regular, TEXT_DIM, 820.0, 4, 40.0);
                let steps = [
                    "1.  On a computer, open dev.twitch.tv/console/apps and choose Register Your Application.",
                    "2.  Any name; OAuth Redirect URL http://localhost; Category “Application Integration”; Client Type “Public”.",
                    "3.  Open the new application and copy its Client ID.",
                    "4.  Type it here (Shepherd's keyboard works) — or run tools/set-client-id.sh with it on the Mac.",
                ];
                let mut y = 330.0;
                for step in steps {
                    y += s.r.paragraph(step, MARGIN, y, 25.0, Weight::Regular, TEXT, 820.0, 3, 37.0) + 14.0;
                }
                let x = 1920.0 - MARGIN - Keyboard::width();
                let field = Rect::new(x, 170.0, Keyboard::width(), 72.0);
                s.r.rect(field, 14.0, SURFACE);
                s.r.stroke(field, 14.0, 3.0, ACCENT);
                let text = self.keyboard.text.clone();
                if text.is_empty() {
                    s.r.text("Client ID", field.x + 24.0, field.y + 19.0, 28.0, Weight::Regular, TEXT_FAINT, field.w - 48.0);
                } else {
                    s.r.text(&text, field.x + 24.0, field.y + 19.0, 27.0, Weight::Bold, TEXT, field.w - 120.0);
                }
                let count = format!("{}/30", self.keyboard.text.trim().len());
                s.r.text_right(&count, field.right() - 20.0, field.y + 22.0, 23.0, Weight::Regular, TEXT_FAINT, 100.0);
                self.keyboard.draw(s, x, 270.0, true);
            }
            SignInState::Starting => {
                s.r.text("Asking Twitch for a code…", MARGIN, 190.0, 30.0, Weight::Regular, TEXT_DIM, 1200.0);
                s.animating = true;
            }
            SignInState::Code { code, started, .. } => {
                s.r.text("On your phone or computer, open", MARGIN, 190.0, 30.0, Weight::Regular, TEXT_DIM, 1000.0);
                s.r.text("twitch.tv/activate", MARGIN, 240.0, 60.0, Weight::Bold, ACCENT_LIGHT, 1000.0);
                s.r.text("and enter this code:", MARGIN, 350.0, 30.0, Weight::Regular, TEXT_DIM, 1000.0);
                let mut x = MARGIN;
                for character in code.user_code.chars() {
                    let tile = Rect::new(x, 410.0, 92.0, 120.0);
                    s.r.rect(tile, 14.0, SURFACE);
                    let text = character.to_string();
                    s.r.text_centered(&text, tile.x + 46.0, tile.y + 22.0, 64.0, Weight::Bold, TEXT, 92.0);
                    x += 104.0;
                }
                let left = (code.expires_in as f64 - (s.now - started)).max(0.0);
                let waiting = format!("Waiting for you to enter it… the code is good for another {}.", clock(left));
                s.r.text(&waiting, MARGIN, 580.0, 25.0, Weight::Regular, TEXT_FAINT, 1000.0);
                s.r.text("Or scan this with your phone's camera:", 1250.0, 190.0, 26.0, Weight::Regular, TEXT_DIM, 600.0);
                let link = format!("{}?device-code={}", code.verification_uri, code.user_code);
                draw_qr(s, &link, Rect::new(1250.0, 250.0, 420.0, 420.0));
            }
            SignInState::Finishing => {
                s.r.text("Signed in. Loading your account…", MARGIN, 190.0, 30.0, Weight::Regular, TEXT_DIM, 1200.0);
                s.animating = true;
            }
            SignInState::Failed(error) => {
                s.r.text("That didn't work", MARGIN, 190.0, 34.0, Weight::Bold, TEXT, 1200.0);
                let error = error.clone();
                s.r.paragraph(&error, MARGIN, 250.0, 27.0, Weight::Regular, TEXT_DIM, 1200.0, 5, 40.0);
            }
        }
        s.r.text("Back: cancel", MARGIN, 1010.0, 22.0, Weight::Regular, TEXT_FAINT, 600.0);
    }
}

fn draw_qr(s: &mut Shared, text: &str, rect: Rect) {
    let Ok(code) = qrcode::QrCode::new(text.as_bytes()) else { return };
    let modules = code.width();
    let colors = code.to_colors();
    s.r.rect(rect, 16.0, Color::WHITE);
    let quiet = 22.0;
    let size = (rect.w - 2.0 * quiet) / modules as f32;
    for y in 0..modules {
        let mut x = 0;
        while x < modules {
            if colors[y * modules + x] == qrcode::Color::Dark {
                // Runs of dark modules become one rectangle.
                let start = x;
                while x < modules && colors[y * modules + x] == qrcode::Color::Dark {
                    x += 1;
                }
                s.r.rect(Rect::new(rect.x + quiet + start as f32 * size, rect.y + quiet + y as f32 * size, (x - start) as f32 * size + 0.5, size + 0.5), 0.0, Color::BLACK);
            } else {
                x += 1;
            }
        }
    }
}
