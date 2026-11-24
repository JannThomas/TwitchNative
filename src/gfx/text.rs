//! Text: glyphs rasterised on demand into one coverage atlas, laid out left
//! to right with kerning. Characters a face lacks fall through a chain:
//! Inter, Noto Emoji, then the system's wide-coverage fonts (CJK and others).

use super::gl;
use ab_glyph::{Font, FontVec, GlyphId, PxScale, ScaleFont};
use std::collections::HashMap;
use std::ffi::c_void;
use std::hash::{Hash, Hasher};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Bold,
}

const ATLAS_W: usize = 2048;
const ATLAS_H: usize = 2048;

#[derive(Clone, Copy)]
struct Cached {
    uv: [f32; 4],
    /// Bitmap size and offset from the pen position on the baseline, in device pixels.
    w: f32,
    h: f32,
    left: f32,
    top: f32,
}

pub struct Placed {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub uv: [f32; 4],
}

pub struct Line {
    pub glyphs: Vec<Placed>,
    pub width: f32,
}

pub struct Fonts {
    faces: Vec<FontVec>,
    /// Device pixels per canvas unit.
    scale: f32,
    texture: u32,
    glyphs: HashMap<(u8, u16, u32), Option<Cached>>,
    lookup: HashMap<(char, Weight), (u8, GlyphId)>,
    widths: HashMap<u64, f32>,
    shelf_x: usize,
    shelf_y: usize,
    shelf_h: usize,
    /// The atlas was wiped this frame: what was laid out before is stale.
    pub reset: bool,
}

const REGULAR: u8 = 0;
const BOLD: u8 = 1;

impl Fonts {
    /// Loads the bundled faces from `dir` and whatever wide-coverage system
    /// fonts exist.
    pub fn load(dir: &Path) -> Fonts {
        let mut faces = Vec::new();
        let mut add = |path: &Path| match std::fs::read(path) {
            Ok(bytes) => match FontVec::try_from_vec_and_index(bytes, 0) {
                Ok(font) => faces.push(font),
                Err(error) => log!("font {}: {error}", path.display()),
            },
            Err(error) => log!("font {}: {error}", path.display()),
        };
        add(&dir.join("Inter-Regular.ttf"));
        add(&dir.join("Inter-Bold.ttf"));
        add(&dir.join("NotoEmoji-Regular.ttf"));
        for system in [
            "/usr/share/fonts/LG_Smart_UI-Regular.ttf",
            "/usr/share/fonts/DroidSansFallback.ttf",
            "/usr/share/fonts/LG_Smart_UI_AR_HE_TH-Regular.ttf",
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        ] {
            if Path::new(system).exists() {
                add(Path::new(system));
            }
        }
        Fonts {
            faces,
            scale: 1.0,
            texture: 0,
            glyphs: HashMap::new(),
            lookup: HashMap::new(),
            widths: HashMap::new(),
            shelf_x: 1,
            shelf_y: 1,
            shelf_h: 0,
            reset: false,
        }
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
    }

    pub fn begin_frame(&mut self) {
        self.reset = false;
        if self.widths.len() > 8192 {
            self.widths.clear();
        }
    }

    pub fn texture(&mut self) -> u32 {
        if self.texture == 0 {
            self.create_texture();
        }
        self.texture
    }

    fn create_texture(&mut self) {
        let format = if gl::ES { gl::ALPHA } else { gl::RED };
        let internal = if gl::ES { gl::ALPHA } else { gl::R8 };
        let empty = vec![0u8; ATLAS_W * ATLAS_H];
        unsafe {
            if self.texture == 0 {
                gl::glGenTextures(1, &mut self.texture);
            }
            gl::glBindTexture(gl::TEXTURE_2D, self.texture);
            gl::glTexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR);
            gl::glTexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::LINEAR);
            gl::glTexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE);
            gl::glTexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE);
            gl::glTexImage2D(gl::TEXTURE_2D, 0, internal as i32, ATLAS_W as i32, ATLAS_H as i32, 0, format, gl::UNSIGNED_BYTE, empty.as_ptr() as *const c_void);
        }
    }

    fn resolve(&mut self, character: char, weight: Weight) -> (u8, GlyphId) {
        if let Some(found) = self.lookup.get(&(character, weight)) {
            return *found;
        }
        let primary = if weight == Weight::Bold && self.faces.len() > 1 { BOLD } else { REGULAR };
        let mut found = (primary, GlyphId(0));
        let order = std::iter::once(primary).chain((0..self.faces.len() as u8).filter(|i| *i != REGULAR && *i != BOLD));
        for index in order {
            let Some(face) = self.faces.get(index as usize) else { continue };
            let id = face.glyph_id(character);
            if id.0 != 0 {
                found = (index, id);
                break;
            }
        }
        self.lookup.insert((character, weight), found);
        found
    }

    /// Em size in canvas units → the face's pixel scale on the device.
    fn px_scale(&self, face: u8, size: f32) -> PxScale {
        let font = &self.faces[face as usize];
        let em = font.units_per_em().unwrap_or(1000.0);
        PxScale::from(size * self.scale * font.height_unscaled() / em)
    }

    fn cached(&mut self, face: u8, glyph: GlyphId, size: f32) -> Option<Cached> {
        let key = (face, glyph.0, (size * self.scale * 4.0).round() as u32);
        if let Some(found) = self.glyphs.get(&key) {
            return *found;
        }
        let scale = self.px_scale(face, size);
        let outlined = self.faces[face as usize].outline_glyph(glyph.with_scale(scale));
        let entry = outlined.and_then(|outlined| {
            let bounds = outlined.px_bounds();
            let (w, h) = (bounds.width().ceil() as usize, bounds.height().ceil() as usize);
            if w == 0 || h == 0 || w > 512 || h > 512 {
                return None;
            }
            let mut bitmap = vec![0u8; w * h];
            outlined.draw(|x, y, coverage| {
                if let Some(pixel) = bitmap.get_mut(y as usize * w + x as usize) {
                    *pixel = (coverage.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                }
            });
            let (x, y) = self.allocate(w, h)?;
            let format = if gl::ES { gl::ALPHA } else { gl::RED };
            unsafe {
                gl::glBindTexture(gl::TEXTURE_2D, self.texture());
                gl::glTexSubImage2D(gl::TEXTURE_2D, 0, x as i32, y as i32, w as i32, h as i32, format, gl::UNSIGNED_BYTE, bitmap.as_ptr() as *const c_void);
            }
            Some(Cached {
                uv: [x as f32 / ATLAS_W as f32, y as f32 / ATLAS_H as f32, (x + w) as f32 / ATLAS_W as f32, (y + h) as f32 / ATLAS_H as f32],
                w: w as f32,
                h: h as f32,
                left: bounds.min.x,
                top: bounds.min.y,
            })
        });
        self.glyphs.insert(key, entry);
        entry
    }

    fn allocate(&mut self, w: usize, h: usize) -> Option<(usize, usize)> {
        if self.texture == 0 {
            self.create_texture();
        }
        if self.shelf_x + w + 1 > ATLAS_W {
            self.shelf_y += self.shelf_h + 1;
            self.shelf_x = 1;
            self.shelf_h = 0;
        }
        if self.shelf_y + h + 1 > ATLAS_H {
            // Full: start over. This frame's earlier text is redrawn next frame.
            self.glyphs.clear();
            self.create_texture();
            self.shelf_x = 1;
            self.shelf_y = 1;
            self.shelf_h = 0;
            self.reset = true;
        }
        let at = (self.shelf_x, self.shelf_y);
        self.shelf_x += w + 1;
        self.shelf_h = self.shelf_h.max(h);
        Some(at)
    }

    fn skipped(character: char) -> bool {
        matches!(character, '\u{fe0f}' | '\u{fe0e}' | '\u{200d}' | '\u{200b}' | '\u{2060}' | '\r') || (character.is_control() && character != '\n' && character != '\t')
    }

    /// Advances with kerning, in device pixels: (face, glyph, pen x).
    fn pens(&mut self, text: &str, size: f32, weight: Weight) -> (Vec<(u8, GlyphId, f32)>, f32) {
        let mut pens = Vec::with_capacity(text.len());
        let mut pen = 0.0f32;
        let mut previous: Option<(u8, GlyphId)> = None;
        for character in text.chars() {
            if Self::skipped(character) {
                continue;
            }
            let character = if character == '\n' || character == '\t' { ' ' } else { character };
            let (face, glyph) = self.resolve(character, weight);
            let scaled = self.faces[face as usize].as_scaled(self.px_scale(face, size));
            if let Some((last_face, last_glyph)) = previous {
                if last_face == face {
                    pen += scaled.kern(last_glyph, glyph);
                }
            }
            pens.push((face, glyph, pen));
            pen += scaled.h_advance(glyph);
            previous = Some((face, glyph));
        }
        (pens, pen)
    }

    /// Width in canvas units.
    pub fn measure(&mut self, text: &str, size: f32, weight: Weight) -> f32 {
        if self.faces.is_empty() {
            return 0.0;
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut hasher);
        ((size * 8.0) as u32).hash(&mut hasher);
        weight.hash(&mut hasher);
        let key = hasher.finish();
        if let Some(width) = self.widths.get(&key) {
            return *width;
        }
        let width = self.pens(text, size, weight).1 / self.scale;
        self.widths.insert(key, width);
        width
    }

    /// Glyph quads for one line whose line box starts at y = 0.
    pub fn layout(&mut self, text: &str, size: f32, weight: Weight, max_width: f32) -> Line {
        if self.faces.is_empty() {
            return Line { glyphs: Vec::new(), width: 0.0 };
        }
        let (mut pens, mut width) = self.pens(text, size, weight);
        let limit = max_width * self.scale;
        let mut ellipsis = None;
        if width > limit + 0.5 {
            let (dots, dots_width) = self.pens("…", size, weight);
            while let Some((_, _, pen)) = pens.last() {
                if *pen + dots_width <= limit {
                    break;
                }
                pens.pop();
            }
            // Not after a space.
            let scaled_width = |fonts: &Fonts, (face, glyph, pen): (u8, GlyphId, f32)| {
                pen + fonts.faces[face as usize].as_scaled(fonts.px_scale(face, size)).h_advance(glyph)
            };
            width = pens.last().map(|last| scaled_width(self, *last)).unwrap_or(0.0);
            if let Some((face, glyph, _)) = dots.first() {
                ellipsis = Some((*face, *glyph, width));
                width += dots_width;
            }
        }
        pens.extend(ellipsis);
        let baseline = {
            let primary = if weight == Weight::Bold && self.faces.len() > 1 { BOLD } else { REGULAR };
            let scaled = self.faces[primary as usize].as_scaled(self.px_scale(primary, size));
            // Centre the face's own line (ascent + descent) in a box 1.2 em tall.
            let box_height = size * self.scale * 1.2;
            ((box_height - (scaled.ascent() - scaled.descent())) / 2.0 + scaled.ascent()).round()
        };
        let mut glyphs = Vec::with_capacity(pens.len());
        for (face, glyph, pen) in pens {
            if let Some(cached) = self.cached(face, glyph, size) {
                glyphs.push(Placed {
                    x: (pen.round() + cached.left) / self.scale,
                    y: (baseline + cached.top) / self.scale,
                    w: cached.w / self.scale,
                    h: cached.h / self.scale,
                    uv: cached.uv,
                });
            }
        }
        Line { glyphs, width: width / self.scale }
    }

    /// Breaks text into lines no wider than `width`, at most `max_lines`.
    pub fn wrap(&mut self, text: &str, size: f32, weight: Weight, width: f32, max_lines: usize) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        if max_lines == 0 {
            return lines;
        }
        let mut rest_start = 0usize;
        'paragraphs: for paragraph in text.split('\n') {
            let paragraph_start = paragraph.as_ptr() as usize - text.as_ptr() as usize;
            let mut line = String::new();
            for word in paragraph.split_whitespace() {
                let word_start = word.as_ptr() as usize - text.as_ptr() as usize;
                let candidate = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
                if self.measure(&candidate, size, weight) <= width {
                    line = candidate;
                    continue;
                }
                if !line.is_empty() {
                    if lines.len() + 1 == max_lines {
                        rest_start = word_start;
                        lines.push(format!("{line} {}", &text[word_start..]).replace('\n', " "));
                        let _ = rest_start;
                        break 'paragraphs;
                    }
                    lines.push(std::mem::take(&mut line));
                }
                // A word wider than the line (no spaces, as in CJK): split it.
                let mut piece = String::new();
                for character in word.chars() {
                    piece.push(character);
                    if self.measure(&piece, size, weight) > width && piece.chars().count() > 1 {
                        piece.pop();
                        if lines.len() + 1 == max_lines {
                            let offset = word_start + piece.len();
                            lines.push(format!("{piece}{}", &text[offset..]).replace('\n', " "));
                            break 'paragraphs;
                        }
                        lines.push(std::mem::take(&mut piece));
                        piece.push(character);
                    }
                }
                line = piece;
            }
            if !line.is_empty() || paragraph.trim().is_empty() && !lines.is_empty() {
                if lines.len() + 1 == max_lines {
                    let after = paragraph_start + paragraph.len();
                    let more = text[after..].trim();
                    lines.push(if more.is_empty() { line } else { format!("{line} {}", more.replace('\n', " ")) });
                    break 'paragraphs;
                }
                if !line.is_empty() {
                    lines.push(line);
                }
            }
        }
        lines
    }
}
