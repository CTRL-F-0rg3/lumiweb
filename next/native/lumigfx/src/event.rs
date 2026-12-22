//! Events handed to xore.
//!
//! xore has no closures, so the wrapper never calls back into it. Instead every winit
//! event is translated into a flat [`Event`] and queued; xore pulls them one by one
//! with `lg_event_next()` and reads the fields through getters.
//!
//! The numeric values below are part of the C ABI — they are mirrored in
//! `next/ui/lib/lumigfx/lib.xrh`. Only ever append new values.

use winit::event::MouseButton;
use winit::keyboard::{Key, ModifiersState, NamedKey};

#[allow(dead_code)] // the full list documents the ABI
pub mod kind {
    pub const NONE: i32 = 0;
    pub const CLOSE_REQUESTED: i32 = 1;
    pub const RESIZED: i32 = 2;
    pub const REDRAW: i32 = 3;
    pub const MOUSE_MOVE: i32 = 4;
    pub const MOUSE_DOWN: i32 = 5;
    pub const MOUSE_UP: i32 = 6;
    pub const WHEEL: i32 = 7;
    pub const KEY_DOWN: i32 = 8;
    pub const KEY_UP: i32 = 9;
    pub const TEXT: i32 = 10;
    pub const MOUSE_LEAVE: i32 = 11;
    pub const FOCUS: i32 = 12;
    pub const SCALE_CHANGED: i32 = 13;
    /// Some other thread called `lg_wake()` (e.g. the web engine has work to do).
    pub const WAKE: i32 = 14;
}

/// Bits of `lg_event_mods()`.
pub mod mods {
    pub const SHIFT: u32 = 1;
    pub const CTRL: u32 = 2;
    pub const ALT: u32 = 4;
    pub const SUPER: u32 = 8;
}

#[derive(Debug, Default, Clone)]
pub struct Event {
    pub kind: i32,
    /// Window handle (index + 1); 0 for events that are not tied to a window.
    pub window: u32,
    /// Pointer position in physical pixels.
    pub x: f32,
    pub y: f32,
    /// Wheel delta in physical pixels (lines are converted with a fixed line height).
    pub dx: f32,
    pub dy: f32,
    /// 1 = left, 2 = right, 3 = middle, 4 = back, 5 = forward.
    /// WHEEL: 1 = the delta came in lines (a mouse wheel's notches), 0 = in pixels (a
    /// touchpad, already smooth).
    pub button: i32,
    /// One of [`keys`] for named keys, 0 for character keys.
    pub key: i32,
    /// For character keys: the (lower-case) character, useful for shortcuts like Ctrl+T.
    pub codepoint: u32,
    pub mods: u32,
    pub repeat: bool,
    /// New size for RESIZED; FOCUS uses `width` as 1 = gained, 0 = lost.
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    /// Typed text for TEXT events.
    pub text: String,
}

/// Codes of `lg_event_key()` for keys that are not plain characters.
pub mod keys {
    pub const ENTER: i32 = 1;
    pub const ESCAPE: i32 = 2;
    pub const BACKSPACE: i32 = 3;
    pub const TAB: i32 = 4;
    pub const SPACE: i32 = 5;
    pub const LEFT: i32 = 6;
    pub const RIGHT: i32 = 7;
    pub const UP: i32 = 8;
    pub const DOWN: i32 = 9;
    pub const DELETE: i32 = 10;
    pub const HOME: i32 = 11;
    pub const END: i32 = 12;
    pub const PAGE_UP: i32 = 13;
    pub const PAGE_DOWN: i32 = 14;
    /// F1 = 101 … F12 = 112.
    pub const F1: i32 = 101;
}

pub fn map_mods(state: ModifiersState) -> u32 {
    let mut out = 0;
    if state.shift_key() {
        out |= mods::SHIFT;
    }
    if state.control_key() {
        out |= mods::CTRL;
    }
    if state.alt_key() {
        out |= mods::ALT;
    }
    if state.super_key() {
        out |= mods::SUPER;
    }
    out
}

pub fn map_button(button: MouseButton) -> i32 {
    match button {
        MouseButton::Left => 1,
        MouseButton::Right => 2,
        MouseButton::Middle => 3,
        MouseButton::Back => 4,
        MouseButton::Forward => 5,
        MouseButton::Other(n) => 100 + n as i32,
    }
}

/// Returns `(key, codepoint)` for a logical key.
pub fn map_key(key: &Key) -> (i32, u32) {
    match key {
        Key::Named(named) => {
            let code = match named {
                NamedKey::Enter => keys::ENTER,
                NamedKey::Escape => keys::ESCAPE,
                NamedKey::Backspace => keys::BACKSPACE,
                NamedKey::Tab => keys::TAB,
                NamedKey::Space => keys::SPACE,
                NamedKey::ArrowLeft => keys::LEFT,
                NamedKey::ArrowRight => keys::RIGHT,
                NamedKey::ArrowUp => keys::UP,
                NamedKey::ArrowDown => keys::DOWN,
                NamedKey::Delete => keys::DELETE,
                NamedKey::Home => keys::HOME,
                NamedKey::End => keys::END,
                NamedKey::PageUp => keys::PAGE_UP,
                NamedKey::PageDown => keys::PAGE_DOWN,
                NamedKey::F1 => keys::F1,
                NamedKey::F2 => keys::F1 + 1,
                NamedKey::F3 => keys::F1 + 2,
                NamedKey::F4 => keys::F1 + 3,
                NamedKey::F5 => keys::F1 + 4,
                NamedKey::F6 => keys::F1 + 5,
                NamedKey::F7 => keys::F1 + 6,
                NamedKey::F8 => keys::F1 + 7,
                NamedKey::F9 => keys::F1 + 8,
                NamedKey::F10 => keys::F1 + 9,
                NamedKey::F11 => keys::F1 + 10,
                NamedKey::F12 => keys::F1 + 11,
                _ => 0,
            };
            let codepoint = if *named == NamedKey::Space { ' ' as u32 } else { 0 };
            (code, codepoint)
        }
        Key::Character(text) => {
            let c = text.chars().next().map(|c| c.to_lowercase().next().unwrap_or(c));
            (0, c.map(|c| c as u32).unwrap_or(0))
        }
        _ => (0, 0),
    }
}
