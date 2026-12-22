//! LumiWeb input (lumigfx numbers, physical pixels) → Servo input events.

use lumi_engine_common::keys;
use servo::{
    DevicePoint, InputEvent, Key, KeyState, KeyboardEvent, Modifiers, MouseButton, MouseButtonAction,
    MouseButtonEvent, MouseLeftViewportEvent, MouseMoveEvent, NamedKey, WebViewPoint, WheelDelta, WheelEvent,
    WheelMode,
};

fn point(x: f32, y: f32) -> WebViewPoint {
    WebViewPoint::Device(DevicePoint::new(x, y))
}

pub fn mouse_move(x: f32, y: f32) -> InputEvent {
    InputEvent::MouseMove(MouseMoveEvent::new(point(x, y)))
}

pub fn mouse_leave() -> InputEvent {
    InputEvent::MouseLeftViewport(MouseLeftViewportEvent { focus_moving_to_another_iframe: false })
}

pub fn mouse_button(button: i32, pressed: bool, x: f32, y: f32) -> Option<InputEvent> {
    let button = match button {
        1 => MouseButton::Primary,
        2 => MouseButton::Secondary,
        3 => MouseButton::Auxiliary,
        // Back/forward buttons are handled by the UI (history navigation).
        _ => return None,
    };
    let action = if pressed { MouseButtonAction::Down } else { MouseButtonAction::Up };
    Some(InputEvent::MouseButton(MouseButtonEvent::new(action, button, point(x, y))))
}

pub fn wheel(dx: f32, dy: f32, x: f32, y: f32) -> InputEvent {
    // Servo's `WheelDelta` uses the same sign as lumigfx (positive dy = wheel turned
    // away, towards the top of the page); Servo itself negates it into DOM `deltaY`
    // and into the scroll offset, so it is passed through unchanged.
    let delta = WheelDelta { x: dx as f64, y: dy as f64, z: 0.0, mode: WheelMode::DeltaPixel };
    InputEvent::Wheel(WheelEvent::new(delta, point(x, y), Modifiers::empty()))
}

fn modifiers(mods: u32) -> Modifiers {
    let mut out = Modifiers::empty();
    if mods & keys::MOD_SHIFT != 0 {
        out |= Modifiers::SHIFT;
    }
    if mods & keys::MOD_CTRL != 0 {
        out |= Modifiers::CONTROL;
    }
    if mods & keys::MOD_ALT != 0 {
        out |= Modifiers::ALT;
    }
    if mods & keys::MOD_SUPER != 0 {
        out |= Modifiers::META;
    }
    out
}

fn keyboard(state: KeyState, key: Key, mods: u32) -> InputEvent {
    let mut event = KeyboardEvent::from_state_and_key(state, key);
    event.event.modifiers = modifiers(mods);
    InputEvent::Keyboard(event)
}

/// Named keys always go through here. Character keys only when Ctrl/Alt/Super is held
/// (shortcuts inside the page, like Ctrl+A); plain typing arrives as `text`.
pub fn key(code: i32, codepoint: u32, mods: u32, pressed: bool) -> Option<InputEvent> {
    let state = if pressed { KeyState::Down } else { KeyState::Up };
    let named = match code {
        keys::ENTER => Some(NamedKey::Enter),
        keys::ESCAPE => Some(NamedKey::Escape),
        keys::BACKSPACE => Some(NamedKey::Backspace),
        keys::TAB => Some(NamedKey::Tab),
        keys::LEFT => Some(NamedKey::ArrowLeft),
        keys::RIGHT => Some(NamedKey::ArrowRight),
        keys::UP => Some(NamedKey::ArrowUp),
        keys::DOWN => Some(NamedKey::ArrowDown),
        keys::DELETE => Some(NamedKey::Delete),
        keys::HOME => Some(NamedKey::Home),
        keys::END => Some(NamedKey::End),
        keys::PAGE_UP => Some(NamedKey::PageUp),
        keys::PAGE_DOWN => Some(NamedKey::PageDown),
        _ => None,
    };
    if let Some(named) = named {
        return Some(keyboard(state, Key::Named(named), mods));
    }
    let shortcut = mods & (keys::MOD_CTRL | keys::MOD_ALT | keys::MOD_SUPER) != 0;
    // Space is a character but has a key code of its own; it is typed via `text`.
    if shortcut && code != keys::SPACE {
        let c = char::from_u32(codepoint)?;
        return Some(keyboard(state, Key::Character(c.to_string()), mods));
    }
    None
}

/// Typed text → a key press and release per character.
pub fn text(text: &str) -> Vec<InputEvent> {
    let mut events = Vec::new();
    for c in text.chars() {
        let key = Key::Character(c.to_string());
        events.push(keyboard(KeyState::Down, key.clone(), 0));
        events.push(keyboard(KeyState::Up, key, 0));
    }
    events
}
