//! Draws the interface: rounded rectangles, pictures and text, as batched
//! quads through one shader. Everything is laid out on a 1920x1080 canvas,
//! whatever the window's real size.
//!
//! Colours are premultiplied in the framebuffer; a frame cleared to alpha 0
//! lets the TV's video plane show through.

use super::gl;
use super::text::{Fonts, Weight};
use std::ffi::{c_void, CString};

pub const CANVAS_W: f32 = 1920.0;
pub const CANVAS_H: f32 = 1080.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const WHITE: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
    pub const BLACK: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
    pub const CLEAR: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };

    /// 0xRRGGBB.
    pub const fn hex(value: u32) -> Color {
        Color {
            r: ((value >> 16) & 0xff) as f32 / 255.0,
            g: ((value >> 8) & 0xff) as f32 / 255.0,
            b: (value & 0xff) as f32 / 255.0,
            a: 1.0,
        }
    }

    pub fn alpha(self, alpha: f32) -> Color {
        Color { a: self.a * alpha, ..self }
    }

    pub fn mix(self, other: Color, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        Color {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }

    fn premultiplied(self, opacity: f32) -> [f32; 4] {
        let a = self.a * opacity;
        [self.r * a, self.g * a, self.b * a, a]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn inset(&self, by: f32) -> Rect {
        Rect::new(self.x + by, self.y + by, self.w - 2.0 * by, self.h - 2.0 * by)
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn scaled(&self, factor: f32) -> Rect {
        let (w, h) = (self.w * factor, self.h * factor);
        Rect::new(self.x - (w - self.w) / 2.0, self.y - (h - self.h) / 2.0, w, h)
    }
}

/// A picture on the GPU.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Texture {
    pub id: u32,
    pub width: u32,
    pub height: u32,
}

const FLOATS_PER_VERTEX: usize = 16;

pub struct Renderer {
    program: u32,
    buffer: u32,
    vertices: Vec<f32>,
    texture: u32,
    u_pixel: i32,
    /// Device pixels per canvas unit.
    pub scale: f32,
    pub width: i32,
    pub height: i32,
    pub fonts: Fonts,
    opacity: f32,
    clips: Vec<Rect>,
    /// Vertical shift applied to everything drawn (scrolling content).
    pub draw_calls: u32,
}

const VERTEX_SHADER: &str = r#"
attribute vec2 a_pos;
attribute vec2 a_uv;
attribute vec4 a_color;
attribute vec2 a_local;
attribute vec2 a_half;
attribute vec4 a_shape;
varying vec2 v_uv;
varying vec4 v_color;
varying vec2 v_local;
varying vec2 v_half;
varying vec4 v_shape;
void main() {
    v_uv = a_uv;
    v_color = a_color;
    v_local = a_local;
    v_half = a_half;
    v_shape = a_shape;
    gl_Position = vec4(a_pos.x / 960.0 - 1.0, 1.0 - a_pos.y / 540.0, 0.0, 1.0);
}
"#;

// v_shape: corner radius, feather (soft edge width), stroke width, mode
// (0 colour, 1 picture, 2 glyph coverage).
const FRAGMENT_SHADER: &str = r#"
varying vec2 v_uv;
varying vec4 v_color;
varying vec2 v_local;
varying vec2 v_half;
varying vec4 v_shape;
uniform sampler2D u_texture;
uniform float u_pixel;
void main() {
    vec4 color = v_color;
    if (v_shape.w > 1.5) {
        color *= texture2D(u_texture, v_uv).GLYPH;
    } else {
        if (v_shape.w > 0.5) {
            color *= texture2D(u_texture, v_uv);
        }
        vec2 q = abs(v_local) - v_half + v_shape.x;
        float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - v_shape.x;
        float edge = max(v_shape.y, u_pixel);
        float coverage = clamp(0.5 - d / edge, 0.0, 1.0);
        if (v_shape.z > 0.0) {
            coverage *= clamp(0.5 + (d + v_shape.z) / u_pixel, 0.0, 1.0);
        }
        color *= coverage;
    }
    gl_FragColor = color;
}
"#;

fn compile(kind: u32, source: &str) -> u32 {
    let preamble = match (gl::ES, kind == gl::VERTEX_SHADER) {
        (true, true) => "",
        (true, false) => "precision mediump float;\n#define GLYPH a\n",
        (false, true) => "#version 330 core\n#define attribute in\n#define varying out\n",
        (false, false) => {
            "#version 330 core\n#define varying in\n#define texture2D texture\n#define GLYPH r\nout vec4 fragColor;\n#define gl_FragColor fragColor\n"
        }
    };
    let text = CString::new(format!("{preamble}{source}")).unwrap();
    unsafe {
        let shader = gl::glCreateShader(kind);
        gl::glShaderSource(shader, 1, &text.as_ptr(), std::ptr::null());
        gl::glCompileShader(shader);
        let mut ok = 0;
        gl::glGetShaderiv(shader, gl::COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let mut buffer = vec![0u8; 1024];
            let mut length = 0;
            gl::glGetShaderInfoLog(shader, 1024, &mut length, buffer.as_mut_ptr() as *mut _);
            log!("shader: {}", String::from_utf8_lossy(&buffer[..length.max(0) as usize]));
        }
        shader
    }
}

impl Renderer {
    pub fn new(width: i32, height: i32, fonts: Fonts) -> Renderer {
        let mut buffer = 0;
        let program;
        let u_pixel;
        unsafe {
            #[cfg(not(target_arch = "arm"))]
            {
                let mut array = 0;
                gl::glGenVertexArrays(1, &mut array);
                gl::glBindVertexArray(array);
            }
            program = gl::glCreateProgram();
            gl::glAttachShader(program, compile(gl::VERTEX_SHADER, VERTEX_SHADER));
            gl::glAttachShader(program, compile(gl::FRAGMENT_SHADER, FRAGMENT_SHADER));
            for (index, name) in [c"a_pos", c"a_uv", c"a_color", c"a_local", c"a_half", c"a_shape"].iter().enumerate() {
                gl::glBindAttribLocation(program, index as u32, name.as_ptr());
            }
            gl::glLinkProgram(program);
            let mut ok = 0;
            gl::glGetProgramiv(program, gl::LINK_STATUS, &mut ok);
            if ok == 0 {
                let mut text = vec![0u8; 1024];
                let mut length = 0;
                gl::glGetProgramInfoLog(program, 1024, &mut length, text.as_mut_ptr() as *mut _);
                log!("program: {}", String::from_utf8_lossy(&text[..length.max(0) as usize]));
            }
            gl::glUseProgram(program);
            gl::glUniform1i(gl::glGetUniformLocation(program, c"u_texture".as_ptr()), 0);
            u_pixel = gl::glGetUniformLocation(program, c"u_pixel".as_ptr());
            gl::glGenBuffers(1, &mut buffer);
            gl::glBindBuffer(gl::ARRAY_BUFFER, buffer);
            let stride = (FLOATS_PER_VERTEX * 4) as i32;
            for (index, (size, offset)) in [(2, 0), (2, 2), (4, 4), (2, 8), (2, 10), (4, 12)].iter().enumerate() {
                gl::glEnableVertexAttribArray(index as u32);
                gl::glVertexAttribPointer(index as u32, *size, gl::FLOAT, 0, stride, (offset * 4) as *const c_void);
            }
            gl::glDisable(gl::DITHER);
            gl::glEnable(gl::BLEND);
            gl::glBlendFunc(gl::ONE, gl::ONE_MINUS_SRC_ALPHA);
            gl::glPixelStorei(gl::UNPACK_ALIGNMENT, 1);
            gl::glActiveTexture(gl::TEXTURE0);
        }
        let scale = width as f32 / CANVAS_W;
        let mut fonts = fonts;
        fonts.set_scale(scale);
        Renderer {
            program,
            buffer,
            vertices: Vec::with_capacity(FLOATS_PER_VERTEX * 6 * 2048),
            texture: 0,
            u_pixel,
            scale,
            width,
            height,
            fonts,
            opacity: 1.0,
            clips: Vec::new(),
            draw_calls: 0,
        }
    }

    /// Starts a frame. A see-through frame has the video plane behind it.
    pub fn begin(&mut self, background: Color) {
        self.draw_calls = 0;
        self.opacity = 1.0;
        self.clips.clear();
        unsafe {
            gl::glViewport(0, 0, self.width, self.height);
            gl::glDisable(gl::SCISSOR_TEST);
            let c = background.premultiplied(1.0);
            gl::glClearColor(c[0], c[1], c[2], c[3]);
            gl::glClear(gl::COLOR_BUFFER_BIT);
            gl::glUseProgram(self.program);
            gl::glUniform1f(self.u_pixel, 1.0 / self.scale);
        }
        self.fonts.begin_frame();
    }

    pub fn end(&mut self) {
        self.flush();
    }

    fn flush(&mut self) {
        if self.vertices.is_empty() {
            return;
        }
        unsafe {
            gl::glBindTexture(gl::TEXTURE_2D, self.texture);
            gl::glBindBuffer(gl::ARRAY_BUFFER, self.buffer);
            gl::glBufferData(gl::ARRAY_BUFFER, (self.vertices.len() * 4) as isize, self.vertices.as_ptr() as *const c_void, gl::STREAM_DRAW);
            gl::glDrawArrays(gl::TRIANGLES, 0, (self.vertices.len() / FLOATS_PER_VERTEX) as i32);
        }
        self.draw_calls += 1;
        self.vertices.clear();
    }

    /// Multiplies the opacity of everything drawn until restored; returns the
    /// previous value.
    pub fn set_opacity(&mut self, opacity: f32) -> f32 {
        std::mem::replace(&mut self.opacity, opacity.clamp(0.0, 1.0))
    }

    pub fn opacity(&self) -> f32 {
        self.opacity
    }

    pub fn push_clip(&mut self, rect: Rect) {
        self.flush();
        let rect = match self.clips.last() {
            Some(outer) => {
                let x = rect.x.max(outer.x);
                let y = rect.y.max(outer.y);
                Rect::new(x, y, (rect.right().min(outer.right()) - x).max(0.0), (rect.bottom().min(outer.bottom()) - y).max(0.0))
            }
            None => rect,
        };
        self.clips.push(rect);
        self.apply_clip();
    }

    pub fn pop_clip(&mut self) {
        self.flush();
        self.clips.pop();
        self.apply_clip();
    }

    fn apply_clip(&self) {
        unsafe {
            match self.clips.last() {
                Some(rect) => {
                    gl::glEnable(gl::SCISSOR_TEST);
                    let s = self.scale;
                    gl::glScissor(
                        (rect.x * s).round() as i32,
                        self.height - ((rect.y + rect.h) * s).round() as i32,
                        (rect.w * s).round().max(0.0) as i32,
                        (rect.h * s).round().max(0.0) as i32,
                    );
                }
                None => gl::glDisable(gl::SCISSOR_TEST),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn quad(&mut self, texture: u32, rect: Rect, uv: [f32; 4], colors: [[f32; 4]; 4], radius: f32, feather: f32, stroke: f32, mode: f32) {
        if rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        if mode > 0.5 && texture != self.texture {
            self.flush();
            self.texture = texture;
        }
        if self.vertices.len() > FLOATS_PER_VERTEX * 6 * 4000 {
            self.flush();
        }
        // A soft edge spreads outwards: grow the quad to hold it.
        let grow = if mode < 1.5 { feather.max(1.0 / self.scale) } else { 0.0 };
        let (hw, hh) = (rect.w / 2.0, rect.h / 2.0);
        let radius = radius.min(hw).min(hh);
        let corners = [(0.0f32, 0.0f32, 0usize), (1.0, 0.0, 1), (0.0, 1.0, 2), (1.0, 0.0, 1), (1.0, 1.0, 3), (0.0, 1.0, 2)];
        for (cx, cy, color) in corners {
            let (sx, sy) = (cx * 2.0 - 1.0, cy * 2.0 - 1.0);
            let x = rect.x + cx * rect.w + sx * grow;
            let y = rect.y + cy * rect.h + sy * grow;
            // Texture coordinates extend with the grown edge, so pictures aren't shifted.
            let u = uv[0] + (uv[2] - uv[0]) * (cx + sx * grow / rect.w);
            let v = uv[1] + (uv[3] - uv[1]) * (cy + sy * grow / rect.h);
            let c = colors[color];
            self.vertices.extend_from_slice(&[
                x, y, u, v, c[0], c[1], c[2], c[3],
                sx * (hw + grow), sy * (hh + grow), hw, hh,
                radius, feather, stroke, mode,
            ]);
        }
    }

    pub fn rect(&mut self, rect: Rect, radius: f32, color: Color) {
        let c = color.premultiplied(self.opacity);
        self.quad(0, rect, [0.0; 4], [c; 4], radius, 0.0, 0.0, 0.0);
    }

    /// Top colour to bottom colour.
    pub fn gradient(&mut self, rect: Rect, radius: f32, top: Color, bottom: Color) {
        let (t, b) = (top.premultiplied(self.opacity), bottom.premultiplied(self.opacity));
        self.quad(0, rect, [0.0; 4], [t, t, b, b], radius, 0.0, 0.0, 0.0);
    }

    /// Left colour to right colour.
    pub fn gradient_h(&mut self, rect: Rect, radius: f32, left: Color, right: Color) {
        let (l, r) = (left.premultiplied(self.opacity), right.premultiplied(self.opacity));
        self.quad(0, rect, [0.0; 4], [l, r, l, r], radius, 0.0, 0.0, 0.0);
    }

    /// An outline inside the rectangle's edge.
    pub fn stroke(&mut self, rect: Rect, radius: f32, width: f32, color: Color) {
        let c = color.premultiplied(self.opacity);
        self.quad(0, rect, [0.0; 4], [c; 4], radius, 0.0, width, 0.0);
    }

    /// A blurred shape: a drop shadow or a glow.
    pub fn shadow(&mut self, rect: Rect, radius: f32, blur: f32, color: Color) {
        let c = color.premultiplied(self.opacity);
        self.quad(0, rect, [0.0; 4], [c; 4], radius, blur, 0.0, 0.0);
    }

    /// A picture filling the rectangle, cropped at its centre to fit.
    pub fn image(&mut self, texture: Texture, rect: Rect, radius: f32, opacity: f32) {
        self.image_tinted(texture, rect, radius, Color::WHITE.alpha(opacity));
    }

    pub fn image_tinted(&mut self, texture: Texture, rect: Rect, radius: f32, tint: Color) {
        if texture.width == 0 || texture.height == 0 || rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let picture = texture.width as f32 / texture.height as f32;
        let frame = rect.w / rect.h;
        let uv = if picture > frame {
            let visible = frame / picture;
            [(1.0 - visible) / 2.0, 0.0, (1.0 + visible) / 2.0, 1.0]
        } else {
            let visible = picture / frame;
            [0.0, (1.0 - visible) / 2.0, 1.0, (1.0 + visible) / 2.0]
        };
        let c = tint.premultiplied(self.opacity);
        self.quad(texture.id, rect, uv, [c; 4], radius, 0.0, 0.0, 1.0);
    }

    /// The whole picture inside the rectangle, keeping its shape.
    pub fn image_fit(&mut self, texture: Texture, rect: Rect, opacity: f32) {
        if texture.width == 0 || texture.height == 0 {
            return;
        }
        let factor = (rect.w / texture.width as f32).min(rect.h / texture.height as f32);
        let (w, h) = (texture.width as f32 * factor, texture.height as f32 * factor);
        let target = Rect::new(rect.x + (rect.w - w) / 2.0, rect.y + (rect.h - h) / 2.0, w, h);
        let c = Color::WHITE.alpha(opacity).premultiplied(self.opacity);
        self.quad(texture.id, target, [0.0, 0.0, 1.0, 1.0], [c; 4], 0.0, 0.0, 0.0, 1.0);
    }

    pub fn text_width(&mut self, text: &str, size: f32, weight: Weight) -> f32 {
        self.fonts.measure(text, size, weight)
    }

    /// One line from `x`, with `y` the top of the line box. Longer than
    /// `max_width` it ends in an ellipsis. Returns the width drawn.
    pub fn text(&mut self, text: &str, x: f32, y: f32, size: f32, weight: Weight, color: Color, max_width: f32) -> f32 {
        let color = color.premultiplied(self.opacity);
        let line = self.fonts.layout(text, size, weight, max_width);
        let atlas = self.fonts.texture();
        let scale = self.scale;
        // Whole device pixels: glyphs stay sharp.
        let x = (x * scale).round() / scale;
        let y = (y * scale).round() / scale;
        for glyph in &line.glyphs {
            let rect = Rect::new(x + glyph.x, y + glyph.y, glyph.w, glyph.h);
            self.quad(atlas, rect, glyph.uv, [color; 4], 0.0, 0.0, 0.0, 2.0);
        }
        line.width
    }

    pub fn text_centered(&mut self, text: &str, center_x: f32, y: f32, size: f32, weight: Weight, color: Color, max_width: f32) {
        let width = self.fonts.measure(text, size, weight).min(max_width);
        self.text(text, center_x - width / 2.0, y, size, weight, color, max_width);
    }

    pub fn text_right(&mut self, text: &str, right: f32, y: f32, size: f32, weight: Weight, color: Color, max_width: f32) {
        let width = self.fonts.measure(text, size, weight).min(max_width);
        self.text(text, right - width, y, size, weight, color, max_width);
    }

    /// Word-wrapped text, at most `max_lines` lines (the last one ends in an
    /// ellipsis when there is more). Returns the height used.
    #[allow(clippy::too_many_arguments)]
    pub fn paragraph(&mut self, text: &str, x: f32, y: f32, size: f32, weight: Weight, color: Color, width: f32, max_lines: usize, line_height: f32) -> f32 {
        let lines = self.fonts.wrap(text, size, weight, width, max_lines);
        for (index, line) in lines.iter().enumerate() {
            self.text(line, x, y + index as f32 * line_height, size, weight, color, width);
        }
        lines.len() as f32 * line_height
    }

    pub fn upload(&mut self, width: u32, height: u32, rgba: &[u8]) -> Texture {
        self.flush();
        let mut id = 0;
        unsafe {
            gl::glGenTextures(1, &mut id);
            gl::glBindTexture(gl::TEXTURE_2D, id);
            gl::glTexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR);
            gl::glTexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::LINEAR);
            gl::glTexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE);
            gl::glTexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE);
            gl::glTexImage2D(gl::TEXTURE_2D, 0, gl::RGBA as i32, width as i32, height as i32, 0, gl::RGBA, gl::UNSIGNED_BYTE, rgba.as_ptr() as *const c_void);
        }
        self.texture = id;
        Texture { id, width, height }
    }

    pub fn delete(&mut self, texture: Texture) {
        self.flush();
        if self.texture == texture.id {
            self.texture = 0;
        }
        unsafe { gl::glDeleteTextures(1, &texture.id) }
    }

    /// The frame as RGBA rows, top first (screenshots).
    pub fn read_pixels(&self) -> (u32, u32, Vec<u8>) {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut raw = vec![0u8; w * h * 4];
        unsafe {
            gl::glPixelStorei(gl::PACK_ALIGNMENT, 1);
            gl::glReadPixels(0, 0, w as i32, h as i32, gl::RGBA, gl::UNSIGNED_BYTE, raw.as_mut_ptr() as *mut c_void);
        }
        let mut flipped = Vec::with_capacity(raw.len());
        for row in (0..h).rev() {
            flipped.extend_from_slice(&raw[row * w * 4..(row + 1) * w * 4]);
        }
        (w as u32, h as u32, flipped)
    }
}
