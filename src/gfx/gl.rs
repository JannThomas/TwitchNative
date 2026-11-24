//! The handful of OpenGL calls the renderer needs: GLES 2 on the TV, a core
//! profile on a desktop (same calls, plus a vertex array object).

#![allow(non_snake_case, clippy::too_many_arguments)]

use std::ffi::{c_char, c_void};

pub const TRIANGLES: u32 = 0x0004;
pub const BLEND: u32 = 0x0BE2;
pub const DITHER: u32 = 0x0BD0;
pub const SCISSOR_TEST: u32 = 0x0C11;
pub const ONE: u32 = 1;
pub const ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
pub const TEXTURE_2D: u32 = 0x0DE1;
pub const UNSIGNED_BYTE: u32 = 0x1401;
pub const FLOAT: u32 = 0x1406;
pub const RGBA: u32 = 0x1908;
pub const ALPHA: u32 = 0x1906;
pub const RED: u32 = 0x1903;
pub const R8: u32 = 0x8229;
pub const LINEAR: i32 = 0x2601;
pub const CLAMP_TO_EDGE: i32 = 0x812F;
pub const TEXTURE_MAG_FILTER: u32 = 0x2800;
pub const TEXTURE_MIN_FILTER: u32 = 0x2801;
pub const TEXTURE_WRAP_S: u32 = 0x2802;
pub const TEXTURE_WRAP_T: u32 = 0x2803;
pub const ARRAY_BUFFER: u32 = 0x8892;
pub const STREAM_DRAW: u32 = 0x88E0;
pub const FRAGMENT_SHADER: u32 = 0x8B30;
pub const VERTEX_SHADER: u32 = 0x8B31;
pub const COMPILE_STATUS: u32 = 0x8B81;
pub const LINK_STATUS: u32 = 0x8B82;
pub const COLOR_BUFFER_BIT: u32 = 0x4000;
pub const UNPACK_ALIGNMENT: u32 = 0x0CF5;
pub const PACK_ALIGNMENT: u32 = 0x0D05;
pub const TEXTURE0: u32 = 0x84C0;

#[cfg_attr(target_arch = "arm", link(name = "GLESv2"))]
#[cfg_attr(target_os = "macos", link(name = "OpenGL", kind = "framework"))]
extern "C" {
    pub fn glViewport(x: i32, y: i32, w: i32, h: i32);
    pub fn glScissor(x: i32, y: i32, w: i32, h: i32);
    pub fn glClearColor(r: f32, g: f32, b: f32, a: f32);
    pub fn glClear(mask: u32);
    pub fn glEnable(cap: u32);
    pub fn glDisable(cap: u32);
    pub fn glBlendFunc(source: u32, target: u32);
    pub fn glCreateShader(kind: u32) -> u32;
    pub fn glShaderSource(shader: u32, count: i32, strings: *const *const c_char, lengths: *const i32);
    pub fn glCompileShader(shader: u32);
    pub fn glGetShaderiv(shader: u32, name: u32, out: *mut i32);
    pub fn glGetShaderInfoLog(shader: u32, size: i32, length: *mut i32, log: *mut c_char);
    pub fn glCreateProgram() -> u32;
    pub fn glAttachShader(program: u32, shader: u32);
    pub fn glBindAttribLocation(program: u32, index: u32, name: *const c_char);
    pub fn glLinkProgram(program: u32);
    pub fn glGetProgramiv(program: u32, name: u32, out: *mut i32);
    pub fn glGetProgramInfoLog(program: u32, size: i32, length: *mut i32, log: *mut c_char);
    pub fn glUseProgram(program: u32);
    pub fn glGetUniformLocation(program: u32, name: *const c_char) -> i32;
    pub fn glUniform1i(location: i32, value: i32);
    pub fn glUniform1f(location: i32, value: f32);
    pub fn glUniform2f(location: i32, x: f32, y: f32);
    pub fn glGenBuffers(count: i32, out: *mut u32);
    pub fn glBindBuffer(target: u32, buffer: u32);
    pub fn glBufferData(target: u32, size: isize, data: *const c_void, usage: u32);
    pub fn glEnableVertexAttribArray(index: u32);
    pub fn glVertexAttribPointer(index: u32, size: i32, kind: u32, normalized: u8, stride: i32, offset: *const c_void);
    pub fn glDrawArrays(mode: u32, first: i32, count: i32);
    pub fn glGenTextures(count: i32, out: *mut u32);
    pub fn glDeleteTextures(count: i32, textures: *const u32);
    pub fn glBindTexture(target: u32, texture: u32);
    pub fn glActiveTexture(unit: u32);
    pub fn glTexImage2D(target: u32, level: i32, internal: i32, w: i32, h: i32, border: i32, format: u32, kind: u32, data: *const c_void);
    pub fn glTexSubImage2D(target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, kind: u32, data: *const c_void);
    pub fn glTexParameteri(target: u32, name: u32, value: i32);
    pub fn glPixelStorei(name: u32, value: i32);
    pub fn glReadPixels(x: i32, y: i32, w: i32, h: i32, format: u32, kind: u32, data: *mut c_void);
    pub fn glGetError() -> u32;
}

#[cfg(not(target_arch = "arm"))]
extern "C" {
    pub fn glGenVertexArrays(count: i32, out: *mut u32);
    pub fn glBindVertexArray(array: u32);
}

/// Whether shaders are written for GLES 2 or a desktop core profile.
pub const ES: bool = cfg!(target_arch = "arm");
