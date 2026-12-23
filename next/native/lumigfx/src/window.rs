//! Windows and the winit event loop.
//!
//! winit normally owns the main loop and calls the application back. xore cannot be
//! called back, so the loop is driven from xore instead: `lg_pump()` runs one round of
//! winit via `pump_app_events`, and this handler only records what happened.

use std::collections::VecDeque;
use std::sync::Arc;

use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, Ime, MouseScrollDelta, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::ModifiersState;
use winit::window::{Window, WindowId};

use crate::event::{self, kind, Event};
use crate::gpu::{Gpu, WindowTarget};
use crate::slab::Slab;

/// Pixels per wheel "line" for mice that report lines instead of pixels.
const WHEEL_LINE_PX: f32 = 48.0;

/// Window options of `lg_window_open`. Part of the C ABI.
pub mod flags {
    /// No system title bar or border: the app draws its own.
    pub const UNDECORATED: u32 = 1;
    /// Transparent surface (for rounded corners or blur drawn by the app).
    pub const TRANSPARENT: u32 = 2;
    pub const MAXIMIZED: u32 = 4;
    /// Open without taking keyboard focus (test runs that must not steal the user's typing).
    pub const NO_FOCUS: u32 = 8;
}

pub struct WindowRequest {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub flags: u32,
}

pub struct WindowSlot {
    pub window: Arc<Window>,
    pub target: WindowTarget,
    pub cursor_x: f32,
    pub cursor_y: f32,
    /// The program's own zoom on top of the system's scale factor (1 = none), for
    /// a "size of the interface" setting: `scale()` is what logical units mean.
    pub zoom: f32,
}

impl WindowSlot {
    /// Physical pixels per logical unit: the system's scale factor times `zoom`.
    pub fn scale(&self) -> f32 {
        self.window.scale_factor() as f32 * self.zoom
    }
}

#[derive(Debug)]
pub struct Wake;

pub struct App {
    pub instance: wgpu::Instance,
    pub gpu: Option<Gpu>,
    pub windows: Slab<WindowSlot>,
    pub requests: VecDeque<WindowRequest>,
    /// Results of `requests`, in the same order: handle or error.
    pub opened: VecDeque<Result<u32, String>>,
    pub events: VecDeque<Event>,
    pub modifiers: ModifiersState,
}

impl App {
    pub fn new(instance: wgpu::Instance) -> Self {
        Self {
            instance,
            gpu: None,
            windows: Slab::default(),
            requests: VecDeque::new(),
            opened: VecDeque::new(),
            events: VecDeque::new(),
            modifiers: ModifiersState::empty(),
        }
    }

    fn window_handle(&self, id: WindowId) -> u32 {
        // Linear search is fine: a browser has a handful of windows.
        for (handle, slot) in self.windows.iter() {
            if slot.window.id() == id {
                return handle;
            }
        }
        0
    }

    fn open_pending(&mut self, event_loop: &ActiveEventLoop) {
        while let Some(request) = self.requests.pop_front() {
            let result = self.open_window(event_loop, request);
            self.opened.push_back(result);
        }
    }

    fn open_window(&mut self, event_loop: &ActiveEventLoop, request: WindowRequest) -> Result<u32, String> {
        let mut attributes = Window::default_attributes()
            .with_title(request.title)
            .with_inner_size(PhysicalSize::new(request.width, request.height))
            .with_decorations(request.flags & flags::UNDECORATED == 0)
            .with_transparent(request.flags & flags::TRANSPARENT != 0)
            .with_maximized(request.flags & flags::MAXIMIZED != 0)
            .with_active(request.flags & flags::NO_FOCUS == 0);
        #[cfg(target_os = "linux")]
        {
            use winit::platform::wayland::WindowAttributesExtWayland;
            attributes = attributes.with_name("lumiweb", "lumiweb");
        }
        let window = Arc::new(event_loop.create_window(attributes).map_err(|e| format!("cannot open window: {e}"))?);

        let target = match &self.gpu {
            Some(gpu) => gpu.create_target(window.clone())?,
            None => {
                let surface = self
                    .instance
                    .create_surface(window.clone())
                    .map_err(|e| format!("cannot create surface: {e}"))?;
                let gpu = Gpu::new(self.instance.clone(), &surface)?;
                let target = gpu.create_target_for_surface(surface, &window)?;
                self.gpu = Some(gpu);
                target
            }
        };
        Ok(self.windows.insert(WindowSlot { window, target, cursor_x: 0.0, cursor_y: 0.0, zoom: 1.0 }))
    }

    fn push(&mut self, event: Event) {
        self.events.push_back(event);
    }
}

impl ApplicationHandler<Wake> for App {
    fn new_events(&mut self, event_loop: &ActiveEventLoop, _cause: winit::event::StartCause) {
        self.open_pending(event_loop);
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.open_pending(event_loop);
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, _event: Wake) {
        self.push(Event { kind: kind::WAKE, ..Default::default() });
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let window = self.window_handle(id);
        if window == 0 {
            return;
        }
        let mods = event::map_mods(self.modifiers);
        let base = Event { window, mods, ..Default::default() };

        match event {
            WindowEvent::CloseRequested => self.push(Event { kind: kind::CLOSE_REQUESTED, ..base }),
            WindowEvent::Resized(size) => {
                if let (Some(gpu), Some(slot)) = (&self.gpu, self.windows.get_mut(window)) {
                    gpu.resize_target(&mut slot.target, size.width, size.height);
                }
                self.push(Event { kind: kind::RESIZED, width: size.width, height: size.height, ..base });
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.push(Event { kind: kind::SCALE_CHANGED, scale: scale_factor as f32, ..base })
            }
            WindowEvent::RedrawRequested => self.push(Event { kind: kind::REDRAW, ..base }),
            WindowEvent::Focused(focused) => self.push(Event { kind: kind::FOCUS, width: focused as u32, ..base }),
            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = (position.x as f32, position.y as f32);
                if let Some(slot) = self.windows.get_mut(window) {
                    slot.cursor_x = x;
                    slot.cursor_y = y;
                }
                self.push(Event { kind: kind::MOUSE_MOVE, x, y, ..base });
            }
            WindowEvent::CursorLeft { .. } => self.push(Event { kind: kind::MOUSE_LEAVE, ..base }),
            WindowEvent::MouseInput { state, button, .. } => {
                let (x, y) = self.windows.get(window).map_or((0.0, 0.0), |s| (s.cursor_x, s.cursor_y));
                let kind = if state == ElementState::Pressed { kind::MOUSE_DOWN } else { kind::MOUSE_UP };
                self.push(Event { kind, x, y, button: event::map_button(button), ..base });
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = self.windows.get(window).map_or((0.0, 0.0), |s| (s.cursor_x, s.cursor_y));
                let (dx, dy, in_lines) = match delta {
                    MouseScrollDelta::LineDelta(dx, dy) => (dx * WHEEL_LINE_PX, dy * WHEEL_LINE_PX, 1),
                    MouseScrollDelta::PixelDelta(p) => (p.x as f32, p.y as f32, 0),
                };
                self.push(Event { kind: kind::WHEEL, x, y, dx, dy, button: in_lines, ..base });
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::KeyboardInput { event: key_event, .. } => {
                let (key, codepoint) = event::map_key(&key_event.logical_key);
                let pressed = key_event.state == ElementState::Pressed;
                let kind = if pressed { kind::KEY_DOWN } else { kind::KEY_UP };
                self.push(Event { kind, key, codepoint, repeat: key_event.repeat, ..base.clone() });

                // Typed text, but not for shortcuts (Ctrl+T must not type a "t").
                let shortcut = mods & (event::mods::CTRL | event::mods::ALT | event::mods::SUPER) != 0;
                if pressed && !shortcut {
                    if let Some(text) = key_event.text.filter(|t| t.chars().all(|c| !c.is_control())) {
                        self.push(Event { kind: kind::TEXT, text: text.to_string(), ..base });
                    }
                }
            }
            WindowEvent::Ime(Ime::Commit(text)) => self.push(Event { kind: kind::TEXT, text, ..base }),
            _ => {}
        }
    }
}
