//! lumimedia — video players for LumiWeb, with a flat C ABI made to be called from xore.
//!
//! Each player is libmpv rendering into memory (see `player.rs`); the UI uploads the
//! frames as textures and draws them wherever the video belongs, e.g. over the
//! player of a page whose engine cannot play it itself (YouTube needs Media Source
//! Extensions, which Servo lacks).
//!
//! Like lumigfx, it never calls back into xore: mpv's threads only call the wake
//! callback given to `lm_init` (lumigfx's lg_wake), and the UI then calls
//! `lm_player_update`.
//!
//! Handles are 1-based; 0 means "no player". All functions run on the UI thread.

mod mpv;
mod player;

use std::cell::RefCell;
use std::ffi::{c_char, CString};

use player::Player;

struct Media {
    wake: Option<extern "C" fn()>,
    players: Vec<Option<Player>>,
    last_error: CString,
    /// Keeps the last string handed out alive until the next call.
    text: CString,
}

thread_local! {
    static MEDIA: RefCell<Media> = RefCell::new(Media {
        wake: None,
        players: Vec::new(),
        last_error: CString::default(),
        text: CString::default(),
    });
}

fn with_player<R: Default>(handle: u32, f: impl FnOnce(&mut Player) -> R) -> R {
    MEDIA.with(|m| {
        let mut media = m.borrow_mut();
        match media.players.get_mut((handle as usize).wrapping_sub(1)).and_then(|p| p.as_mut()) {
            Some(player) => f(player),
            None => R::default(),
        }
    })
}

fn give_text(text: &str) -> *const c_char {
    MEDIA.with(|m| {
        let mut media = m.borrow_mut();
        media.text = CString::new(text.replace('\0', "")).unwrap_or_default();
        media.text.as_ptr()
    })
}

/// `wake` is the address of a `void (*)(void)` that wakes the UI loop (0 = none).
#[no_mangle]
pub extern "C" fn lm_init(wake: usize) {
    MEDIA.with(|m| {
        m.borrow_mut().wake = if wake == 0 {
            None
        } else {
            Some(unsafe { std::mem::transmute::<usize, extern "C" fn()>(wake) })
        };
    })
}

#[no_mangle]
pub extern "C" fn lm_last_error() -> *const c_char {
    MEDIA.with(|m| m.borrow().last_error.as_ptr())
}

/// Starts playing `url` (a file, a stream, or a page yt-dlp understands, such as a
/// YouTube watch URL). Returns a handle, or 0 (see lm_last_error).
#[no_mangle]
pub unsafe extern "C" fn lm_player_open(url: *const u8, len: usize) -> u32 {
    let url = if url.is_null() { "" } else { std::str::from_utf8(std::slice::from_raw_parts(url, len)).unwrap_or("") };
    MEDIA.with(|m| {
        let mut media = m.borrow_mut();
        match Player::open(url, media.wake) {
            Ok(player) => {
                let slot = media.players.iter().position(|p| p.is_none());
                match slot {
                    Some(i) => {
                        media.players[i] = Some(player);
                        i as u32 + 1
                    }
                    None => {
                        media.players.push(Some(player));
                        media.players.len() as u32
                    }
                }
            }
            Err(e) => {
                media.last_error = CString::new(e).unwrap_or_default();
                0
            }
        }
    })
}

#[no_mangle]
pub extern "C" fn lm_player_close(handle: u32) {
    let player = MEDIA.with(|m| {
        m.borrow_mut().players.get_mut((handle as usize).wrapping_sub(1)).and_then(|p| p.take())
    });
    drop(player); // outside the borrow: stopping mpv may take a moment
}

/// Handles the player's news; returns 1 when a new frame is ready (lm_player_pixels).
#[no_mangle]
pub extern "C" fn lm_player_update(handle: u32) -> u32 {
    with_player(handle, |p| p.update() as u32)
}

/// The newest frame: RGBA8 with alpha 255, `stride` bytes per row (address 0 = none yet).
#[no_mangle]
pub extern "C" fn lm_player_pixels(handle: u32) -> usize {
    with_player(handle, |p| p.pixels().0)
}
#[no_mangle]
pub extern "C" fn lm_player_width(handle: u32) -> u32 {
    with_player(handle, |p| p.pixels().1)
}
#[no_mangle]
pub extern "C" fn lm_player_height(handle: u32) -> u32 {
    with_player(handle, |p| p.pixels().2)
}
#[no_mangle]
pub extern "C" fn lm_player_stride(handle: u32) -> u32 {
    with_player(handle, |p| p.pixels().3)
}

/// 0 loading, 1 ready (playing or paused), 2 ended, 3 failed (see lm_player_error).
#[no_mangle]
pub extern "C" fn lm_player_state(handle: u32) -> i32 {
    with_player(handle, |p| p.state() as i32)
}

#[no_mangle]
pub extern "C" fn lm_player_error(handle: u32) -> *const c_char {
    let text = with_player(handle, |p| p.error().to_string());
    give_text(&text)
}

#[no_mangle]
pub extern "C" fn lm_player_set_paused(handle: u32, paused: u32) {
    with_player(handle, |p| p.set_paused(paused != 0))
}
#[no_mangle]
pub extern "C" fn lm_player_paused(handle: u32) -> u32 {
    with_player(handle, |p| p.paused() as u32)
}

/// Seconds from the start.
#[no_mangle]
pub extern "C" fn lm_player_seek(handle: u32, seconds: f64) {
    with_player(handle, |p| p.seek(seconds))
}
#[no_mangle]
pub extern "C" fn lm_player_position(handle: u32) -> f64 {
    with_player(handle, |p| p.position())
}
#[no_mangle]
pub extern "C" fn lm_player_duration(handle: u32) -> f64 {
    with_player(handle, |p| p.duration())
}
/// 0..1 of the film loaded so far (for the buffer bar).
#[no_mangle]
pub extern "C" fn lm_player_buffered(handle: u32) -> f64 {
    with_player(handle, |p| p.buffered())
}

/// 0..100.
#[no_mangle]
pub extern "C" fn lm_player_set_volume(handle: u32, volume: f64) {
    with_player(handle, |p| p.set_volume(volume))
}
#[no_mangle]
pub extern "C" fn lm_player_volume(handle: u32) -> f64 {
    with_player(handle, |p| p.volume())
}
