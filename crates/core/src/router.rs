//! Girdi yönlendirici: mod, klavye odağı, basılı tuş/düğme takibi ve pointer kilidi.

use crate::geometry::Point;
use crate::hit::Hit;
use crate::id::{GridId, ImageKey, SurfaceId};
use crate::input::{InputMode, InputTarget, KeyEvent, Modifiers, PlatformEvent, PointerEvent};
use crate::surface::SurfaceKind;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

pub use crate::escape::EscapeKey;
use crate::escape::{DEFAULT_ESCAPE_TIMEOUT, EscapeSequence, default_sequences, is_modifier_key};

/// Linux evdev `BTN_LEFT`.
pub const BTN_LEFT: u32 = 0x110;

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    NvimInput(KeyEvent),
    NvimMouse {
        grid: GridId,
        local: Point,
        event: PointerEvent,
    },
    SurfaceKey {
        target: ImageKey,
        key: KeyEvent,
    },
    SurfacePointer {
        target: ImageKey,
        local: Point,
        event: PointerEvent,
    },
    CanvasClick {
        target: ImageKey,
        local: Point,
        button: u32,
    },
    /// Canvas'a sol tuş basıldı; tıklama mı sürükleme mi olduğu bırakınca belli olur.
    CanvasPress {
        target: ImageKey,
    },
    CanvasDrag {
        target: ImageKey,
        delta: Point,
    },
    CanvasDragEnd {
        target: ImageKey,
    },
    KeyboardFocus(Option<ImageKey>),
    ModeChanged(InputMode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyTarget {
    Neovim,
    Surface(ImageKey),
}

#[derive(Debug, Clone)]
struct PressedKey {
    evdev: u32,
    keysym: String,
    key: KeyEvent,
    target: KeyTarget,
}

#[derive(Debug, Clone)]
struct PointerGrab {
    target: InputTarget,
    last_local: Point,
    buttons: Vec<u32>,
}

/// Bu kadar piksel oynamadan basılı tuş tıklama sayılır.
const DRAG_THRESHOLD: f32 = 4.0;

/// Canvas üzerinde sol tuşla başlayan tıklama/sürükleme.
#[derive(Debug, Clone, Copy)]
struct CanvasGesture {
    target: ImageKey,
    local: Point,
    start: Point,
    last: Point,
    dragging: bool,
}

fn same_key(a_evdev: u32, a_keysym: &str, b: &KeyEvent) -> bool {
    if a_evdev != 0 || b.evdev != 0 {
        a_evdev == b.evdev
    } else {
        a_keysym == b.keysym
    }
}

fn release_route(pressed: PressedKey) -> Route {
    let mut key = pressed.key;
    key.pressed = false;
    key.repeat = false;
    match pressed.target {
        KeyTarget::Neovim => Route::NvimInput(key),
        KeyTarget::Surface(target) => Route::SurfaceKey { target, key },
    }
}

fn pointer_route(target: InputTarget, local: Point, event: PointerEvent) -> Route {
    match target {
        InputTarget::Grid(grid) => Route::NvimMouse { grid, local, event },
        InputTarget::Image(target) => Route::SurfacePointer {
            target,
            local,
            event,
        },
    }
}

#[derive(Debug, Clone)]
pub struct InputRouter {
    mode: InputMode,
    keyboard_focus: Option<ImageKey>,
    escapes: Vec<EscapeSequence>,
    escape_timeout: Duration,
    /// Uygulama odaktayken de Neovim'e giden tek tuşlar (tam ekran gibi).
    global_keys: Vec<EscapeKey>,
    /// Bir kaçış dizisinin başı olabilecek, henüz uygulamaya iletilmemiş tuş olayları.
    held: Vec<KeyEvent>,
    held_until: Option<Instant>,
    click_to_focus: bool,
    surface_kinds: HashMap<SurfaceId, SurfaceKind>,
    /// İşaretçi olaylarını kendisi alan canvas'lar; bunlarda sürükleme kaydırmaz.
    canvas_input: HashSet<SurfaceId>,
    pressed_keys: Vec<PressedKey>,
    swallowed_escapes: Vec<(u32, String)>,
    pointer_grab: Option<PointerGrab>,
    gesture: Option<CanvasGesture>,
    /// Son bilinen pencere konumu; düğme olayları konum taşımaz.
    pointer: Point,
    last_hover: Option<InputTarget>,
    pointer_inside: bool,
}

impl Default for InputRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl InputRouter {
    pub fn new() -> Self {
        Self {
            mode: InputMode::Neovim,
            keyboard_focus: None,
            escapes: default_sequences(),
            escape_timeout: DEFAULT_ESCAPE_TIMEOUT,
            global_keys: Vec::new(),
            held: Vec::new(),
            held_until: None,
            click_to_focus: true,
            surface_kinds: HashMap::new(),
            canvas_input: HashSet::new(),
            pressed_keys: Vec::new(),
            swallowed_escapes: Vec::new(),
            pointer_grab: None,
            gesture: None,
            pointer: Point::default(),
            last_hover: None,
            pointer_inside: false,
        }
    }

    pub fn with_escape_key(mut self, escape: EscapeKey) -> Self {
        self.escapes = vec![vec![escape]];
        self
    }

    pub fn set_escapes(&mut self, escapes: Vec<EscapeSequence>, timeout: Duration) {
        self.escapes = escapes;
        self.escape_timeout = timeout;
    }

    pub fn set_global_keys(&mut self, keys: Vec<EscapeKey>) {
        self.global_keys = keys;
    }

    /// Tutulan tuşların uygulamaya iletileceği an; `tick` bu anda çağrılmalı.
    pub fn escape_deadline(&self) -> Option<Instant> {
        self.held_until
    }

    /// Süresi dolan tutulmuş tuşları uygulamaya iletir.
    pub fn tick(&mut self, now: Instant) -> Vec<Route> {
        if self.held_until.is_some_and(|t| now >= t) {
            self.flush_held()
        } else {
            Vec::new()
        }
    }

    pub fn set_click_to_focus(&mut self, enabled: bool) {
        self.click_to_focus = enabled;
    }

    pub fn click_to_focus(&self) -> bool {
        self.click_to_focus
    }

    pub fn set_surface_kind(&mut self, surface: SurfaceId, kind: SurfaceKind) {
        self.surface_kinds.insert(surface, kind);
    }

    pub fn set_canvas_input(&mut self, surface: SurfaceId) {
        self.canvas_input.insert(surface);
    }

    pub fn wants_pointer(&self, surface: SurfaceId) -> bool {
        self.surface_kind(surface) == SurfaceKind::Wayland || self.canvas_input.contains(&surface)
    }

    /// Surface kapandığında veya yeniden başladığında odağı ve basılı tuş/düğmeleri temizler.
    pub fn remove_surface(&mut self, surface: SurfaceId) -> Vec<Route> {
        let mut routes = Vec::new();
        self.surface_kinds.remove(&surface);
        self.canvas_input.remove(&surface);

        let mut remaining = Vec::with_capacity(self.pressed_keys.len());
        for pressed in self.pressed_keys.drain(..) {
            if matches!(pressed.target, KeyTarget::Surface(k) if k.owner.id == surface) {
                routes.push(release_route(pressed));
            } else {
                remaining.push(pressed);
            }
        }
        self.pressed_keys = remaining;

        if let Some(grab) = self.pointer_grab.as_ref()
            && matches!(grab.target, InputTarget::Image(k) if k.owner.id == surface)
            && let Some(grab) = self.pointer_grab.take()
        {
            for button in grab.buttons {
                routes.push(pointer_route(
                    grab.target,
                    grab.last_local,
                    PointerEvent::Button {
                        button,
                        pressed: false,
                    },
                ));
            }
        }

        if self.gesture.is_some_and(|g| g.target.owner.id == surface) {
            self.gesture = None;
        }
        if matches!(self.last_hover, Some(InputTarget::Image(k)) if k.owner.id == surface) {
            self.last_hover = None;
        }

        if self.keyboard_focus.is_some_and(|k| k.owner.id == surface) {
            self.clear_held();
            self.keyboard_focus = None;
            routes.push(Route::KeyboardFocus(None));
            if self.mode == InputMode::Passthrough {
                self.mode = InputMode::Neovim;
                routes.push(Route::ModeChanged(InputMode::Neovim));
            }
        }
        routes
    }

    pub fn mode(&self) -> InputMode {
        self.mode
    }

    pub fn keyboard_focus(&self) -> Option<ImageKey> {
        self.keyboard_focus
    }

    pub fn is_pointer_grabbed(&self) -> bool {
        self.pointer_grab.is_some() || self.gesture.is_some()
    }

    /// Mod değiştirir; eski hedefteki basılı tuşlar için release üretir.
    pub fn set_mode(&mut self, mode: InputMode) -> Vec<Route> {
        let target_focus = if mode == InputMode::Neovim {
            None
        } else {
            self.keyboard_focus
        };
        self.transition_focus_and_mode(mode, target_focus)
    }

    /// Klavye odağını değiştirir; eski hedefteki basılı tuşlar için release üretir.
    pub fn set_keyboard_focus(&mut self, focus: Option<ImageKey>) -> Vec<Route> {
        self.transition_focus_and_mode(self.mode, focus)
    }

    pub fn handle(&mut self, event: &PlatformEvent, hit: Option<Hit>) -> Vec<Route> {
        self.handle_at(event, hit, Instant::now())
    }

    pub fn handle_at(
        &mut self,
        event: &PlatformEvent,
        hit: Option<Hit>,
        now: Instant,
    ) -> Vec<Route> {
        match event {
            PlatformEvent::Key(key) => {
                let mut routes = self.tick(now);
                routes.extend(self.handle_key(key, now));
                routes
            }
            PlatformEvent::Pointer(pointer) => self.handle_pointer(*pointer, hit),
            PlatformEvent::Focus(false) => self.handle_focus_lost(),
            PlatformEvent::Focus(true) => Vec::new(),
            PlatformEvent::ImeCommit(text) => {
                if self.mode == InputMode::Neovim {
                    vec![Route::NvimInput(KeyEvent {
                        evdev: 0,
                        keysym: String::new(),
                        text: Some(text.clone()),
                        modifiers: Modifiers::default(),
                        pressed: true,
                        repeat: false,
                    })]
                } else {
                    Vec::new()
                }
            }
            PlatformEvent::Modifiers(_)
            | PlatformEvent::Resize { .. }
            | PlatformEvent::CloseRequested => Vec::new(),
        }
    }

    fn surface_kind(&self, surface: SurfaceId) -> SurfaceKind {
        self.surface_kinds
            .get(&surface)
            .copied()
            .unwrap_or(SurfaceKind::Wayland)
    }

    fn release_all_keys(&mut self, routes: &mut Vec<Route>) {
        for pressed in self.pressed_keys.drain(..) {
            routes.push(release_route(pressed));
        }
    }

    fn transition_focus_and_mode(
        &mut self,
        new_mode: InputMode,
        new_focus: Option<ImageKey>,
    ) -> Vec<Route> {
        if self.mode == new_mode && self.keyboard_focus == new_focus {
            return Vec::new();
        }
        let mut routes = self.flush_held();
        self.release_all_keys(&mut routes);
        if self.keyboard_focus != new_focus {
            self.keyboard_focus = new_focus;
            routes.push(Route::KeyboardFocus(new_focus));
        }
        if self.mode != new_mode {
            self.mode = new_mode;
            routes.push(Route::ModeChanged(new_mode));
        }
        routes
    }

    fn handle_focus_lost(&mut self) -> Vec<Route> {
        let mut routes = self.flush_held();
        self.release_all_keys(&mut routes);
        self.swallowed_escapes.clear();
        if let Some(g) = self.gesture.take().filter(|g| g.dragging) {
            routes.push(Route::CanvasDragEnd { target: g.target });
        }
        if let Some(grab) = self.pointer_grab.take() {
            for button in grab.buttons {
                routes.push(pointer_route(
                    grab.target,
                    grab.last_local,
                    PointerEvent::Button {
                        button,
                        pressed: false,
                    },
                ));
            }
        }
        self.last_hover = None;
        routes
    }

    fn is_swallowed_escape(&self, key: &KeyEvent) -> bool {
        self.swallowed_escapes
            .iter()
            .any(|(evdev, keysym)| same_key(*evdev, keysym, key))
    }

    fn clear_held(&mut self) {
        self.held.clear();
        self.held_until = None;
    }

    fn flush_held(&mut self) -> Vec<Route> {
        self.held_until = None;
        let mut routes = Vec::new();
        for key in std::mem::take(&mut self.held) {
            if key.pressed {
                routes.extend(self.forward_to_surface(&key));
            } else {
                routes.extend(self.forward_release(&key));
            }
        }
        routes
    }

    fn forward_to_surface(&mut self, key: &KeyEvent) -> Option<Route> {
        let target = self.keyboard_focus?;
        self.record_pressed(key, KeyTarget::Surface(target));
        Some(Route::SurfaceKey {
            target,
            key: key.clone(),
        })
    }

    /// Bırakmayı tuşun basıldığı hedefe iletir.
    fn forward_release(&mut self, key: &KeyEvent) -> Option<Route> {
        let pos = self
            .pressed_keys
            .iter()
            .position(|p| same_key(p.evdev, &p.keysym, key))?;
        Some(match self.pressed_keys.swap_remove(pos).target {
            KeyTarget::Neovim => Route::NvimInput(key.clone()),
            KeyTarget::Surface(target) => Route::SurfaceKey {
                target,
                key: key.clone(),
            },
        })
    }

    fn is_held_down(&self, key: &KeyEvent) -> bool {
        self.held
            .iter()
            .rfind(|h| same_key(h.evdev, &h.keysym, key))
            .is_some_and(|h| h.pressed)
    }

    fn swallow_release(&mut self, key: &KeyEvent) {
        if !self.is_swallowed_escape(key) {
            self.swallowed_escapes.push((key.evdev, key.keysym.clone()));
        }
    }

    fn passthrough_press(&mut self, key: &KeyEvent, now: Instant) -> Vec<Route> {
        let mut routes = Vec::new();
        loop {
            let typed: Vec<&KeyEvent> = self.held.iter().filter(|h| h.pressed).collect();
            let count = typed.len();
            // Şimdiye kadar tutulan tuşlarla başlayan diziler.
            let candidates: Vec<&EscapeSequence> = self
                .escapes
                .iter()
                .filter(|seq| {
                    seq.len() > count && seq.iter().zip(&typed).all(|(want, got)| want.matches(got))
                })
                .collect();
            let matching = || candidates.iter().filter(|seq| seq[count].matches(key));

            if matching().any(|seq| seq.len() == count + 1) {
                let down: Vec<KeyEvent> = self
                    .held
                    .iter()
                    .filter(|h| h.pressed && self.is_held_down(h))
                    .cloned()
                    .collect();
                self.clear_held();
                for pressed in down.iter().chain([key]) {
                    self.swallow_release(pressed);
                }
                routes.extend(self.transition_focus_and_mode(InputMode::Neovim, None));
                return routes;
            }
            if matching().next().is_some() {
                self.held.push(key.clone());
                self.held_until = Some(now + self.escape_timeout);
                return routes;
            }
            // Dizinin sıradaki tuşu değiştirici istiyorsa (ör. <C-x><C-c>) Ctrl'e basmak bozmaz.
            let modifier_expected = is_modifier_key(&key.keysym)
                && candidates
                    .iter()
                    .any(|seq| seq[count].modifiers != Modifiers::default());
            if self.held.is_empty() || modifier_expected {
                routes.extend(self.forward_to_surface(key));
                return routes;
            }
            // Dizi bozuldu: tutulanları sırayla ilet, bu tuşu baştan değerlendir.
            routes.extend(self.flush_held());
        }
    }

    fn handle_key(&mut self, key: &KeyEvent, now: Instant) -> Vec<Route> {
        if key.pressed {
            if key.repeat {
                if self.is_swallowed_escape(key) {
                    return Vec::new();
                }
                if self.mode == InputMode::Passthrough {
                    // Wayland istemcisi tekrarı kendi üretir; canvas üreticisinin tekrarı yok.
                    return match self.keyboard_focus {
                        Some(target)
                            if self.surface_kind(target.owner.id) == SurfaceKind::Canvas
                                && !self.is_held_down(key) =>
                        {
                            vec![Route::SurfaceKey {
                                target,
                                key: key.clone(),
                            }]
                        }
                        _ => Vec::new(),
                    };
                }
                if self.pressed_keys.iter().any(|p| {
                    same_key(p.evdev, &p.keysym, key) && matches!(p.target, KeyTarget::Surface(_))
                }) {
                    return Vec::new();
                }
                return vec![Route::NvimInput(key.clone())];
            }

            if self.mode == InputMode::Passthrough {
                if self.global_keys.iter().any(|want| want.matches(key)) {
                    let mut routes = self.flush_held();
                    self.record_pressed(key, KeyTarget::Neovim);
                    routes.push(Route::NvimInput(key.clone()));
                    return routes;
                }
                return self.passthrough_press(key, now);
            }

            self.record_pressed(key, KeyTarget::Neovim);
            return vec![Route::NvimInput(key.clone())];
        }

        // Tuş bırakma: önce yutulan kaçış tuşunu kontrol et, sonra basıldığı hedefe ilet.
        if let Some(pos) = self
            .swallowed_escapes
            .iter()
            .position(|(evdev, keysym)| same_key(*evdev, keysym, key))
        {
            self.swallowed_escapes.swap_remove(pos);
            return Vec::new();
        }

        if self.is_held_down(key) {
            self.held.push(key.clone());
            return Vec::new();
        }
        self.forward_release(key).into_iter().collect()
    }

    fn record_pressed(&mut self, key: &KeyEvent, target: KeyTarget) {
        self.pressed_keys
            .retain(|p| !same_key(p.evdev, &p.keysym, key));
        self.pressed_keys.push(PressedKey {
            evdev: key.evdev,
            keysym: key.keysym.clone(),
            key: key.clone(),
            target,
        });
    }

    fn handle_pointer(&mut self, event: PointerEvent, hit: Option<Hit>) -> Vec<Route> {
        let mut routes = Vec::new();
        match event {
            PointerEvent::Motion { position } => {
                self.pointer = position;
                self.pointer_inside = true;
            }
            PointerEvent::Scroll { .. } | PointerEvent::Button { pressed: true, .. } => {
                self.pointer_inside = true;
            }
            PointerEvent::Leave => {
                self.pointer_inside = false;
            }
            PointerEvent::Button { pressed: false, .. } => {}
        }
        if let Some(mut g) = self.gesture {
            match event {
                PointerEvent::Motion { position } => {
                    let from_start = Point {
                        x: position.x - g.start.x,
                        y: position.y - g.start.y,
                    };
                    g.dragging |= from_start.x.hypot(from_start.y) >= DRAG_THRESHOLD;
                    if g.dragging {
                        routes.push(Route::CanvasDrag {
                            target: g.target,
                            delta: Point {
                                x: position.x - g.last.x,
                                y: position.y - g.last.y,
                            },
                        });
                        g.last = position;
                    }
                    self.gesture = Some(g);
                    return routes;
                }
                PointerEvent::Button {
                    button: BTN_LEFT,
                    pressed: false,
                } => {
                    self.gesture = None;
                    routes.push(if g.dragging {
                        Route::CanvasDragEnd { target: g.target }
                    } else {
                        Route::CanvasClick {
                            target: g.target,
                            local: g.local,
                            button: BTN_LEFT,
                        }
                    });
                    return routes;
                }
                PointerEvent::Button { .. } | PointerEvent::Leave => return routes,
                PointerEvent::Scroll { .. } => {}
            }
        }
        match event {
            PointerEvent::Button {
                button,
                pressed: true,
            } => {
                if let Some(grab) = &mut self.pointer_grab {
                    if let Some(h) = hit
                        && h.target == grab.target
                    {
                        grab.last_local = h.local;
                    }
                    if !grab.buttons.contains(&button) {
                        grab.buttons.push(button);
                    }
                    routes.push(pointer_route(grab.target, grab.last_local, event));
                    return routes;
                }

                let Some(hit) = hit else {
                    return routes;
                };
                match hit.target {
                    InputTarget::Image(key) => {
                        match self.surface_kind(key.owner.id) {
                            SurfaceKind::Wayland => {
                                if self.click_to_focus && button == BTN_LEFT {
                                    routes.extend(self.transition_focus_and_mode(
                                        InputMode::Passthrough,
                                        Some(key),
                                    ));
                                }
                                self.pointer_grab = Some(PointerGrab {
                                    target: hit.target,
                                    last_local: hit.local,
                                    buttons: vec![button],
                                });
                                routes.push(Route::SurfacePointer {
                                    target: key,
                                    local: hit.local,
                                    event,
                                });
                            }
                            SurfaceKind::Canvas if self.canvas_input.contains(&key.owner.id) => {
                                if self.click_to_focus
                                    && button == BTN_LEFT
                                    && self.keyboard_focus != Some(key)
                                {
                                    routes.extend(
                                        self.transition_focus_and_mode(InputMode::Neovim, None),
                                    );
                                }
                                self.pointer_grab = Some(PointerGrab {
                                    target: hit.target,
                                    last_local: hit.local,
                                    buttons: vec![button],
                                });
                                routes.push(Route::SurfacePointer {
                                    target: key,
                                    local: hit.local,
                                    event,
                                });
                            }
                            SurfaceKind::Canvas if button == BTN_LEFT => {
                                // İçine girilmiş canvas'a tıklamak kullanıcıyı dışarı atmaz.
                                if self.click_to_focus && self.keyboard_focus != Some(key) {
                                    routes.extend(
                                        self.transition_focus_and_mode(InputMode::Neovim, None),
                                    );
                                }
                                self.gesture = Some(CanvasGesture {
                                    target: key,
                                    local: hit.local,
                                    start: self.pointer,
                                    last: self.pointer,
                                    dragging: false,
                                });
                                routes.push(Route::CanvasPress { target: key });
                            }
                            SurfaceKind::Canvas => routes.push(Route::CanvasClick {
                                target: key,
                                local: hit.local,
                                button,
                            }),
                        }
                    }
                    InputTarget::Grid(grid) => {
                        if self.click_to_focus && button == BTN_LEFT {
                            routes.extend(self.transition_focus_and_mode(InputMode::Neovim, None));
                        }
                        self.pointer_grab = Some(PointerGrab {
                            target: hit.target,
                            last_local: hit.local,
                            buttons: vec![button],
                        });
                        routes.push(Route::NvimMouse {
                            grid,
                            local: hit.local,
                            event,
                        });
                    }
                }
            }
            PointerEvent::Button {
                button,
                pressed: false,
            } => {
                if let Some(grab) = &mut self.pointer_grab {
                    if let Some(h) = hit
                        && h.target == grab.target
                    {
                        grab.last_local = h.local;
                    }
                    grab.buttons.retain(|b| *b != button);
                    let target = grab.target;
                    let local = grab.last_local;
                    let ungrabbed = grab.buttons.is_empty();
                    if ungrabbed {
                        self.pointer_grab = None;
                    }
                    routes.push(pointer_route(target, local, event));
                    if ungrabbed && !self.pointer_inside {
                        if let InputTarget::Image(key) = target
                            && self.wants_pointer(key.owner.id)
                        {
                            routes.push(Route::SurfacePointer {
                                target: key,
                                local: Point::default(),
                                event: PointerEvent::Leave,
                            });
                        }
                        self.last_hover = None;
                    } else if ungrabbed
                        && let InputTarget::Image(key) = target
                        && self.canvas_input.contains(&key.owner.id)
                        && hit.map(|h| h.target) != Some(InputTarget::Image(key))
                    {
                        routes.push(Route::SurfacePointer {
                            target: key,
                            local: Point::default(),
                            event: PointerEvent::Leave,
                        });
                        self.last_hover = hit.map(|h| h.target);
                    }
                }
            }
            PointerEvent::Motion { .. } | PointerEvent::Scroll { .. } => {
                if let Some(grab) = &mut self.pointer_grab {
                    if let Some(h) = hit
                        && h.target == grab.target
                    {
                        grab.last_local = h.local;
                    }
                    routes.push(pointer_route(grab.target, grab.last_local, event));
                } else if let Some(h) = hit {
                    // Compositor'ı olmayan canvas'a ayrılma bilgisi buradan gider.
                    if let Some(InputTarget::Image(prev)) = self.last_hover
                        && self.canvas_input.contains(&prev.owner.id)
                        && h.target != InputTarget::Image(prev)
                    {
                        routes.push(Route::SurfacePointer {
                            target: prev,
                            local: Point::default(),
                            event: PointerEvent::Leave,
                        });
                    }
                    self.last_hover = Some(h.target);
                    match h.target {
                        InputTarget::Grid(grid) => routes.push(Route::NvimMouse {
                            grid,
                            local: h.local,
                            event,
                        }),
                        InputTarget::Image(key) => {
                            if self.wants_pointer(key.owner.id) {
                                routes.push(Route::SurfacePointer {
                                    target: key,
                                    local: h.local,
                                    event,
                                });
                            }
                        }
                    }
                } else if let Some(InputTarget::Image(prev)) = self.last_hover.take()
                    && self.canvas_input.contains(&prev.owner.id)
                {
                    routes.push(Route::SurfacePointer {
                        target: prev,
                        local: Point::default(),
                        event: PointerEvent::Leave,
                    });
                } else {
                    self.last_hover = None;
                }
            }
            PointerEvent::Leave => {
                if self.pointer_grab.is_some() {
                    return routes;
                }
                let target = hit.map(|h| h.target).or(self.last_hover.take());
                if let Some(target) = target {
                    let local = hit.map(|h| h.local).unwrap_or_default();
                    match target {
                        InputTarget::Grid(grid) => {
                            routes.push(Route::NvimMouse { grid, local, event })
                        }
                        InputTarget::Image(key) => {
                            if self.wants_pointer(key.owner.id) {
                                routes.push(Route::SurfacePointer {
                                    target: key,
                                    local,
                                    event,
                                });
                            }
                        }
                    }
                }
            }
        }
        routes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::{PartId, SurfaceRef};

    fn img_key(id: u64) -> ImageKey {
        ImageKey {
            owner: SurfaceRef {
                id: SurfaceId(id),
                generation: 1,
            },
            part: PartId(0),
        }
    }

    fn key_event(
        evdev: u32,
        keysym: &str,
        modifiers: Modifiers,
        pressed: bool,
        repeat: bool,
    ) -> KeyEvent {
        KeyEvent {
            evdev,
            keysym: keysym.to_owned(),
            text: None,
            modifiers,
            pressed,
            repeat,
        }
    }

    fn left_click(pressed: bool) -> PlatformEvent {
        PlatformEvent::Pointer(PointerEvent::Button {
            button: BTN_LEFT,
            pressed,
        })
    }

    #[test]
    fn click_to_focus_switches_between_wayland_and_grid_and_releases_keys() {
        let mut router = InputRouter::new();
        let surf = img_key(1);
        let grid = GridId(2);
        let surf_hit = Some(Hit {
            target: InputTarget::Image(surf),
            local: Point { x: 10.0, y: 20.0 },
        });
        let grid_hit = Some(Hit {
            target: InputTarget::Grid(grid),
            local: Point { x: 1.5, y: 2.5 },
        });

        let a_down = key_event(30, "a", Modifiers::default(), true, false);
        assert_eq!(
            router.handle(&PlatformEvent::Key(a_down.clone()), None),
            vec![Route::NvimInput(a_down.clone())]
        );

        // Wayland surface'e sol tık: Neovim'deki basılı tuşu bırak, passthrough'a geç.
        let routes = router.handle(&left_click(true), surf_hit);
        assert_eq!(router.mode(), InputMode::Passthrough);
        assert_eq!(router.keyboard_focus(), Some(surf));
        let mut a_up = a_down;
        a_up.pressed = false;
        assert_eq!(routes[0], Route::NvimInput(a_up));
        assert_eq!(routes[1], Route::KeyboardFocus(Some(surf)));
        assert_eq!(routes[2], Route::ModeChanged(InputMode::Passthrough));
        assert!(matches!(routes[3], Route::SurfacePointer { target, .. } if target == surf));

        // Bırakma grid üzerinde olsa bile basıldığı surface'e gider.
        let up_routes = router.handle(&left_click(false), grid_hit);
        assert_eq!(
            up_routes,
            vec![Route::SurfacePointer {
                target: surf,
                local: Point { x: 10.0, y: 20.0 },
                event: PointerEvent::Button {
                    button: BTN_LEFT,
                    pressed: false,
                },
            }]
        );
        assert!(!router.is_pointer_grabbed());

        // Passthrough'ta surface'te tuş bas, repeat gitmesin.
        let b_down = key_event(48, "b", Modifiers::default(), true, false);
        let b_rep = key_event(48, "b", Modifiers::default(), true, true);
        assert_eq!(
            router.handle(&PlatformEvent::Key(b_down.clone()), None),
            vec![Route::SurfaceKey {
                target: surf,
                key: b_down.clone(),
            }]
        );
        assert!(router.handle(&PlatformEvent::Key(b_rep), None).is_empty());

        // Metin grid'ine tık: basılı 'b' surface'te bırakılır, Neovim moduna dönülür.
        let mut b_up = b_down;
        b_up.pressed = false;
        let back = router.handle(&left_click(true), grid_hit);
        assert_eq!(router.mode(), InputMode::Neovim);
        assert_eq!(router.keyboard_focus(), None);
        assert_eq!(
            back[0],
            Route::SurfaceKey {
                target: surf,
                key: b_up
            }
        );
        assert_eq!(back[1], Route::KeyboardFocus(None));
        assert_eq!(back[2], Route::ModeChanged(InputMode::Neovim));
        assert!(matches!(
            back[3],
            Route::NvimMouse {
                grid: GridId(2),
                ..
            }
        ));
    }

    #[test]
    fn escape_key_swallows_press_repeat_and_release_even_after_ctrl_released() {
        let mut router = InputRouter::new();
        let surf = img_key(2);
        router.handle(
            &left_click(true),
            Some(Hit {
                target: InputTarget::Image(surf),
                local: Point::default(),
            }),
        );
        router.handle(&left_click(false), None);

        let ctrl = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        let esc_down = key_event(43, "backslash", ctrl, true, false);
        let esc_rep = key_event(43, "backslash", ctrl, true, true);
        let esc_up_no_ctrl = key_event(43, "backslash", Modifiers::default(), false, false);

        // Neovim moduna geçilir, escape basması iletilmez.
        assert_eq!(
            router.handle(&PlatformEvent::Key(esc_down.clone()), None),
            vec![
                Route::KeyboardFocus(None),
                Route::ModeChanged(InputMode::Neovim),
            ]
        );
        assert!(router.handle(&PlatformEvent::Key(esc_rep), None).is_empty());
        assert!(
            router
                .handle(&PlatformEvent::Key(esc_up_no_ctrl), None)
                .is_empty()
        );

        // Neovim modundayken aynı tuş Neovim'e iletilir.
        assert_eq!(
            router.handle(&PlatformEvent::Key(esc_down.clone()), None),
            vec![Route::NvimInput(esc_down)]
        );
    }

    #[test]
    fn custom_escape_host_focus_loss_and_canvas_click() {
        let custom = EscapeKey {
            keysym: "F12".to_owned(),
            modifiers: Modifiers::default(),
        };
        let mut router = InputRouter::new().with_escape_key(custom);
        let wayland = img_key(1);
        let canvas = img_key(2);
        router.set_surface_kind(canvas.owner.id, SurfaceKind::Canvas);

        // Passthrough'a gir ve bir tuş ile bir düğme basılı bırak.
        router.handle(
            &left_click(true),
            Some(Hit {
                target: InputTarget::Image(wayland),
                local: Point { x: 5.0, y: 6.0 },
            }),
        );
        let c_down = key_event(46, "c", Modifiers::default(), true, false);
        router.handle(&PlatformEvent::Key(c_down.clone()), None);

        // Host odağı kaybolunca hem tuş hem düğme bırakılır.
        let lost = router.handle(&PlatformEvent::Focus(false), None);
        let mut c_up = c_down;
        c_up.pressed = false;
        assert_eq!(
            lost,
            vec![
                Route::SurfaceKey {
                    target: wayland,
                    key: c_up,
                },
                Route::SurfacePointer {
                    target: wayland,
                    local: Point { x: 5.0, y: 6.0 },
                    event: PointerEvent::Button {
                        button: BTN_LEFT,
                        pressed: false,
                    },
                },
            ]
        );
        assert!(!router.is_pointer_grabbed());

        // Özel kaçış tuşu F12 passthrough'tan çıkar.
        let f12 = key_event(88, "F12", Modifiers::default(), true, false);
        assert_eq!(
            router.handle(&PlatformEvent::Key(f12), None),
            vec![
                Route::KeyboardFocus(None),
                Route::ModeChanged(InputMode::Neovim),
            ]
        );

        // Canvas tıklaması passthrough'a geçmez, CanvasClick üretir.
        let press = router.handle(
            &left_click(true),
            Some(Hit {
                target: InputTarget::Image(canvas),
                local: Point { x: 40.0, y: 50.0 },
            }),
        );
        assert_eq!(router.mode(), InputMode::Neovim);
        assert_eq!(press, vec![Route::CanvasPress { target: canvas }]);
        assert_eq!(
            router.handle(&left_click(false), None),
            vec![Route::CanvasClick {
                target: canvas,
                local: Point { x: 40.0, y: 50.0 },
                button: BTN_LEFT,
            }]
        );
    }

    #[test]
    fn click_to_focus_disabled_keeps_mode_and_key_release_follows_press_target() {
        let mut router = InputRouter::new();
        router.set_click_to_focus(false);
        let surf = img_key(5);
        let routes = router.handle(
            &left_click(true),
            Some(Hit {
                target: InputTarget::Image(surf),
                local: Point { x: 3.0, y: 4.0 },
            }),
        );
        assert_eq!(router.mode(), InputMode::Neovim);
        assert!(matches!(routes[0], Route::SurfacePointer { .. }));

        // Manuel mod/odak geçişi.
        router.set_keyboard_focus(Some(surf));
        router.set_mode(InputMode::Passthrough);
        let k_down = key_event(31, "s", Modifiers::default(), true, false);
        let k_up = key_event(31, "s", Modifiers::default(), false, false);
        router.handle(&PlatformEvent::Key(k_down), None);
        // Farklı bir hit verilse bile bırakma basıldığı surface'e gider.
        let rel = router.handle(
            &PlatformEvent::Key(k_up.clone()),
            Some(Hit {
                target: InputTarget::Grid(GridId(2)),
                local: Point::default(),
            }),
        );
        assert_eq!(
            rel,
            vec![Route::SurfaceKey {
                target: surf,
                key: k_up,
            }]
        );
    }

    #[test]
    fn remove_surface_releases_keys_buttons_and_exits_passthrough() {
        let mut router = InputRouter::new();
        let surf = img_key(9);
        router.handle(
            &left_click(true),
            Some(Hit {
                target: InputTarget::Image(surf),
                local: Point { x: 2.0, y: 3.0 },
            }),
        );
        let d_down = key_event(32, "d", Modifiers::default(), true, false);
        router.handle(&PlatformEvent::Key(d_down.clone()), None);

        let routes = router.remove_surface(surf.owner.id);
        let mut d_up = d_down;
        d_up.pressed = false;
        assert_eq!(
            routes,
            vec![
                Route::SurfaceKey {
                    target: surf,
                    key: d_up,
                },
                Route::SurfacePointer {
                    target: surf,
                    local: Point { x: 2.0, y: 3.0 },
                    event: PointerEvent::Button {
                        button: BTN_LEFT,
                        pressed: false,
                    },
                },
                Route::KeyboardFocus(None),
                Route::ModeChanged(InputMode::Neovim),
            ]
        );
        assert_eq!(router.mode(), InputMode::Neovim);
        assert_eq!(router.keyboard_focus(), None);
        assert!(!router.is_pointer_grabbed());
    }

    #[test]
    fn ime_commit_and_pointer_leave() {
        let mut router = InputRouter::new();
        let surf = img_key(3);
        assert_eq!(
            router.handle(&PlatformEvent::ImeCommit("çğı".to_owned()), None),
            vec![Route::NvimInput(KeyEvent {
                evdev: 0,
                keysym: String::new(),
                text: Some("çğı".to_owned()),
                modifiers: Modifiers::default(),
                pressed: true,
                repeat: false,
            })]
        );

        let motion = PlatformEvent::Pointer(PointerEvent::Motion {
            position: Point { x: 4.0, y: 5.0 },
        });
        router.handle(
            &motion,
            Some(Hit {
                target: InputTarget::Image(surf),
                local: Point { x: 4.0, y: 5.0 },
            }),
        );
        assert_eq!(
            router.handle(&PlatformEvent::Pointer(PointerEvent::Leave), None),
            vec![Route::SurfacePointer {
                target: surf,
                local: Point::default(),
                event: PointerEvent::Leave,
            }]
        );
    }

    fn passthrough_router() -> (InputRouter, ImageKey) {
        let mut router = InputRouter::new();
        let surf = img_key(2);
        router.set_keyboard_focus(Some(surf));
        router.set_mode(InputMode::Passthrough);
        (router, surf)
    }

    fn esc(pressed: bool) -> KeyEvent {
        key_event(1, "Escape", Modifiers::default(), pressed, false)
    }

    fn press(router: &mut InputRouter, key: KeyEvent, now: Instant) -> Vec<Route> {
        router.handle_at(&PlatformEvent::Key(key), None, now)
    }

    fn surface_keys(routes: &[Route]) -> Vec<(String, bool)> {
        routes
            .iter()
            .filter_map(|r| match r {
                Route::SurfaceKey { key, .. } => Some((key.keysym.clone(), key.pressed)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn double_escape_leaves_without_reaching_the_app() {
        let (mut router, _) = passthrough_router();
        let t = Instant::now();
        assert!(press(&mut router, esc(true), t).is_empty());
        assert!(press(&mut router, esc(false), t).is_empty());
        let out = press(&mut router, esc(true), t + Duration::from_millis(100));
        assert_eq!(
            out,
            vec![
                Route::KeyboardFocus(None),
                Route::ModeChanged(InputMode::Neovim)
            ]
        );
        assert!(press(&mut router, esc(false), t).is_empty());
        assert_eq!(router.escape_deadline(), None);
        // Artık Neovim modunda: Esc Neovim'e gider.
        assert_eq!(
            press(&mut router, esc(true), t),
            vec![Route::NvimInput(esc(true))]
        );
    }

    #[test]
    fn single_escape_is_delivered_after_timeout() {
        let (mut router, _) = passthrough_router();
        let t = Instant::now();
        press(&mut router, esc(true), t);
        press(&mut router, esc(false), t);
        let deadline = router.escape_deadline().unwrap();
        assert!(router.tick(deadline - Duration::from_millis(1)).is_empty());
        let out = router.tick(deadline);
        assert_eq!(
            surface_keys(&out),
            vec![("Escape".to_owned(), true), ("Escape".to_owned(), false)]
        );
        // Süre dolduktan sonraki Esc yeni bir dizidir.
        assert!(press(&mut router, esc(true), deadline).is_empty());
        assert_eq!(router.mode(), InputMode::Passthrough);
    }

    #[test]
    fn another_key_flushes_held_escape_first() {
        let (mut router, _) = passthrough_router();
        let t = Instant::now();
        press(&mut router, esc(true), t);
        press(&mut router, esc(false), t);
        // vim'de Esc ardından ':' : Shift, Esc'ten önce uygulamaya ulaşmamalı.
        let shift = key_event(42, "Shift_L", Modifiers::default(), true, false);
        let out = press(&mut router, shift, t);
        assert_eq!(
            surface_keys(&out),
            vec![
                ("Escape".to_owned(), true),
                ("Escape".to_owned(), false),
                ("Shift_L".to_owned(), true)
            ]
        );
        assert_eq!(router.mode(), InputMode::Passthrough);
    }

    #[test]
    fn held_escape_is_released_on_host_focus_loss() {
        let (mut router, _) = passthrough_router();
        press(&mut router, esc(true), Instant::now());
        let out = router.handle(&PlatformEvent::Focus(false), None);
        assert_eq!(
            surface_keys(&out),
            vec![("Escape".to_owned(), true), ("Escape".to_owned(), false)]
        );
        assert_eq!(router.escape_deadline(), None);
    }

    fn motion(x: f32, y: f32) -> PlatformEvent {
        PlatformEvent::Pointer(PointerEvent::Motion {
            position: Point { x, y },
        })
    }

    #[test]
    fn canvas_press_becomes_click_or_drag() {
        let mut router = InputRouter::new();
        let canvas = img_key(4);
        router.set_surface_kind(canvas.owner.id, SurfaceKind::Canvas);
        let hit = Some(Hit {
            target: InputTarget::Image(canvas),
            local: Point { x: 10.0, y: 20.0 },
        });

        router.handle(&motion(100.0, 100.0), hit);
        assert_eq!(
            router.handle(&left_click(true), hit),
            vec![Route::CanvasPress { target: canvas }]
        );
        // Eşik altı titreme tıklamayı bozmaz.
        assert!(router.handle(&motion(101.0, 101.0), hit).is_empty());
        assert_eq!(
            router.handle(&left_click(false), hit),
            vec![Route::CanvasClick {
                target: canvas,
                local: Point { x: 10.0, y: 20.0 },
                button: BTN_LEFT,
            }]
        );

        router.handle(&motion(100.0, 100.0), hit);
        router.handle(&left_click(true), hit);
        let drag = |x, y| Route::CanvasDrag {
            target: canvas,
            delta: Point { x, y },
        };
        assert_eq!(
            router.handle(&motion(100.0, 90.0), hit),
            vec![drag(0.0, -10.0)]
        );
        // Pencerenin dışına çıkınca da sürer.
        assert_eq!(
            router.handle(&motion(97.0, 50.0), None),
            vec![drag(-3.0, -40.0)]
        );
        assert_eq!(
            router.handle(&left_click(false), None),
            vec![Route::CanvasDragEnd { target: canvas }]
        );
    }

    #[test]
    fn focused_canvas_receives_keys_and_repeats() {
        let (mut router, canvas) = passthrough_router();
        router.set_surface_kind(canvas.owner.id, SurfaceKind::Canvas);
        let none = Modifiers::default();
        for repeat in [false, true] {
            let down = key_event(108, "Down", none, true, repeat);
            assert_eq!(
                router.handle(&PlatformEvent::Key(down.clone()), None),
                vec![Route::SurfaceKey {
                    target: canvas,
                    key: down
                }]
            );
        }
        let now = Instant::now();
        press(&mut router, esc(true), now);
        press(&mut router, esc(false), now);
        press(&mut router, esc(true), now);
        assert_eq!(router.mode(), InputMode::Neovim);
    }

    #[test]
    fn global_key_reaches_neovim_from_passthrough() {
        let mut router = InputRouter::new();
        router.set_mode(InputMode::Passthrough);
        router.set_keyboard_focus(Some(img_key(1)));
        router.set_global_keys(crate::escape::parse_sequence("<F11>").unwrap());
        for pressed in [true, false] {
            let key = key_event(87, "F11", Modifiers::default(), pressed, false);
            assert_eq!(
                router.handle(&PlatformEvent::Key(key.clone()), None),
                vec![Route::NvimInput(key)]
            );
            assert_eq!(router.mode(), InputMode::Passthrough);
        }
    }

    #[test]
    fn input_canvas_gets_pointer_events_instead_of_pan_gestures() {
        let mut router = InputRouter::new();
        let canvas = img_key(5);
        router.set_surface_kind(canvas.owner.id, SurfaceKind::Canvas);
        router.set_canvas_input(canvas.owner.id);
        let hit = |x, y| {
            Some(Hit {
                target: InputTarget::Image(canvas),
                local: Point { x, y },
            })
        };
        let motion = |x| {
            PlatformEvent::Pointer(PointerEvent::Motion {
                position: Point { x, y: 0.0 },
            })
        };
        let surface = |local, event| Route::SurfacePointer {
            target: canvas,
            local,
            event,
        };
        let at = |x| Point { x, y: 0.0 };

        let PlatformEvent::Pointer(down) = left_click(true) else {
            unreachable!()
        };
        assert_eq!(
            router.handle(&left_click(true), hit(1.0, 0.0)),
            vec![surface(at(1.0), down)]
        );
        let routes = router.handle(&motion(50.0), hit(50.0, 0.0));
        let PlatformEvent::Pointer(moved) = motion(50.0) else {
            unreachable!()
        };
        assert_eq!(routes, vec![surface(at(50.0), moved)]);
        let PlatformEvent::Pointer(up) = left_click(false) else {
            unreachable!()
        };
        assert_eq!(
            router.handle(&left_click(false), hit(50.0, 0.0)),
            vec![surface(at(50.0), up)]
        );
        assert_eq!(router.mode(), InputMode::Neovim);

        // Canvas'tan grid'e geçince ayrılma bildirilir.
        router.handle(&motion(51.0), hit(51.0, 0.0));
        let grid = Some(Hit {
            target: InputTarget::Grid(GridId(2)),
            local: at(1.0),
        });
        let routes = router.handle(&motion(900.0), grid);
        assert_eq!(routes[0], surface(Point::default(), PointerEvent::Leave));

        router.remove_surface(canvas.owner.id);
        assert!(!router.canvas_input.contains(&canvas.owner.id));
    }

    #[test]
    fn input_canvas_leave_on_motion_to_empty_area() {
        let mut router = InputRouter::new();
        let canvas = img_key(6);
        router.set_surface_kind(canvas.owner.id, SurfaceKind::Canvas);
        router.set_canvas_input(canvas.owner.id);
        let hit = Some(Hit {
            target: InputTarget::Image(canvas),
            local: Point { x: 10.0, y: 10.0 },
        });
        let motion = |x| {
            PlatformEvent::Pointer(PointerEvent::Motion {
                position: Point { x, y: 10.0 },
            })
        };
        let leave = Route::SurfacePointer {
            target: canvas,
            local: Point::default(),
            event: PointerEvent::Leave,
        };

        let PlatformEvent::Pointer(entered) = motion(10.0) else {
            unreachable!()
        };
        assert_eq!(
            router.handle(&motion(10.0), hit),
            vec![Route::SurfacePointer {
                target: canvas,
                local: Point { x: 10.0, y: 10.0 },
                event: entered,
            }]
        );
        assert_eq!(router.handle(&motion(500.0), None), vec![leave]);
        assert!(router.handle(&motion(510.0), None).is_empty());
    }

    #[test]
    fn input_canvas_leave_deferred_until_ungrab_outside_window() {
        let mut router = InputRouter::new();
        let canvas = img_key(7);
        router.set_surface_kind(canvas.owner.id, SurfaceKind::Canvas);
        router.set_canvas_input(canvas.owner.id);
        let hit = Some(Hit {
            target: InputTarget::Image(canvas),
            local: Point { x: 4.0, y: 5.0 },
        });
        let motion = |x| {
            PlatformEvent::Pointer(PointerEvent::Motion {
                position: Point { x, y: 5.0 },
            })
        };
        let surface = |local, event| Route::SurfacePointer {
            target: canvas,
            local,
            event,
        };
        let at = Point { x: 4.0, y: 5.0 };

        router.handle(&motion(4.0), hit);
        let PlatformEvent::Pointer(down) = left_click(true) else {
            unreachable!()
        };
        assert_eq!(
            router.handle(&left_click(true), hit),
            vec![surface(at, down)]
        );
        assert!(
            router
                .handle(&PlatformEvent::Pointer(PointerEvent::Leave), None)
                .is_empty()
        );
        let PlatformEvent::Pointer(up) = left_click(false) else {
            unreachable!()
        };
        assert_eq!(
            router.handle(&left_click(false), None),
            vec![
                surface(at, up),
                surface(Point::default(), PointerEvent::Leave)
            ]
        );
        assert!(router.handle(&motion(900.0), None).is_empty());
    }

    #[test]
    fn input_canvas_leave_on_ungrab_over_other_target() {
        let mut router = InputRouter::new();
        let canvas = img_key(8);
        router.set_surface_kind(canvas.owner.id, SurfaceKind::Canvas);
        router.set_canvas_input(canvas.owner.id);
        let hit = Some(Hit {
            target: InputTarget::Image(canvas),
            local: Point { x: 2.0, y: 3.0 },
        });
        let grid = Some(Hit {
            target: InputTarget::Grid(GridId(3)),
            local: Point { x: 1.0, y: 1.0 },
        });
        let surface = |local, event| Route::SurfacePointer {
            target: canvas,
            local,
            event,
        };
        let at = Point { x: 2.0, y: 3.0 };

        router.handle(&left_click(true), hit);
        let PlatformEvent::Pointer(up) = left_click(false) else {
            unreachable!()
        };
        assert_eq!(
            router.handle(&left_click(false), grid),
            vec![
                surface(at, up),
                surface(Point::default(), PointerEvent::Leave)
            ]
        );
    }
}
