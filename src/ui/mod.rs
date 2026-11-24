//! The app: a stack of screens under a navigation bar, the things they share
//! (renderer, pictures, the store, background work) and the frame loop's
//! entry points.

pub mod keyboard;
pub mod player;
pub mod rows;
pub mod screens;
pub mod theme;

use crate::gfx::{Color, Fonts, Images, Rect, Renderer, Weight};
use crate::platform::sdl::{Event, Key};
use crate::store::Store;
use crate::twitch::api;
use std::any::Any;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use theme::*;

/// The result of background work, addressed to the screen that asked.
pub struct Done {
    pub screen: u64,
    pub tag: u32,
    pub value: Box<dyn Any + Send>,
}

pub struct Tasks {
    sender: Sender<Done>,
    receiver: Receiver<Done>,
    next_screen: u64,
}

impl Tasks {
    fn new() -> Tasks {
        let (sender, receiver) = channel();
        Tasks { sender, receiver, next_screen: 1 }
    }

    /// Runs `work` on its own thread; its value comes back to `screen` with `tag`.
    pub fn spawn<T: Send + 'static>(&self, screen: u64, tag: u32, work: impl FnOnce() -> T + Send + 'static) {
        let sender = self.sender.clone();
        let _ = std::thread::Builder::new().name("task".into()).spawn(move || {
            let value = work();
            let _ = sender.send(Done { screen, tag, value: Box::new(value) });
        });
    }

    pub fn screen_id(&mut self) -> u64 {
        self.next_screen += 1;
        self.next_screen
    }
}

pub struct Shared {
    pub r: Renderer,
    pub images: Images,
    pub store: Store,
    /// Wall clock, seconds since 1970.
    pub now: f64,
    /// Seconds since the last frame.
    pub dt: f32,
    /// Set by anything that needs another frame right away.
    pub animating: bool,
    pub tasks: Tasks,
    pub account: Option<api::Account>,
    /// Favourite and followed channels that are live, by lowercase login.
    pub live: HashMap<String, api::Stream>,
    /// Logins the signed-in account follows.
    pub followed: Vec<String>,
    toast: Option<(String, f64)>,
    /// Bumped whenever favourites, follows or what's live changes.
    pub generation: u64,
    refresh_live: bool,
    refresh_followed: bool,
    /// Another app is in front: nothing may take the decoder.
    pub background: bool,
}

impl Shared {
    pub fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), self.now + 3.5));
        self.animating = true;
    }

    /// Ask again soon which of the person's channels are live.
    pub fn wants_live_refresh(&mut self) {
        self.refresh_live = true;
    }

    pub fn wants_followed_refresh(&mut self) {
        self.refresh_followed = true;
    }

    pub fn sign_out(&mut self) {
        self.store.data.sign_in = None;
        self.store.save();
        self.account = None;
        self.followed.clear();
        self.generation += 1;
        api::set_session(None);
        self.refresh_live = true;
    }

    /// The client ID to sign in with: the person's own, or one built in.
    pub fn client_id(&self) -> Option<String> {
        let stored = self.store.data.client_id.trim();
        if !stored.is_empty() {
            return Some(stored.to_string());
        }
        crate::twitch::auth::built_in_client_id().map(str::to_string)
    }

    /// Favourite and followed channel logins, favourites first, no repeats.
    pub fn my_channels(&self) -> Vec<String> {
        let mut logins: Vec<String> = self.store.data.channels.iter().map(|c| c.login.to_lowercase()).collect();
        for login in &self.followed {
            let login = login.to_lowercase();
            if !logins.contains(&login) {
                logins.push(login);
            }
        }
        logins
    }
}

/// What to play.
#[derive(Clone, Debug, PartialEq)]
pub enum PlayRequest {
    Live { login: String, from_start: bool },
    Video { id: String, start: Option<f64> },
    Clip { slug: String },
}

pub enum Action {
    None,
    Push(Box<dyn Screen>),
    /// Closes this screen and opens another in its place.
    Replace(Box<dyn Screen>),
    Pop,
    Play(PlayRequest),
    /// Focus leaves the screen upwards, into the navigation bar.
    FocusNav,
    Tab(Tab),
}

pub trait Screen {
    fn id(&self) -> u64;
    fn key(&mut self, s: &mut Shared, key: Key, repeat: bool) -> Action;
    fn key_up(&mut self, _s: &mut Shared, _key: Key) {}
    fn text(&mut self, _s: &mut Shared, _text: &str) {}
    /// What the screen's text field holds, when it has one that takes typing.
    fn text_field(&self) -> Option<String> {
        None
    }
    /// Replaces the field's contents (typing from a phone).
    fn set_text(&mut self, _s: &mut Shared, _text: &str) {}
    /// Enter on a phone's keyboard.
    fn submit_text(&mut self, _s: &mut Shared) {}
    fn pointer(&mut self, _s: &mut Shared, _x: f32, _y: f32) {}
    fn click(&mut self, _s: &mut Shared, _x: f32, _y: f32) -> Action {
        Action::None
    }
    fn wheel(&mut self, _s: &mut Shared, _amount: f32) -> Action {
        Action::None
    }
    fn done(&mut self, _s: &mut Shared, _tag: u32, _value: Box<dyn Any + Send>) {}
    /// Called every frame before drawing, also when nothing is drawn.
    fn update(&mut self, _s: &mut Shared) -> Action {
        Action::None
    }
    fn draw(&mut self, s: &mut Shared, focused: bool);
    /// Back on top after a screen above it closed.
    fn resumed(&mut self, _s: &mut Shared) {}
    /// The video plane is behind this screen: the frame is cleared see-through.
    fn see_through(&self) -> bool {
        false
    }
    fn as_player(&mut self) -> Option<&mut player::PlayerScreen> {
        None
    }
    /// The app is leaving the foreground or closing this screen.
    fn closing(&mut self, _s: &mut Shared) {}
    fn background(&mut self, _s: &mut Shared) {}
    fn foreground(&mut self, _s: &mut Shared) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Home,
    Following,
    Browse,
    Search,
    Settings,
}

const TABS: [(Tab, &str); 5] = [(Tab::Home, "Home"), (Tab::Following, "Following"), (Tab::Browse, "Browse"), (Tab::Search, "Search"), (Tab::Settings, "Settings")];

const TASK_LIVE: u32 = 1;
const TASK_ACCOUNT: u32 = 2;
const TASK_FOLLOWED: u32 = 3;

/// The screen on top, borrowed apart from `App::s`.
macro_rules! top {
    ($app:expr) => {
        if $app.stack.is_empty() {
            $app.tabs[$app.tab].as_mut().expect("the current tab has a screen")
        } else {
            $app.stack.last_mut().unwrap()
        }
    };
}

pub struct App {
    pub s: Shared,
    tabs: Vec<Option<Box<dyn Screen>>>,
    tab: usize,
    stack: Vec<Box<dyn Screen>>,
    nav_focus: bool,
    nav_hits: Vec<(usize, Rect)>,
    exit_armed_until: f64,
    last_live_refresh: f64,
    pub quit: bool,
    last_frame: std::time::Instant,
    /// Something happened that needs a frame drawn.
    dirty: bool,
    pointer_at: Option<(f32, f32)>,
}

impl App {
    pub fn new(width: i32, height: i32, resources: &std::path::Path) -> App {
        let fonts = Fonts::load(&resources.join("fonts"));
        let store = Store::load();
        let s = Shared {
            r: Renderer::new(width, height, fonts),
            images: Images::new(),
            store,
            now: crate::store::now(),
            dt: 0.0,
            animating: false,
            tasks: Tasks::new(),
            account: None,
            live: HashMap::new(),
            followed: Vec::new(),
            toast: None,
            generation: 0,
            refresh_live: false,
            refresh_followed: false,
            background: false,
        };
        let mut app = App {
            s,
            tabs: (0..TABS.len()).map(|_| None).collect(),
            tab: 0,
            stack: Vec::new(),
            nav_focus: false,
            nav_hits: Vec::new(),
            exit_armed_until: 0.0,
            last_live_refresh: 0.0,
            quit: false,
            last_frame: std::time::Instant::now(),
            dirty: true,
            pointer_at: None,
        };
        app.restore_sign_in();
        app.refresh_live();
        app.ensure_tab();
        app
    }

    /// Takes up a saved sign-in: used at once, checked (and renewed) in the background.
    fn restore_sign_in(&mut self) {
        let (Some(sign_in), Some(client_id)) = (self.s.store.data.sign_in.clone(), self.s.client_id()) else { return };
        api::set_session(Some((client_id.clone(), sign_in.access.clone())));
        self.s.account = Some(api::Account { id: sign_in.user_id.clone(), login: sign_in.login.clone(), name: sign_in.name.clone(), avatar: sign_in.avatar.clone() });
        self.s.tasks.spawn(0, TASK_ACCOUNT, move || -> Result<Option<crate::twitch::auth::Tokens>, String> {
            match crate::twitch::auth::validate(&sign_in.access) {
                Some(false) => crate::twitch::auth::refresh(&client_id, &sign_in.refresh).map(Some),
                _ => Ok(None),
            }
        });
        self.refresh_followed();
    }

    pub fn refresh_followed(&mut self) {
        let Some(account) = self.s.account.clone() else { return };
        self.s.tasks.spawn(0, TASK_FOLLOWED, move || api::followed_logins(&account.id));
    }

    /// Asks which favourite and followed channels are live.
    pub fn refresh_live(&mut self) {
        self.last_live_refresh = self.s.now;
        let logins = self.s.my_channels();
        if logins.is_empty() {
            if !self.s.live.is_empty() {
                self.s.live.clear();
                self.s.generation += 1;
            }
            return;
        }
        self.s.tasks.spawn(0, TASK_LIVE, move || api::channels(&logins));
    }

    fn ensure_tab(&mut self) {
        if self.tabs[self.tab].is_none() {
            let id = self.s.tasks.screen_id();
            let screen: Box<dyn Screen> = match TABS[self.tab].0 {
                Tab::Home => Box::new(screens::Home::new(&mut self.s, id)),
                Tab::Following => Box::new(screens::Following::new(&mut self.s, id)),
                Tab::Browse => Box::new(screens::Browse::new(&mut self.s, id)),
                Tab::Search => Box::new(screens::Search::new(&mut self.s, id)),
                Tab::Settings => Box::new(screens::SettingsScreen::new(&mut self.s, id)),
            };
            self.tabs[self.tab] = Some(screen);
        } else if let Some(screen) = self.tabs[self.tab].as_mut() {
            screen.resumed(&mut self.s);
        }
    }

    pub fn player(&mut self) -> Option<&mut player::PlayerScreen> {
        self.stack.last_mut().and_then(|screen| screen.as_player())
    }

    /// The text field on screen, for typing from the network.
    pub fn text_field(&mut self) -> Option<String> {
        top!(self).text_field()
    }

    pub fn set_text(&mut self, text: &str) {
        self.dirty = true;
        self.nav_focus = false;
        top!(self).set_text(&mut self.s, text);
    }

    pub fn submit_text(&mut self) {
        self.dirty = true;
        top!(self).submit_text(&mut self.s);
    }

    /// A command from the network for what's playing. False when nothing is.
    pub fn remote_command(&mut self, command: player::RemoteCommand) -> bool {
        self.dirty = true;
        match self.stack.last_mut().and_then(|screen| screen.as_player()) {
            Some(player) => player.remote(&mut self.s, command),
            None => false,
        }
    }

    pub fn shared(&mut self) -> &mut Shared {
        &mut self.s
    }

    fn select_tab(&mut self, index: usize) {
        if index == self.tab {
            return;
        }
        self.tab = index;
        self.ensure_tab();
    }

    pub fn play(&mut self, request: PlayRequest) {
        // One player at a time: a new request replaces what's playing.
        if self.player().is_some() {
            self.pop();
        }
        let id = self.s.tasks.screen_id();
        let screen = player::PlayerScreen::new(&mut self.s, id, request);
        self.stack.push(Box::new(screen));
        self.dirty = true;
    }

    fn pop(&mut self) {
        if let Some(mut screen) = self.stack.pop() {
            screen.closing(&mut self.s);
        }
        top!(self).resumed(&mut self.s);
        self.dirty = true;
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::None => {}
            Action::Push(screen) => {
                self.stack.push(screen);
                self.nav_focus = false;
            }
            Action::Replace(screen) => {
                if let Some(mut closing) = self.stack.pop() {
                    closing.closing(&mut self.s);
                }
                self.stack.push(screen);
                self.nav_focus = false;
            }
            Action::Pop => {
                if self.stack.is_empty() {
                    self.back_at_root();
                } else {
                    self.pop();
                }
            }
            Action::Play(request) => self.play(request),
            Action::FocusNav => {
                if self.stack.is_empty() {
                    self.nav_focus = true;
                }
            }
            Action::Tab(tab) => {
                while !self.stack.is_empty() {
                    self.pop();
                }
                if let Some(index) = TABS.iter().position(|(t, _)| *t == tab) {
                    self.select_tab(index);
                }
                self.nav_focus = false;
            }
        }
    }

    fn back_at_root(&mut self) {
        if !self.nav_focus && self.tab != 0 {
            self.nav_focus = true;
        } else if self.tab != 0 {
            self.select_tab(0);
            self.nav_focus = false;
        } else if self.s.now < self.exit_armed_until {
            self.quit = true;
        } else {
            self.exit_armed_until = self.s.now + 3.0;
            self.s.toast("Press Back again to leave");
        }
    }

    fn nav_key(&mut self, key: Key) {
        match key {
            Key::Left if self.tab > 0 => self.select_tab(self.tab - 1),
            Key::Right if self.tab + 1 < TABS.len() => self.select_tab(self.tab + 1),
            Key::Down | Key::Ok => self.nav_focus = false,
            Key::Back => self.back_at_root(),
            _ => {}
        }
    }

    pub fn event(&mut self, event: Event) {
        self.dirty = true;
        self.s.now = crate::store::now();
        match event {
            Event::Quit => self.quit = true,
            Event::Key { key: Key::Exit, .. } => self.quit = true,
            Event::Key { key, repeat } => {
                #[cfg(target_arch = "arm")]
                crate::platform::webos::cursor_visible(false);
                self.pointer_at = None;
                if self.nav_focus && self.stack.is_empty() {
                    self.nav_key(key);
                } else {
                    let action = top!(self).key(&mut self.s, key, repeat);
                    self.apply(action);
                }
            }
            Event::KeyUp(key) => top!(self).key_up(&mut self.s, key),
            Event::Text(text) => top!(self).text(&mut self.s, &text),
            Event::Pointer { x, y } => {
                self.pointer_at = Some((x, y));
                if self.stack.is_empty() {
                    if let Some((index, _)) = self.nav_hits.iter().find(|(_, rect)| rect.contains(x, y)) {
                        let _ = index;
                        self.nav_focus = true;
                    } else if y > NAV_HEIGHT {
                        self.nav_focus = false;
                    }
                }
                top!(self).pointer(&mut self.s, x, y);
            }
            Event::Click { x, y } => {
                if self.stack.is_empty() {
                    if let Some((index, _)) = self.nav_hits.iter().find(|(_, rect)| rect.contains(x, y)).copied() {
                        self.select_tab(index);
                        self.nav_focus = false;
                        return;
                    }
                    self.nav_focus = false;
                }
                let action = top!(self).click(&mut self.s, x, y);
                self.apply(action);
            }
            Event::Wheel(amount) => {
                let action = top!(self).wheel(&mut self.s, amount);
                self.apply(action);
            }
            Event::Background => {
                self.s.background = true;
                for screen in self.stack.iter_mut() {
                    screen.background(&mut self.s);
                }
                self.s.store.save();
            }
            Event::Foreground => {
                self.s.background = false;
                for screen in self.stack.iter_mut() {
                    screen.foreground(&mut self.s);
                }
                self.refresh_live();
            }
        }
    }

    fn app_done(&mut self, tag: u32, value: Box<dyn Any + Send>) {
        match tag {
            TASK_LIVE => {
                if let Ok(Ok(channels)) = value.downcast::<api::Result<Vec<api::Channel>>>().map(|b| *b) {
                    self.s.live = channels.into_iter().filter_map(|c| c.stream.map(|stream| (c.login.to_lowercase(), stream))).collect();
                    self.s.generation += 1;
                }
            }
            TASK_ACCOUNT => {
                if let Ok(result) = value.downcast::<Result<Option<crate::twitch::auth::Tokens>, String>>() {
                    match *result {
                        Ok(Some(tokens)) => {
                            let client_id = self.s.client_id();
                            if let (Some(sign_in), Some(client_id)) = (self.s.store.data.sign_in.as_mut(), client_id) {
                                sign_in.access = tokens.access.clone();
                                sign_in.refresh = tokens.refresh;
                                api::set_session(Some((client_id, tokens.access)));
                                self.s.store.save();
                                self.refresh_followed();
                            }
                        }
                        Ok(None) => {}
                        Err(error) => {
                            log!("sign-in lost: {error}");
                            self.sign_out();
                            self.s.toast("Signed out: Twitch no longer accepts the sign-in");
                        }
                    }
                }
            }
            TASK_FOLLOWED => {
                if let Ok(Ok(logins)) = value.downcast::<api::Result<Vec<String>>>().map(|b| *b) {
                    self.s.followed = logins;
                    self.s.generation += 1;
                    self.refresh_live();
                }
            }
            _ => {}
        }
    }

    pub fn sign_out(&mut self) {
        self.s.sign_out();
    }

    /// Once per loop turn: background results, timers. Returns whether a
    /// frame should be drawn.
    pub fn update(&mut self) -> bool {
        self.s.now = crate::store::now();
        while let Ok(done) = self.s.tasks.receiver.try_recv() {
            self.dirty = true;
            if done.screen == 0 {
                self.app_done(done.tag, done.value);
                continue;
            }
            let target = self.stack.iter_mut().chain(self.tabs.iter_mut().flatten()).find(|screen| screen.id() == done.screen);
            if let Some(screen) = target {
                screen.done(&mut self.s, done.tag, done.value);
            }
        }
        if self.s.now - self.last_live_refresh > 90.0 && self.player().is_none() {
            self.refresh_live();
        }
        if std::mem::take(&mut self.s.refresh_followed) {
            self.refresh_followed();
        }
        if std::mem::take(&mut self.s.refresh_live) {
            self.refresh_live();
        }
        let action = top!(self).update(&mut self.s);
        if !matches!(action, Action::None) {
            self.dirty = true;
        }
        self.apply(action);
        if self.s.images.changed {
            self.s.images.changed = false;
            self.dirty = true;
        }
        if let Some((_, until)) = &self.s.toast {
            if self.s.now > *until {
                self.s.toast = None;
                self.dirty = true;
            }
        }
        std::mem::take(&mut self.dirty) || self.s.animating
    }

    pub fn see_through(&mut self) -> bool {
        top!(self).see_through()
    }

    pub fn draw(&mut self) {
        let now = std::time::Instant::now();
        self.s.dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        self.s.animating = false;
        let see_through = top!(self).see_through();
        self.s.r.begin(if see_through { Color::CLEAR } else { BACKGROUND });
        self.s.images.tick(&mut self.s.r);
        let root = self.stack.is_empty();
        let nav_focus = self.nav_focus;
        top!(self).draw(&mut self.s, !(root && nav_focus));
        if root {
            self.draw_nav();
        }
        self.draw_toast();
        self.s.r.end();
        if self.s.r.fonts.reset || self.s.images.pending() && self.s.images.changed {
            self.s.animating = true;
        }
    }

    fn draw_nav(&mut self) {
        let s = &mut self.s;
        s.r.gradient(Rect::new(0.0, 0.0, 1920.0, NAV_HEIGHT), 0.0, BACKGROUND, BACKGROUND.alpha(0.96));
        // The mark: a purple tile with a play triangle's worth of text.
        s.r.rect(Rect::new(MARGIN, 30.0, 48.0, 48.0), 12.0, ACCENT);
        s.r.text("▶", MARGIN + 14.0, 37.0, 26.0, Weight::Bold, Color::WHITE, 40.0);
        let mut x = MARGIN + 84.0;
        self.nav_hits.clear();
        for (index, (_, label)) in TABS.iter().enumerate() {
            let selected = index == self.tab;
            let width = s.r.text_width(label, 30.0, Weight::Bold);
            let pill = Rect::new(x - 22.0, 26.0, width + 44.0, 56.0);
            if selected && self.nav_focus {
                s.r.rect(pill, 28.0, Color::WHITE);
            } else if selected {
                s.r.rect(Rect::new(x, 84.0, width, 4.0), 2.0, ACCENT);
            }
            let color = match (selected, self.nav_focus) {
                (true, true) => Color::BLACK,
                (true, false) => TEXT,
                _ => TEXT_DIM,
            };
            s.r.text(label, x, 36.0, 30.0, Weight::Bold, color, 400.0);
            self.nav_hits.push((index, pill));
            x += width + 58.0;
        }
        if let Some(account) = s.account.clone() {
            let width = s.r.text_width(&account.name, 24.0, Weight::Regular);
            let right = 1920.0 - MARGIN;
            s.r.rect(Rect::new(right - 48.0, 30.0, 48.0, 48.0), 24.0, SURFACE);
            if let Some((texture, _)) = s.images.get_sized(&account.avatar, 150) {
                s.r.image(texture, Rect::new(right - 48.0, 30.0, 48.0, 48.0), 24.0, 1.0);
            }
            s.r.text(&account.name, right - 62.0 - width, 39.0, 24.0, Weight::Regular, TEXT_DIM, 400.0);
        }
    }

    fn draw_toast(&mut self) {
        let s = &mut self.s;
        let Some((text, until)) = s.toast.clone() else { return };
        let fade = ((until - s.now) / 0.3).clamp(0.0, 1.0) as f32;
        let width = s.r.text_width(&text, 28.0, Weight::Bold) + 64.0;
        let rect = Rect::new((1920.0 - width) / 2.0, 960.0, width, 64.0);
        let before = s.r.set_opacity(fade);
        s.r.shadow(rect, 32.0, 24.0, Color::BLACK.alpha(0.6));
        s.r.rect(rect, 32.0, Color::hex(0x18181b));
        s.r.stroke(rect, 32.0, 2.0, Color::WHITE.alpha(0.16));
        s.r.text(&text, rect.x + 32.0, rect.y + 14.0, 28.0, Weight::Bold, TEXT, width);
        s.r.set_opacity(before);
        if fade < 1.0 {
            s.animating = true;
        }
    }

    /// Before the process ends: stop playback and save.
    pub fn shutdown(&mut self) {
        while let Some(mut screen) = self.stack.pop() {
            screen.closing(&mut self.s);
        }
        self.s.store.save();
    }
}
