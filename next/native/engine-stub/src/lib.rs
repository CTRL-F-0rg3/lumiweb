//! A fake web engine for UI work: no networking, no HTML. Each view draws a test
//! pattern whose colours depend on the URL, "loads" for half a second with progress
//! events, keeps a history and makes up a favicon. Builds in seconds, so the UI can be
//! developed without waiting for Servo or Gecko.

use std::time::{Duration, Instant};

use lumi_engine_common::{export_engine, kind, Engine, Events, Pixels, Waker};

const LOAD_TIME: Duration = Duration::from_millis(500);
const FAVICON_SIZE: u32 = 32;

struct View {
    width: u32,
    height: u32,
    history: Vec<String>,
    index: usize,
    loading_since: Option<Instant>,
    scroll: f32,
    dirty: bool,
    frame: Vec<u8>,
    favicon: Vec<u8>,
}

impl View {
    fn url(&self) -> &str {
        self.history.get(self.index).map(String::as_str).unwrap_or("")
    }
}

pub struct Stub {
    views: Vec<Option<View>>,
    events: Events,
    waker: Waker,
}

impl Stub {
    fn view(&mut self, id: u32) -> Option<&mut View> {
        self.views.get_mut((id as usize).checked_sub(1)?)?.as_mut()
    }
    fn view_ref(&self, id: u32) -> Option<&View> {
        self.views.get((id as usize).checked_sub(1)?)?.as_ref()
    }

    fn start_load(&mut self, id: u32) {
        let events = self.events.clone();
        if let Some(view) = self.view(id) {
            view.loading_since = Some(Instant::now());
            view.scroll = 0.0;
            view.dirty = true;
            let url = view.url().to_string();
            events.push(kind::LOAD_STARTED, id);
            events.push_text(kind::URL_CHANGED, id, url);
            events.push(kind::HISTORY_CHANGED, id);
            events.push(kind::FRAME_READY, id);
        }
        self.waker.wake();
    }
}

impl Engine for Stub {
    const NAME: &'static str = "stub";

    fn init(waker: Waker, events: Events, _profile_dir: &str) -> Result<Self, String> {
        Ok(Self { views: Vec::new(), events, waker })
    }

    fn spin(&mut self) {
        let events = self.events.clone();
        let mut still_loading = false;
        for (index, slot) in self.views.iter_mut().enumerate() {
            let Some(view) = slot.as_mut() else { continue };
            let Some(since) = view.loading_since else { continue };
            let id = index as u32 + 1;
            let progress = since.elapsed().as_secs_f32() / LOAD_TIME.as_secs_f32();
            if progress < 1.0 {
                events.push_value(kind::LOAD_PROGRESS, id, progress);
                still_loading = true;
                continue;
            }
            view.loading_since = None;
            view.favicon = make_favicon(view.url());
            events.push_text(kind::TITLE_CHANGED, id, title_for(view.url()));
            events.push(kind::FAVICON_CHANGED, id);
            events.push_value(kind::LOAD_PROGRESS, id, 1.0);
            events.push(kind::LOAD_FINISHED, id);
        }
        if still_loading {
            // Keep the UI calling us until loading "finishes".
            self.waker.wake();
        }
    }

    fn create_view(&mut self, width: u32, height: u32, _scale: f32) -> Result<u32, String> {
        self.views.push(Some(View {
            width,
            height,
            history: Vec::new(),
            index: 0,
            loading_since: None,
            scroll: 0.0,
            dirty: true,
            frame: Vec::new(),
            favicon: Vec::new(),
        }));
        Ok(self.views.len() as u32)
    }

    fn destroy_view(&mut self, view: u32) {
        if let Some(slot) = self.views.get_mut((view as usize).wrapping_sub(1)) {
            *slot = None;
        }
    }

    fn load(&mut self, id: u32, url: &str) {
        if let Some(view) = self.view(id) {
            view.history.truncate(view.index + 1);
            view.history.push(url.to_string());
            view.index = view.history.len() - 1;
        }
        self.start_load(id);
    }

    fn reload(&mut self, id: u32) {
        self.start_load(id);
    }

    fn stop(&mut self, id: u32) {
        if let Some(view) = self.view(id) {
            view.loading_since = None;
        }
        self.events.push(kind::LOAD_FINISHED, id);
    }

    fn go_back(&mut self, id: u32) {
        if let Some(view) = self.view(id) {
            if view.index == 0 {
                return;
            }
            view.index -= 1;
        }
        self.start_load(id);
    }

    fn go_forward(&mut self, id: u32) {
        if let Some(view) = self.view(id) {
            if view.index + 1 >= view.history.len() {
                return;
            }
            view.index += 1;
        }
        self.start_load(id);
    }

    fn resize(&mut self, id: u32, width: u32, height: u32, _scale: f32) {
        let events = self.events.clone();
        if let Some(view) = self.view(id) {
            if view.width != width || view.height != height {
                view.width = width;
                view.height = height;
                view.dirty = true;
                events.push(kind::FRAME_READY, id);
            }
        }
    }

    fn set_visible(&mut self, _view: u32, _visible: bool) {}
    fn set_focused(&mut self, _view: u32, _focused: bool) {}
    fn set_zoom(&mut self, _view: u32, _zoom: f32) {}
    fn run_script(&mut self, _view: u32, _script: &str) {}
    fn mouse_move(&mut self, _view: u32, _x: f32, _y: f32) {}
    fn mouse_button(&mut self, _view: u32, _button: i32, _pressed: bool, _x: f32, _y: f32) {}
    fn mouse_leave(&mut self, _view: u32) {}
    fn key(&mut self, _view: u32, _key: i32, _codepoint: u32, _mods: u32, _pressed: bool) {}
    fn text(&mut self, _view: u32, _text: &str) {}

    fn wheel(&mut self, id: u32, _dx: f32, dy: f32, _x: f32, _y: f32) {
        let events = self.events.clone();
        if let Some(view) = self.view(id) {
            view.scroll = (view.scroll - dy).max(0.0);
            view.dirty = true;
            events.push(kind::FRAME_READY, id);
        }
    }

    fn paint(&mut self, id: u32) -> bool {
        let Some(view) = self.view(id) else { return false };
        if !view.dirty {
            return false;
        }
        view.dirty = false;
        view.frame = draw_pattern(view.url(), view.width, view.height, view.scroll);
        true
    }

    fn pixels(&self, id: u32) -> Pixels {
        match self.view_ref(id) {
            Some(v) if !v.frame.is_empty() => Pixels {
                address: v.frame.as_ptr() as usize,
                width: v.width,
                height: v.height,
                stride: v.width * 4,
            },
            _ => Pixels::default(),
        }
    }

    fn favicon(&self, id: u32) -> Pixels {
        match self.view_ref(id) {
            Some(v) if !v.favicon.is_empty() => Pixels {
                address: v.favicon.as_ptr() as usize,
                width: FAVICON_SIZE,
                height: FAVICON_SIZE,
                stride: FAVICON_SIZE * 4,
            },
            _ => Pixels::default(),
        }
    }

    fn url(&self, id: u32) -> String {
        self.view_ref(id).map(|v| v.url().to_string()).unwrap_or_default()
    }
    fn title(&self, id: u32) -> String {
        self.view_ref(id).map(|v| title_for(v.url())).unwrap_or_default()
    }
    fn can_go_back(&self, id: u32) -> bool {
        self.view_ref(id).is_some_and(|v| v.index > 0)
    }
    fn can_go_forward(&self, id: u32) -> bool {
        self.view_ref(id).is_some_and(|v| v.index + 1 < v.history.len())
    }
}

export_engine!(Stub);

/// Host part of a URL, used as the fake page title.
fn title_for(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    rest.split('/').next().unwrap_or(rest).to_string()
}

/// A stable colour per URL host.
fn hue_color(url: &str) -> [u8; 3] {
    let hash = title_for(url).bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    let hue = (hash % 360) as f32 / 60.0;
    let x = 1.0 - (hue % 2.0 - 1.0).abs();
    let (r, g, b) = match hue as u32 {
        0 => (1.0, x, 0.0),
        1 => (x, 1.0, 0.0),
        2 => (0.0, 1.0, x),
        3 => (0.0, x, 1.0),
        4 => (x, 0.0, 1.0),
        _ => (1.0, 0.0, x),
    };
    let soft = |c: f32| (90.0 + c * 140.0) as u8;
    [soft(r), soft(g), soft(b)]
}

/// A light "page": coloured header, grey text lines, scrolled by `scroll`.
fn draw_pattern(url: &str, width: u32, height: u32, scroll: f32) -> Vec<u8> {
    let accent = hue_color(url);
    let mut frame = vec![0u8; (width * height * 4) as usize];
    let scroll = scroll as i64;
    for y in 0..height {
        let page_y = y as i64 + scroll;
        for x in 0..width {
            let i = ((y * width + x) * 4) as usize;
            // Grey "text lines" of varying length, 36 px apart.
            let row = (page_y - 220) / 36;
            let line_end = width as i64 - 60 - (row * 97 % 260);
            let line = page_y >= 220 && (page_y - 220) % 36 < 14 && x > 60 && (x as i64) < line_end;
            let color = if page_y < 160 {
                accent
            } else if line {
                [214, 216, 224]
            } else {
                [250, 250, 252]
            };
            frame[i..i + 4].copy_from_slice(&[color[0], color[1], color[2], 255]);
        }
    }
    frame
}

/// A filled circle in the page's colour (premultiplied, anti-aliased edge).
fn make_favicon(url: &str) -> Vec<u8> {
    let accent = hue_color(url);
    let mut pixels = vec![0u8; (FAVICON_SIZE * FAVICON_SIZE * 4) as usize];
    let center = FAVICON_SIZE as f32 / 2.0;
    for y in 0..FAVICON_SIZE {
        for x in 0..FAVICON_SIZE {
            let dx = x as f32 + 0.5 - center;
            let dy = y as f32 + 0.5 - center;
            let coverage = (center - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
            let i = ((y * FAVICON_SIZE + x) * 4) as usize;
            for c in 0..3 {
                pixels[i + c] = (accent[c] as f32 * coverage) as u8;
            }
            pixels[i + 3] = (255.0 * coverage) as u8;
        }
    }
    pixels
}
