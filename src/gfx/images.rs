//! Pictures from the network: downloaded and decoded on worker threads,
//! uploaded to the GPU a few per frame, kept within a memory budget.

use super::render::{Renderer, Texture};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

struct Decoded {
    url: String,
    width: u32,
    height: u32,
    /// Premultiplied RGBA; empty when the picture couldn't be had.
    pixels: Vec<u8>,
}

enum State {
    Loading,
    Failed(Instant),
    Ready { texture: Texture, bytes: usize, used: u64, since: Instant },
}

struct Queue {
    jobs: Mutex<VecDeque<(String, u32)>>,
    wake: Condvar,
}

pub struct Images {
    entries: HashMap<String, State>,
    queue: Arc<Queue>,
    results: Receiver<Decoded>,
    frame: u64,
    bytes: usize,
    /// Something arrived since the last look: worth another frame.
    pub changed: bool,
}

const WORKERS: usize = 3;
const BUDGET_BYTES: usize = 56 * 1024 * 1024;
const UPLOADS_PER_FRAME: usize = 3;

fn decode(url: &str, max_side: u32) -> Option<(u32, u32, Vec<u8>)> {
    let bytes = crate::net::get_bytes(url).ok()?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(48 * 1024 * 1024);
    reader.limits(limits);
    let mut picture = reader.decode().ok()?;
    if picture.width().max(picture.height()) > max_side {
        picture = picture.thumbnail(max_side, max_side);
    }
    let mut rgba = picture.into_rgba8();
    let (width, height) = rgba.dimensions();
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = pixel[3] as u32;
        if alpha < 255 {
            pixel[0] = (pixel[0] as u32 * alpha / 255) as u8;
            pixel[1] = (pixel[1] as u32 * alpha / 255) as u8;
            pixel[2] = (pixel[2] as u32 * alpha / 255) as u8;
        }
    }
    Some((width, height, rgba.into_raw()))
}

fn worker(queue: Arc<Queue>, results: Sender<Decoded>) {
    loop {
        let (url, max_side) = {
            let mut jobs = queue.jobs.lock().unwrap();
            loop {
                // Newest first: what just came on screen matters most.
                if let Some(job) = jobs.pop_back() {
                    break job;
                }
                jobs = queue.wake.wait(jobs).unwrap();
            }
        };
        let decoded = std::panic::catch_unwind(|| decode(&url, max_side)).ok().flatten();
        let (width, height, pixels) = decoded.unwrap_or((0, 0, Vec::new()));
        if results.send(Decoded { url, width, height, pixels }).is_err() {
            return;
        }
    }
}

impl Images {
    pub fn new() -> Images {
        let queue = Arc::new(Queue { jobs: Mutex::new(VecDeque::new()), wake: Condvar::new() });
        let (sender, results) = channel();
        for index in 0..WORKERS {
            let (queue, sender) = (queue.clone(), sender.clone());
            let _ = std::thread::Builder::new().name(format!("image-{index}")).spawn(move || worker(queue, sender));
        }
        Images { entries: HashMap::new(), queue, results, frame: 0, bytes: 0, changed: false }
    }

    /// The picture at `url` if it's on the GPU, and how long it has been
    /// (for fading in); starts fetching it otherwise.
    pub fn get(&mut self, url: &str) -> Option<(Texture, f32)> {
        self.get_sized(url, 1024)
    }

    pub fn get_sized(&mut self, url: &str, max_side: u32) -> Option<(Texture, f32)> {
        if url.is_empty() {
            return None;
        }
        match self.entries.get_mut(url) {
            Some(State::Ready { texture, used, since, .. }) => {
                *used = self.frame;
                return Some((*texture, since.elapsed().as_secs_f32()));
            }
            Some(State::Loading) => return None,
            Some(State::Failed(at)) if at.elapsed().as_secs() < 30 => return None,
            _ => {}
        }
        self.entries.insert(url.to_string(), State::Loading);
        let mut jobs = self.queue.jobs.lock().unwrap();
        jobs.push_back((url.to_string(), max_side));
        // Scrolled past long ago: forget the oldest requests.
        while jobs.len() > 160 {
            if let Some((dropped, _)) = jobs.pop_front() {
                self.entries.remove(&dropped);
            }
        }
        self.queue.wake.notify_one();
        None
    }

    /// Whether a fade-in is still running (the caller keeps drawing).
    pub fn fade(elapsed: f32) -> f32 {
        (elapsed / 0.18).clamp(0.0, 1.0)
    }

    /// Once per frame: uploads what the workers finished and frees what
    /// hasn't been shown for longest when over budget.
    pub fn tick(&mut self, renderer: &mut Renderer) {
        self.frame += 1;
        for _ in 0..UPLOADS_PER_FRAME {
            let Ok(decoded) = self.results.try_recv() else { break };
            self.changed = true;
            if decoded.pixels.is_empty() {
                self.entries.insert(decoded.url, State::Failed(Instant::now()));
                continue;
            }
            let texture = renderer.upload(decoded.width, decoded.height, &decoded.pixels);
            self.bytes += decoded.pixels.len();
            self.entries.insert(decoded.url, State::Ready { texture, bytes: decoded.pixels.len(), used: self.frame, since: Instant::now() });
        }
        if self.bytes > BUDGET_BYTES {
            let mut ready: Vec<(String, u64, usize)> = self
                .entries
                .iter()
                .filter_map(|(url, state)| match state {
                    State::Ready { used, bytes, .. } => Some((url.clone(), *used, *bytes)),
                    _ => None,
                })
                .collect();
            ready.sort_by_key(|(_, used, _)| *used);
            for (url, used, bytes) in ready {
                if self.bytes <= BUDGET_BYTES * 3 / 4 || used + 2 >= self.frame {
                    break;
                }
                if let Some(State::Ready { texture, .. }) = self.entries.remove(&url) {
                    renderer.delete(texture);
                    self.bytes -= bytes;
                }
            }
        }
    }

    /// Drops a picture so it's fetched afresh (live previews go stale).
    pub fn forget(&mut self, renderer: &mut Renderer, url: &str) {
        if let Some(State::Ready { texture, bytes, .. }) = self.entries.get(url) {
            let (texture, bytes) = (*texture, *bytes);
            renderer.delete(texture);
            self.bytes -= bytes;
            self.entries.remove(url);
        }
    }

    pub fn pending(&self) -> bool {
        self.entries.values().any(|state| matches!(state, State::Loading))
    }
}
