//! Smithay compositor durumu ve tüm protokol handler uygulamaları.

use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::net::UnixListener,
    path::PathBuf,
    sync::Arc,
    time::Instant,
};

use calloop::RegistrationToken;
use nvgui_core::{
    frame::CpuFrame,
    geometry::{Point, Rect, Size},
    id::{ImageKey, PartId, SurfaceRef},
    input::{KeyEvent, PointerEvent},
};
use smithay::{
    backend::input::{Axis, AxisSource, ButtonState, KeyState},
    delegate_compositor, delegate_cursor_shape, delegate_data_device, delegate_output,
    delegate_seat, delegate_viewporter, delegate_xdg_decoration, delegate_xdg_shell,
    input::{
        Seat, SeatHandler, SeatState,
        keyboard::{FilterResult, KeyboardHandle, Keycode, XkbConfig},
        pointer::{AxisFrame, ButtonEvent, CursorImageStatus, MotionEvent, PointerHandle},
    },
    output::{Mode as OutputMode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        wayland_protocols::xdg::{
            decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode,
            shell::server::xdg_toplevel,
        },
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, Resource, WEnum,
            backend::{ClientData, ClientId, DisconnectReason, ObjectId},
            delegate_dispatch, delegate_global_dispatch,
            protocol::{
                wl_buffer::WlBuffer,
                wl_callback::WlCallback,
                wl_seat::WlSeat,
                wl_shm::{self, WlShm},
                wl_shm_pool::{self, WlShmPool},
                wl_surface::WlSurface,
            },
        },
    },
    utils::{Logical, Point as SmPoint, SERIAL_COUNTER, Serial, Size as SmSize, Transform},
    wayland::{
        buffer::BufferHandler,
        compositor::{
            BufferAssignment, CompositorClientState, CompositorHandler, CompositorState,
            SubsurfaceCachedState, SurfaceAttributes, SurfaceData, TraversalAction, get_parent,
            with_states, with_surface_tree_upward,
        },
        cursor_shape::CursorShapeManagerState,
        output::{OutputHandler, OutputManagerState},
        selection::{
            SelectionHandler,
            data_device::{
                ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
            },
        },
        shell::xdg::{
            PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface,
            XdgPopupSurfaceData, XdgShellHandler, XdgShellState, XdgToplevelSurfaceData,
            decoration::{XdgDecorationHandler, XdgDecorationState},
        },
        shm::{ShmBufferUserData, ShmHandler, ShmPoolUserData, ShmState, wl_bytes_per_pixel},
        tablet_manager::TabletSeatHandler,
        viewporter::{ViewportCachedState, ViewporterState, ensure_viewport_valid},
    },
};

use crate::{
    SpawnSpec, WaylandEvent,
    process::ChildProcess,
    runtime::{EventQueue, WaylandError},
    shm::{self, CopyError},
};

/// Soket üzerinden bağlanan her istemcinin sabit `SurfaceRef` bağı.
pub(crate) struct ClientState {
    pub(crate) surface: SurfaceRef,
    compositor_state: CompositorClientState,
}

impl ClientState {
    pub(crate) fn new(surface: SurfaceRef) -> Self {
        Self {
            surface,
            compositor_state: CompositorClientState::default(),
        }
    }
}

impl ClientData for ClientState {
    fn initialized(&self, client_id: ClientId) {
        tracing::debug!(surface = ?self.surface, client = ?client_id, "wayland istemcisi bağlandı");
    }

    fn disconnected(&self, client_id: ClientId, reason: DisconnectReason) {
        tracing::debug!(
            surface = ?self.surface,
            client = ?client_id,
            reason = ?reason,
            "wayland istemcisi ayrıldı"
        );
    }
}

struct PartState {
    wl_surface: WlSurface,
    part_id: PartId,
    seq: u64,
    buffer_size: Option<Size>,
    buffer_scale: i32,
}

pub(crate) struct SurfaceRecord {
    pub(crate) socket_path: PathBuf,
    pub(crate) listener_token: Option<RegistrationToken>,
    pub(crate) process: Option<ChildProcess>,
    pub(crate) desired_size: Size,
    pub(crate) visible: bool,
    pub(crate) mapped: bool,
    root_toplevel: Option<ObjectId>,
    next_part_id: u32,
    part_ids: HashMap<ObjectId, PartId>,
    parts: HashMap<ObjectId, PartState>,
    toplevels: Vec<ToplevelSurface>,
    popups: Vec<PopupSurface>,
    pending_callbacks: Vec<WlCallback>,
    last_layout: Vec<(PartId, Rect)>,
}

impl SurfaceRecord {
    fn new(socket_path: PathBuf, desired_size: Size, process: Option<ChildProcess>) -> Self {
        Self {
            socket_path,
            listener_token: None,
            process,
            desired_size,
            visible: true,
            mapped: false,
            root_toplevel: None,
            next_part_id: 1,
            part_ids: HashMap::new(),
            parts: HashMap::new(),
            toplevels: Vec::new(),
            popups: Vec::new(),
            pending_callbacks: Vec::new(),
            last_layout: Vec::new(),
        }
    }

    fn ensure_part(&mut self, wl_surface: &WlSurface, is_first_toplevel: bool) -> PartId {
        let id = wl_surface.id();
        if let Some(&part_id) = self.part_ids.get(&id) {
            return part_id;
        }
        let part_id = if is_first_toplevel && self.root_toplevel.is_none() {
            self.root_toplevel = Some(id.clone());
            PartId(0)
        } else {
            let pid = PartId(self.next_part_id);
            self.next_part_id = self.next_part_id.saturating_add(1);
            pid
        };
        self.part_ids.insert(id.clone(), part_id);
        self.parts.insert(
            id,
            PartState {
                wl_surface: wl_surface.clone(),
                part_id,
                seq: 0,
                buffer_size: None,
                buffer_scale: 1,
            },
        );
        part_id
    }

    fn remove_surface(&mut self, id: &ObjectId) {
        self.toplevels
            .retain(|t| t.wl_surface().id() != *id && t.alive());
        self.popups
            .retain(|p| p.wl_surface().id() != *id && p.alive());
        self.parts.remove(id);
    }

    fn cleanup_socket(&mut self, removals: &mut Vec<RegistrationToken>) {
        if let Some(token) = self.listener_token.take() {
            removals.push(token);
        }
        if let Err(err) = fs::remove_file(&self.socket_path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                path = %self.socket_path.display(),
                error = %err,
                "soket dosyası silinemedi"
            );
        }
    }
}

struct PointerLock {
    key: ImageKey,
    surface: WlSurface,
    last_local: Point,
    left_while_locked: bool,
}

pub(crate) struct State {
    compositor_state: CompositorState,
    xdg_shell_state: XdgShellState,
    _xdg_decoration_state: XdgDecorationState,
    shm_state: ShmState,
    _output_manager_state: OutputManagerState,
    output: Output,
    seat_state: SeatState<Self>,
    _seat: Seat<Self>,
    keyboard: KeyboardHandle<Self>,
    pointer: PointerHandle<Self>,
    data_device_state: DataDeviceState,
    _viewporter_state: ViewporterState,
    _cursor_shape_state: CursorShapeManagerState,

    pub(crate) runtime_dir: PathBuf,
    output_size: Size,
    pub(crate) events: Arc<EventQueue>,
    pending_callbacks_flag: Arc<std::sync::atomic::AtomicBool>,
    start_time: Instant,
    pub(crate) surfaces: HashMap<SurfaceRef, SurfaceRecord>,
    pub(crate) pending_listener_removals: Vec<RegistrationToken>,

    pressed_buttons: HashSet<u32>,
    pointer_lock: Option<PointerLock>,
    host_layout_group: u32,
}

impl State {
    pub(crate) fn new(
        dh: &DisplayHandle,
        runtime_dir: PathBuf,
        output_size: Size,
        keymap: Option<String>,
        events: Arc<EventQueue>,
        pending_callbacks_flag: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<Self, WaylandError> {
        let compositor_state = CompositorState::new::<Self>(dh);
        let xdg_shell_state = XdgShellState::new::<Self>(dh);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(dh);
        let shm_state = ShmState::new::<Self>(dh, []);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(dh);

        let w = i32::try_from(output_size.width.max(1)).unwrap_or(1920);
        let h = i32::try_from(output_size.height.max(1)).unwrap_or(1080);
        let output = Output::new(
            "nvgui-0".to_owned(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "nvgui".to_owned(),
                model: "embedded".to_owned(),
            },
        );
        let mode = OutputMode {
            size: (w, h).into(),
            refresh: 60_000,
        };
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(Scale::Integer(1)),
            Some((0, 0).into()),
        );
        output.set_preferred(mode);
        let _output_global = output.create_global::<Self>(dh);

        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(dh, "seat-0");
        let keyboard = seat
            .add_keyboard(XkbConfig::default(), 400, 25)
            .map_err(|e| WaylandError::Seat(e.to_string()))?;
        let pointer = seat.add_pointer();

        let data_device_state = DataDeviceState::new::<Self>(dh);
        let viewporter_state = ViewporterState::new::<Self>(dh);
        let cursor_shape_state = CursorShapeManagerState::new::<Self>(dh);

        let mut state = Self {
            compositor_state,
            xdg_shell_state,
            _xdg_decoration_state: xdg_decoration_state,
            shm_state,
            _output_manager_state: output_manager_state,
            output,
            seat_state,
            _seat: seat,
            keyboard,
            pointer,
            data_device_state,
            _viewporter_state: viewporter_state,
            _cursor_shape_state: cursor_shape_state,
            runtime_dir,
            output_size,
            events,
            pending_callbacks_flag,
            start_time: Instant::now(),
            surfaces: HashMap::new(),
            pending_listener_removals: Vec::new(),
            pressed_buttons: HashSet::new(),
            pointer_lock: None,
            host_layout_group: 0,
        };

        if let Some(keymap_str) = keymap {
            let keyboard = state.keyboard.clone();
            keyboard
                .set_keymap_from_string(&mut state, keymap_str)
                .map_err(|e| WaylandError::Seat(format!("keymap yüklenemedi: {e:?}")))?;
        }

        Ok(state)
    }

    pub(crate) fn spawn_surface(
        &mut self,
        sref: SurfaceRef,
        spec: SpawnSpec,
    ) -> Option<UnixListener> {
        // Aynı SurfaceRef için eski bir kayıt kalmışsa temizle.
        if let Some(mut old) = self.surfaces.remove(&sref) {
            old.cleanup_socket(&mut self.pending_listener_removals);
            if let Some(mut proc) = old.process.take() {
                proc.terminate_blocking();
            }
        }

        let socket_path = self
            .runtime_dir
            .join(format!("s{}-{}.sock", sref.id.0, sref.generation));
        if let Err(err) = fs::remove_file(&socket_path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            self.events.push(WaylandEvent::Failed(
                sref,
                format!("eski soket silinemedi: {err}"),
            ));
            return None;
        }

        let listener = match UnixListener::bind(&socket_path) {
            Ok(l) => l,
            Err(err) => {
                self.events.push(WaylandEvent::Failed(
                    sref,
                    format!("soket açılamadı: {err}"),
                ));
                return None;
            }
        };
        if let Err(err) = listener.set_nonblocking(true) {
            let _ = fs::remove_file(&socket_path);
            self.events.push(WaylandEvent::Failed(
                sref,
                format!("soket nonblocking yapılamadı: {err}"),
            ));
            return None;
        }

        let child = match ChildProcess::spawn(&spec, &socket_path) {
            Ok(c) => c,
            Err(err) => {
                let _ = fs::remove_file(&socket_path);
                self.events
                    .push(WaylandEvent::Failed(sref, format!("exec hatası: {err}")));
                return None;
            }
        };

        self.surfaces.insert(
            sref,
            SurfaceRecord::new(socket_path, spec.size, Some(child)),
        );
        Some(listener)
    }

    pub(crate) fn configure_surface(&mut self, sref: SurfaceRef, size: Size) {
        let Some(record) = self.surfaces.get_mut(&sref) else {
            return;
        };
        record.desired_size = size;
        let root_id = record.root_toplevel.clone();
        for toplevel in &record.toplevels {
            if !toplevel.alive() || !toplevel.is_initial_configure_sent() {
                continue;
            }
            let is_root = root_id.as_ref() == Some(&toplevel.wl_surface().id());
            if is_root {
                apply_root_toplevel_state(toplevel, size);
                toplevel.send_configure();
            }
        }
    }

    pub(crate) fn set_visible(&mut self, sref: SurfaceRef, visible: bool) {
        if let Some(record) = self.surfaces.get_mut(&sref) {
            record.visible = visible;
        }
        self.refresh_pending_callbacks(visible);
    }

    fn refresh_pending_callbacks(&self, wake_on_rise: bool) {
        let has_any = self
            .surfaces
            .values()
            .any(|r| r.visible && r.pending_callbacks.iter().any(|cb| cb.is_alive()));
        let prev = self
            .pending_callbacks_flag
            .swap(has_any, std::sync::atomic::Ordering::AcqRel);
        if wake_on_rise && has_any && !prev {
            self.events.wake();
        }
    }

    pub(crate) fn set_keyboard_focus(&mut self, target: Option<ImageKey>) {
        let new_surface = target.and_then(|key| self.find_part_surface(key));
        let keyboard = self.keyboard.clone();
        let current = keyboard.current_focus();
        if current == new_surface {
            return;
        }
        self.release_pressed_keys();
        let serial = next_serial();
        keyboard.set_focus(self, new_surface, serial);
    }

    pub(crate) fn handle_key(&mut self, event: KeyEvent) {
        if event.repeat {
            return;
        }
        // Ham evdev kodu XKB keycode'una +8 ile çevrilir.
        let keycode = Keycode::new(event.evdev.saturating_add(8));
        let state = if event.pressed {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        let serial = next_serial();
        let time = self.now_ms();
        let keyboard = self.keyboard.clone();
        keyboard.input(self, keycode, state, serial, time, |_, _, _| {
            FilterResult::Forward::<()>
        });
    }

    pub(crate) fn handle_pointer(&mut self, target: ImageKey, local: Point, event: PointerEvent) {
        let serial = next_serial();
        let time = self.now_ms();
        let pointer = self.pointer.clone();

        // Kilitli hedef öldüyse kilidi düşür.
        if self
            .pointer_lock
            .as_ref()
            .is_some_and(|lock| !lock.surface.is_alive())
        {
            self.pointer_lock = None;
            self.pressed_buttons.clear();
        }

        match event {
            PointerEvent::Motion { position: _ } => {
                let Some((focus_surface, eff_local)) = self.resolve_pointer_target(target, local)
                else {
                    if self.pressed_buttons.is_empty() {
                        self.send_pointer_leave(serial, time);
                    }
                    return;
                };
                if let Some(lock) = self.pointer_lock.as_mut() {
                    lock.last_local = eff_local;
                }
                pointer.motion(
                    self,
                    Some((focus_surface, (0.0, 0.0).into())),
                    &MotionEvent {
                        location: (f64::from(eff_local.x), f64::from(eff_local.y)).into(),
                        serial,
                        time,
                    },
                );
                pointer.frame(self);
            }
            PointerEvent::Button { button, pressed } => {
                if pressed {
                    let was_empty = self.pressed_buttons.is_empty();
                    let Some((focus_surface, eff_local)) =
                        self.resolve_pointer_target(target, local)
                    else {
                        return;
                    };
                    if was_empty {
                        pointer.motion(
                            self,
                            Some((focus_surface.clone(), (0.0, 0.0).into())),
                            &MotionEvent {
                                location: (f64::from(eff_local.x), f64::from(eff_local.y)).into(),
                                serial,
                                time,
                            },
                        );
                        self.pointer_lock = Some(PointerLock {
                            key: target,
                            surface: focus_surface,
                            last_local: eff_local,
                            left_while_locked: false,
                        });
                    }
                    self.pressed_buttons.insert(button);
                    pointer.button(
                        self,
                        &ButtonEvent {
                            serial,
                            time,
                            button,
                            state: ButtonState::Pressed,
                        },
                    );
                    pointer.frame(self);
                } else {
                    self.pressed_buttons.remove(&button);
                    pointer.button(
                        self,
                        &ButtonEvent {
                            serial,
                            time,
                            button,
                            state: ButtonState::Released,
                        },
                    );
                    pointer.frame(self);
                    if self.pressed_buttons.is_empty() {
                        let should_leave = self
                            .pointer_lock
                            .take()
                            .is_some_and(|lock| lock.left_while_locked);
                        if should_leave {
                            self.send_pointer_leave(serial, time);
                        }
                    }
                }
            }
            PointerEvent::Scroll { dx, dy } => {
                if self.pressed_buttons.is_empty()
                    && let Some(surface) = self.find_part_surface(target)
                {
                    pointer.motion(
                        self,
                        Some((surface, (0.0, 0.0).into())),
                        &MotionEvent {
                            location: (f64::from(local.x), f64::from(local.y)).into(),
                            serial,
                            time,
                        },
                    );
                }
                let mut frame = AxisFrame::new(time).source(AxisSource::Continuous);
                if dx != 0.0 {
                    frame = frame.value(Axis::Horizontal, f64::from(dx));
                }
                if dy != 0.0 {
                    frame = frame.value(Axis::Vertical, f64::from(dy));
                }
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            PointerEvent::Leave => {
                if self.pressed_buttons.is_empty() {
                    self.send_pointer_leave(serial, time);
                } else if let Some(lock) = self.pointer_lock.as_mut() {
                    lock.left_while_locked = true;
                }
            }
        }
    }

    pub(crate) fn set_keymap(&mut self, keymap: String) {
        let keyboard = self.keyboard.clone();
        if let Err(err) = keyboard.set_keymap_from_string(self, keymap) {
            tracing::warn!(error = ?err, "geçersiz keymap yoksayıldı");
            return;
        }
        let group = self.host_layout_group;
        self.apply_layout_group(group);
    }

    pub(crate) fn set_layout_group(&mut self, group: u32) {
        self.host_layout_group = group;
        self.apply_layout_group(group);
    }

    fn apply_layout_group(&mut self, group: u32) {
        let keyboard = self.keyboard.clone();
        let mut clamped_out = group;
        keyboard.with_xkb_state(self, |mut ctx| {
            let num_layouts = ctx
                .xkb()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .layouts()
                .count() as u32;
            if num_layouts == 0 {
                clamped_out = 0;
                return;
            }
            let target = if group < num_layouts { group } else { 0 };
            clamped_out = target;
            ctx.set_layout(smithay::input::keyboard::Layout(target));
        });
        self.host_layout_group = clamped_out;
    }

    pub(crate) fn frame_tick(&mut self) {
        let time_ms = self.now_ms();
        for record in self.surfaces.values_mut() {
            if !record.visible {
                continue;
            }
            for cb in record.pending_callbacks.drain(..) {
                if cb.is_alive() {
                    cb.done(time_ms);
                }
            }
        }
        self.refresh_pending_callbacks(false);
    }

    pub(crate) fn close_surface(&mut self, sref: SurfaceRef) {
        let now = Instant::now();
        let Some(record) = self.surfaces.get_mut(&sref) else {
            return;
        };
        for toplevel in &record.toplevels {
            if toplevel.alive() {
                toplevel.send_close();
            }
        }
        if let Some(proc) = record.process.as_mut() {
            proc.begin_close(now);
        }
    }

    /// Çocuk süreçleri toplar, `Close` zaman aşımlarını ilerletir ve sıradaki zaman aşımını döner.
    pub(crate) fn tick_processes(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut exited = Vec::new();
        let mut any_alive = false;
        let mut earliest_deadline: Option<Instant> = None;

        for (&sref, record) in &mut self.surfaces {
            let Some(proc) = record.process.as_mut() else {
                continue;
            };
            match proc.try_reap() {
                Ok(Some(code)) => {
                    exited.push((sref, code));
                }
                Ok(None) => {
                    proc.tick_close(now);
                    any_alive = true;
                    if let Some(d) = proc.next_deadline() {
                        earliest_deadline = Some(match earliest_deadline {
                            Some(cur) => cur.min(d),
                            None => d,
                        });
                    }
                }
                Err(err) => {
                    tracing::warn!(surface = ?sref, error = %err, "waitpid hatası");
                    exited.push((sref, None));
                }
            }
        }

        let had_exited = !exited.is_empty();
        for (sref, code) in exited {
            if let Some(mut record) = self.surfaces.remove(&sref) {
                record.cleanup_socket(&mut self.pending_listener_removals);
            }
            self.clear_focus_for_surface(sref);
            self.events.push(WaylandEvent::Exited {
                surface: sref,
                code,
            });
        }

        if had_exited {
            self.refresh_pending_callbacks(false);
        }

        if any_alive {
            let poll_at = now + std::time::Duration::from_millis(50);
            Some(match earliest_deadline {
                Some(d) => d.min(poll_at),
                None => poll_at,
            })
        } else {
            None
        }
    }

    pub(crate) fn shutdown_all(&mut self) {
        self.release_pressed_keys();
        let mut procs = Vec::new();
        for (_, mut record) in self.surfaces.drain() {
            record.cleanup_socket(&mut self.pending_listener_removals);
            if let Some(proc) = record.process.take() {
                procs.push(proc);
            }
        }
        ChildProcess::terminate_all_blocking(&mut procs);
        self.pointer_lock = None;
        self.pressed_buttons.clear();
    }

    /// Panik kurtarma yolunda çağrılır; Smithay nesnelerine (keyboard/display) dokunmaz.
    pub(crate) fn fail_all_and_terminate(&mut self, reason: String) {
        let drained: Vec<(SurfaceRef, SurfaceRecord)> = self.surfaces.drain().collect();
        let mut procs = Vec::new();
        for (sref, mut record) in drained {
            let _ = fs::remove_file(&record.socket_path);
            self.events.push(WaylandEvent::Failed(sref, reason.clone()));
            if let Some(proc) = record.process.take() {
                procs.push(proc);
            }
        }
        self.pointer_lock = None;
        self.pressed_buttons.clear();
        self.pending_listener_removals.clear();
        ChildProcess::terminate_all_blocking(&mut procs);
    }

    fn now_ms(&self) -> u32 {
        self.start_time.elapsed().as_millis() as u32
    }

    fn release_pressed_keys(&mut self) {
        let keyboard = self.keyboard.clone();
        let pressed: Vec<Keycode> = keyboard.pressed_keys().into_iter().collect();
        if pressed.is_empty() {
            return;
        }
        let time = self.now_ms();
        for keycode in pressed {
            let serial = next_serial();
            keyboard.input(
                self,
                keycode,
                KeyState::Released,
                serial,
                time,
                |_, _, _| FilterResult::Forward::<()>,
            );
        }
    }

    fn send_pointer_leave(&mut self, serial: Serial, time: u32) {
        self.pointer_lock = None;
        let pointer = self.pointer.clone();
        pointer.motion(
            self,
            None,
            &MotionEvent {
                location: (0.0, 0.0).into(),
                serial,
                time,
            },
        );
        pointer.frame(self);
    }

    fn resolve_pointer_target(&self, target: ImageKey, local: Point) -> Option<(WlSurface, Point)> {
        if !self.pressed_buttons.is_empty()
            && let Some(lock) = &self.pointer_lock
            && lock.surface.is_alive()
        {
            let eff_local = if target == lock.key {
                local
            } else if target.owner == lock.key.owner {
                // Aynı surface içinde başka parçaya taşındıysa layout farkıyla çevir.
                let record = self.surfaces.get(&lock.key.owner)?;
                let target_rect = record.last_layout.iter().find(|(p, _)| *p == target.part);
                let lock_rect = record.last_layout.iter().find(|(p, _)| *p == lock.key.part);
                match (target_rect, lock_rect) {
                    (Some((_, tr)), Some((_, lr))) => Point {
                        x: local.x + (tr.x - lr.x),
                        y: local.y + (tr.y - lr.y),
                    },
                    _ => lock.last_local,
                }
            } else {
                lock.last_local
            };
            return Some((lock.surface.clone(), eff_local));
        }
        self.find_part_surface(target).map(|s| (s, local))
    }

    fn find_part_surface(&self, key: ImageKey) -> Option<WlSurface> {
        let record = self.surfaces.get(&key.owner)?;
        record
            .parts
            .values()
            .find(|p| p.part_id == key.part && p.wl_surface.is_alive())
            .map(|p| p.wl_surface.clone())
    }

    fn clear_focus_for_surface(&mut self, sref: SurfaceRef) {
        if self
            .pointer_lock
            .as_ref()
            .is_some_and(|l| l.key.owner == sref)
        {
            self.pointer_lock = None;
            self.pressed_buttons.clear();
        }
        let keyboard = self.keyboard.clone();
        if let Some(focused) = keyboard.current_focus()
            && surface_ref_of_wl(&focused) == Some(sref)
        {
            self.release_pressed_keys();
            keyboard.set_focus(self, None, next_serial());
        }
    }

    fn process_commit_node(&mut self, sref: SurfaceRef, wl_surface: &WlSurface) {
        let (buf_assignment, raw_damage, callbacks, buffer_scale, is_toplevel, is_popup) = {
            let Some(record) = self.surfaces.get(&sref) else {
                return;
            };
            let is_toplevel = record
                .toplevels
                .iter()
                .any(|t| t.wl_surface().id() == wl_surface.id());
            let is_popup = record
                .popups
                .iter()
                .any(|p| p.wl_surface().id() == wl_surface.id());
            let extracted = with_states(wl_surface, |states| {
                let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                let current = attrs.current();
                let buf = current.buffer.take();
                let damage = std::mem::take(&mut current.damage);
                let cbs = std::mem::take(&mut current.frame_callbacks);
                let scale = current.buffer_scale.max(1);
                (buf, damage, cbs, scale)
            });
            (
                extracted.0,
                extracted.1,
                extracted.2,
                extracted.3,
                is_toplevel,
                is_popup,
            )
        };

        // İlk tamponsuz xdg commit'inde configure gönder.
        if is_toplevel && buf_assignment.is_none() {
            self.maybe_send_initial_toplevel_configure(sref, wl_surface);
        }
        if is_popup && buf_assignment.is_none() {
            self.maybe_send_initial_popup_configure(sref, wl_surface);
        }

        // Frame callback'leri yeni piksel olmasa da biriktir (FrameTick'te yanıtlanır).
        if !callbacks.is_empty()
            && let Some(record) = self.surfaces.get_mut(&sref)
        {
            record.pending_callbacks.extend(callbacks);
            self.refresh_pending_callbacks(true);
        }

        match buf_assignment {
            Some(BufferAssignment::NewBuffer(buffer)) => {
                self.handle_new_buffer(
                    sref,
                    wl_surface,
                    &buffer,
                    &raw_damage,
                    buffer_scale,
                    is_toplevel,
                );
            }
            Some(BufferAssignment::Removed) => {
                if let Some(record) = self.surfaces.get_mut(&sref)
                    && let Some(part) = record.parts.get_mut(&wl_surface.id())
                {
                    part.buffer_size = None;
                }
            }
            None => {}
        }
    }

    fn handle_new_buffer(
        &mut self,
        sref: SurfaceRef,
        wl_surface: &WlSurface,
        buffer: &WlBuffer,
        raw_damage: &[smithay::wayland::compositor::Damage],
        buffer_scale: i32,
        is_toplevel: bool,
    ) {
        let copy_res = shm::copy_shm_buffer(buffer);
        // Sahipli belleğe kopyalama tamamlandıktan hemen sonra `wl_buffer.release`.
        buffer.release();

        let copied = match copy_res {
            Ok(c) => c,
            Err(CopyError::BadMap) => {
                self.events.push(WaylandEvent::Failed(
                    sref,
                    "wl_shm tamponu okunamadı (SIGBUS)".to_owned(),
                ));
                return;
            }
            Err(err) => {
                tracing::warn!(surface = ?sref, error = %err, "wl_shm tamponu atlandı");
                return;
            }
        };

        let buf_logical_w = (copied.layout.width as i32 / buffer_scale.max(1)).max(1);
        let buf_logical_h = (copied.layout.height as i32 / buffer_scale.max(1)).max(1);
        with_states(wl_surface, |states| {
            let _ = ensure_viewport_valid(states, (buf_logical_w, buf_logical_h).into());
        });

        let (part_id, seq, first_map, size_changed) = {
            let Some(record) = self.surfaces.get_mut(&sref) else {
                return;
            };
            let part_id = record.ensure_part(wl_surface, is_toplevel);
            let Some(part) = record.parts.get_mut(&wl_surface.id()) else {
                return;
            };
            let prev_size = part.buffer_size;
            part.buffer_size = Some(Size {
                width: copied.layout.width,
                height: copied.layout.height,
            });
            part.buffer_scale = buffer_scale.max(1);
            part.seq = part.seq.wrapping_add(1);
            let seq = part.seq;

            let first_map = is_toplevel && !record.mapped;
            if first_map {
                record.mapped = true;
            }
            let size_changed = prev_size != part.buffer_size;
            (part_id, seq, first_map, size_changed)
        };

        self.output.enter(wl_surface);

        if first_map {
            self.events.push(WaylandEvent::Mapped(sref));
        }

        // Mapped / Layout her zaman Frame'den önce gönderilir.
        self.emit_layout_if_changed(sref);

        let damage = if size_changed {
            vec![nvgui_core::geometry::PixelRect {
                x: 0,
                y: 0,
                width: copied.layout.width,
                height: copied.layout.height,
            }]
        } else {
            shm::convert_damage(
                raw_damage,
                copied.layout.width,
                copied.layout.height,
                buffer_scale,
            )
        };
        self.events.push(WaylandEvent::Frame(CpuFrame {
            key: ImageKey {
                owner: sref,
                part: part_id,
            },
            seq,
            layout: copied.layout,
            pixels: copied.pixels,
            damage,
        }));
    }

    fn maybe_send_initial_toplevel_configure(&mut self, sref: SurfaceRef, wl_surface: &WlSurface) {
        let Some(record) = self.surfaces.get(&sref) else {
            return;
        };
        let root_id = record.root_toplevel.clone();
        let desired = record.desired_size;
        let Some(toplevel) = record
            .toplevels
            .iter()
            .find(|t| t.wl_surface().id() == wl_surface.id())
            .cloned()
        else {
            return;
        };
        if toplevel.is_initial_configure_sent() {
            return;
        }
        let is_root = root_id.as_ref() == Some(&wl_surface.id());
        if is_root {
            apply_root_toplevel_state(&toplevel, desired);
        } else {
            toplevel.with_pending_state(|s| {
                s.size = None;
                s.decoration_mode = Some(DecorationMode::ServerSide);
                s.states.set(xdg_toplevel::State::Activated);
            });
        }
        toplevel.send_configure();
    }

    fn maybe_send_initial_popup_configure(&mut self, sref: SurfaceRef, wl_surface: &WlSurface) {
        let Some(record) = self.surfaces.get(&sref) else {
            return;
        };
        let Some(popup) = record
            .popups
            .iter()
            .find(|p| p.wl_surface().id() == wl_surface.id())
            .cloned()
        else {
            return;
        };
        if !popup.is_initial_configure_sent() {
            let _ = popup.send_configure();
        }
    }

    fn emit_layout_if_changed(&mut self, sref: SurfaceRef) {
        let Some(record) = self.surfaces.get_mut(&sref) else {
            return;
        };
        let layout = compute_layout(record);
        if layout != record.last_layout {
            record.last_layout = layout.clone();
            self.events.push(WaylandEvent::Layout(sref, layout));
        }
    }
}

fn apply_root_toplevel_state(toplevel: &ToplevelSurface, size: Size) {
    toplevel.with_pending_state(|s| {
        s.size = (size.width > 0 && size.height > 0).then(|| {
            SmSize::from((
                i32::try_from(size.width).unwrap_or(i32::MAX),
                i32::try_from(size.height).unwrap_or(i32::MAX),
            ))
        });
        s.decoration_mode = Some(DecorationMode::ServerSide);
        s.states.set(xdg_toplevel::State::Activated);
        s.states.set(xdg_toplevel::State::Maximized);
        s.states.set(xdg_toplevel::State::TiledTop);
        s.states.set(xdg_toplevel::State::TiledBottom);
        s.states.set(xdg_toplevel::State::TiledLeft);
        s.states.set(xdg_toplevel::State::TiledRight);
    });
}

fn compute_layout(record: &SurfaceRecord) -> Vec<(PartId, Rect)> {
    let mut out = Vec::new();
    let root_id = record
        .root_toplevel
        .as_ref()
        .filter(|id| {
            record
                .toplevels
                .iter()
                .any(|t| t.wl_surface().id() == **id && t.alive())
        })
        .cloned()
        .or_else(|| {
            record
                .toplevels
                .iter()
                .find(|t| t.alive())
                .map(|t| t.wl_surface().id())
        });

    let Some(root_id) = root_id else {
        return out;
    };

    let container = record
        .parts
        .get(&root_id)
        .and_then(|p| surface_window_geometry(&p.wl_surface, p))
        .map(|g| (g.size.w.max(0) as f32, g.size.h.max(0) as f32))
        .unwrap_or((
            record.desired_size.width as f32,
            record.desired_size.height as f32,
        ));

    let mut window_origins: HashMap<ObjectId, (f32, f32)> = HashMap::new();

    for toplevel in &record.toplevels {
        if !toplevel.alive() {
            continue;
        }
        let wl = toplevel.wl_surface();
        let tid = wl.id();
        let Some(part) = record.parts.get(&tid) else {
            continue;
        };
        let Some(win_geo) = surface_window_geometry(wl, part) else {
            continue;
        };
        let (win_x, win_y) = if tid == root_id {
            (0.0, 0.0)
        } else {
            (
                (container.0 - win_geo.size.w.max(0) as f32) * 0.5,
                (container.1 - win_geo.size.h.max(0) as f32) * 0.5,
            )
        };
        window_origins.insert(tid.clone(), (win_x, win_y));
        let buf_origin = (win_x - win_geo.loc.x as f32, win_y - win_geo.loc.y as f32);
        append_subtree_layout(record, wl, buf_origin, &mut out);

        // Bu toplevel'a bağlı popup'ları kendi oluşturma sırasıyla üstüne koy.
        for popup in &record.popups {
            if !popup.alive() {
                continue;
            }
            if popup_root_toplevel(popup, &record.popups).as_ref() != Some(&tid) {
                continue;
            }
            let pwl = popup.wl_surface();
            let pid = pwl.id();
            let Some(ppart) = record.parts.get(&pid) else {
                continue;
            };
            let Some(popup_win_geo) = surface_window_geometry(pwl, ppart) else {
                continue;
            };
            let Some(parent_wl) = popup.get_parent_surface() else {
                continue;
            };
            let parent_win_origin = window_origins
                .get(&parent_wl.id())
                .copied()
                .unwrap_or((win_x, win_y));
            let rel_loc = popup_configured_loc(pwl);
            let p_win_x = parent_win_origin.0 + rel_loc.x as f32;
            let p_win_y = parent_win_origin.1 + rel_loc.y as f32;
            window_origins.insert(pid, (p_win_x, p_win_y));
            let p_buf_origin = (
                p_win_x - popup_win_geo.loc.x as f32,
                p_win_y - popup_win_geo.loc.y as f32,
            );
            append_subtree_layout(record, pwl, p_buf_origin, &mut out);
        }
    }

    out
}

fn append_subtree_layout(
    record: &SurfaceRecord,
    root: &WlSurface,
    root_origin: (f32, f32),
    out: &mut Vec<(PartId, Rect)>,
) {
    with_surface_tree_upward(
        root,
        root_origin,
        |wl, states, &(ox, oy)| {
            let loc = if wl.id() == root.id() {
                (ox, oy)
            } else {
                let offset = states
                    .cached_state
                    .get::<SubsurfaceCachedState>()
                    .current()
                    .location;
                (ox + offset.x as f32, oy + offset.y as f32)
            };
            TraversalAction::DoChildren(loc)
        },
        |wl, states, &(ox, oy)| {
            // `with_surface_tree_upward` yüzey kilidini tutarken `with_states` çağırmak deadlock yapar.
            if let Some(part) = record.parts.get(&wl.id())
                && let Some((w, h)) = surface_display_size_from_data(states, part)
            {
                let (x, y) = if wl.id() == root.id() {
                    (ox, oy)
                } else {
                    let offset = states
                        .cached_state
                        .get::<SubsurfaceCachedState>()
                        .current()
                        .location;
                    (ox + offset.x as f32, oy + offset.y as f32)
                };
                out.push((
                    part.part_id,
                    Rect {
                        x,
                        y,
                        width: w,
                        height: h,
                    },
                ));
            }
        },
        |_, _, _| true,
    );
}

fn surface_display_size(wl: &WlSurface, part: &PartState) -> Option<(f32, f32)> {
    with_states(wl, |states| surface_display_size_from_data(states, part))
}

fn surface_display_size_from_data(states: &SurfaceData, part: &PartState) -> Option<(f32, f32)> {
    let buf = part.buffer_size?;
    if buf.width == 0 || buf.height == 0 {
        return None;
    }
    let vp_dst = states
        .cached_state
        .get::<ViewportCachedState>()
        .current()
        .dst;
    if let Some(dst) = vp_dst
        && dst.w > 0
        && dst.h > 0
    {
        return Some((dst.w as f32, dst.h as f32));
    }
    let scale = part.buffer_scale.max(1) as f32;
    Some((buf.width as f32 / scale, buf.height as f32 / scale))
}

fn surface_window_geometry(
    wl: &WlSurface,
    part: &PartState,
) -> Option<smithay::utils::Rectangle<i32, Logical>> {
    let (disp_w, disp_h) = surface_display_size(wl, part)?;
    let geo = with_states(wl, |states| {
        states
            .cached_state
            .get::<SurfaceCachedState>()
            .current()
            .geometry
    });
    Some(geo.unwrap_or_else(|| {
        smithay::utils::Rectangle::new((0, 0).into(), (disp_w as i32, disp_h as i32).into())
    }))
}

fn popup_configured_loc(wl: &WlSurface) -> SmPoint<i32, Logical> {
    with_states(wl, |states| {
        states
            .data_map
            .get::<XdgPopupSurfaceData>()
            .map(|d| {
                let guard = d.lock().unwrap_or_else(|e| e.into_inner());
                guard.current_server_state().geometry.loc
            })
            .unwrap_or_default()
    })
}

fn popup_root_toplevel(popup: &PopupSurface, popups: &[PopupSurface]) -> Option<ObjectId> {
    let mut current_parent = popup.get_parent_surface()?;
    for _ in 0..32 {
        if let Some(parent_popup) = popups
            .iter()
            .find(|p| p.wl_surface().id() == current_parent.id())
        {
            current_parent = parent_popup.get_parent_surface()?;
        } else {
            return Some(current_parent.id());
        }
    }
    None
}

fn surface_ref_of_wl(wl: &WlSurface) -> Option<SurfaceRef> {
    wl.client()
        .and_then(|c| c.get_data::<ClientState>().map(|d| d.surface))
}

fn root_of_surface(wl: &WlSurface) -> WlSurface {
    let mut cur = wl.clone();
    while let Some(parent) = get_parent(&cur) {
        cur = parent;
    }
    cur
}

fn next_serial() -> Serial {
    SERIAL_COUNTER.next_serial()
}

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client
            .get_data::<ClientState>()
            .expect("ClientState ekli olmalı")
            .compositor_state
    }

    fn new_surface(&mut self, _surface: &WlSurface) {}

    fn new_subsurface(&mut self, surface: &WlSurface, _parent: &WlSurface) {
        if let Some(sref) = surface_ref_of_wl(surface)
            && let Some(record) = self.surfaces.get_mut(&sref)
        {
            record.ensure_part(surface, false);
        }
    }

    fn commit(&mut self, surface: &WlSurface) {
        let Some(sref) = surface_ref_of_wl(surface) else {
            return;
        };
        if !self.surfaces.contains_key(&sref) {
            return;
        }

        // Senkron alt yüzeyler üst yüzey commit'iyle birlikte uygulandığı için alt ağacı dolaş.
        let root = root_of_surface(surface);
        let mut nodes = Vec::new();
        with_surface_tree_upward(
            &root,
            (),
            |_, _, &()| TraversalAction::DoChildren(()),
            |wl, _, &()| nodes.push(wl.clone()),
            |_, _, _| true,
        );
        for node in &nodes {
            self.process_commit_node(sref, node);
        }
        self.emit_layout_if_changed(sref);
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        let Some(sref) = surface_ref_of_wl(surface) else {
            return;
        };
        if let Some(record) = self.surfaces.get_mut(&sref) {
            record.remove_surface(&surface.id());
        }
        self.emit_layout_if_changed(sref);
    }
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let Some(sref) = surface_ref_of_wl(surface.wl_surface()) else {
            return;
        };
        if let Some(record) = self.surfaces.get_mut(&sref) {
            record.ensure_part(surface.wl_surface(), true);
            record.toplevels.push(surface);
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        let Some(sref) = surface_ref_of_wl(surface.wl_surface()) else {
            return;
        };
        let target_w = i32::try_from(self.output_size.width.max(1)).unwrap_or(1920);
        let target_h = i32::try_from(self.output_size.height.max(1)).unwrap_or(1080);
        let geo = positioner.get_unconstrained_geometry(smithay::utils::Rectangle::new(
            (0, 0).into(),
            (target_w, target_h).into(),
        ));
        surface.with_pending_state(|s| {
            s.positioner = positioner;
            s.geometry = geo;
        });
        if let Some(record) = self.surfaces.get_mut(&sref) {
            record.ensure_part(surface.wl_surface(), false);
            record.popups.push(surface);
        }
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: WlSeat, _serial: Serial) {}

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        let target_w = i32::try_from(self.output_size.width.max(1)).unwrap_or(1920);
        let target_h = i32::try_from(self.output_size.height.max(1)).unwrap_or(1080);
        let geo = positioner.get_unconstrained_geometry(smithay::utils::Rectangle::new(
            (0, 0).into(),
            (target_w, target_h).into(),
        ));
        surface.with_pending_state(|s| {
            s.positioner = positioner;
            s.geometry = geo;
        });
        let _ = surface.send_repositioned(token);
        if let Some(sref) = surface_ref_of_wl(surface.wl_surface()) {
            self.emit_layout_if_changed(sref);
        }
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let Some(sref) = surface_ref_of_wl(surface.wl_surface()) else {
            return;
        };
        if let Some(record) = self.surfaces.get_mut(&sref) {
            record.remove_surface(&surface.wl_surface().id());
        }
        self.emit_layout_if_changed(sref);
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        let Some(sref) = surface_ref_of_wl(surface.wl_surface()) else {
            return;
        };
        if let Some(record) = self.surfaces.get_mut(&sref) {
            record.remove_surface(&surface.wl_surface().id());
        }
        self.emit_layout_if_changed(sref);
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        let Some(sref) = surface_ref_of_wl(surface.wl_surface()) else {
            return;
        };
        let title = with_states(surface.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|d| d.lock().unwrap_or_else(|e| e.into_inner()).title.clone())
        });
        if let Some(title) = title {
            self.events.push(WaylandEvent::Title(sref, title));
        }
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl OutputHandler for State {}

impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, _seat: &Seat<Self>, _focused: Option<&WlSurface>) {}

    fn cursor_image(&mut self, _seat: &Seat<Self>, _image: CursorImageStatus) {}
}

impl SelectionHandler for State {
    type SelectionUserData = ();
}

impl ClientDndGrabHandler for State {}
impl ServerDndGrabHandler for State {}

impl DataDeviceHandler for State {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl XdgDecorationHandler for State {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        enforce_server_side_decoration(&toplevel);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: DecorationMode) {
        enforce_server_side_decoration(&toplevel);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        enforce_server_side_decoration(&toplevel);
    }
}

fn enforce_server_side_decoration(toplevel: &ToplevelSurface) {
    toplevel.with_pending_state(|s| {
        s.decoration_mode = Some(DecorationMode::ServerSide);
    });
    if toplevel.is_initial_configure_sent() {
        toplevel.send_configure();
    }
}

// Smithay 0.7.1 `wl_shm_pool.resize` size <= 0 durumunda `post_error` sonrası `return`
// unuttuğu için `NonZeroUsize::try_from(0).unwrap()` ile panikler. İsteği Smithay'e
// ulaşmadan doğrula; kalan `wl_shm` nesneleri doğrudan `ShmState`'e delege edilir.
impl Dispatch<WlShmPool, ShmPoolUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        pool: &WlShmPool,
        request: wl_shm_pool::Request,
        data: &ShmPoolUserData,
        dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match &request {
            wl_shm_pool::Request::Resize { size } if *size <= 0 => {
                pool.post_error(wl_shm::Error::InvalidFd, "invalid wl_shm_pool size");
                return;
            }
            wl_shm_pool::Request::CreateBuffer {
                offset,
                width,
                height,
                stride,
                format,
                ..
            } => {
                if let Some((code, msg)) =
                    validate_create_buffer(*offset, *width, *height, *stride, *format)
                {
                    pool.post_error(code, msg);
                    return;
                }
            }
            _ => {}
        }

        <ShmState as Dispatch<WlShmPool, ShmPoolUserData, Self>>::request(
            state, client, pool, request, data, dh, data_init,
        );
    }
}

fn validate_create_buffer(
    offset: i32,
    width: i32,
    height: i32,
    stride: i32,
    format: WEnum<wl_shm::Format>,
) -> Option<(wl_shm::Error, &'static str)> {
    if offset < 0 {
        return Some((wl_shm::Error::InvalidStride, "offset must not be negative"));
    }
    if width <= 0 || height <= 0 {
        return Some((wl_shm::Error::InvalidStride, "invalid width or height"));
    }
    if stride <= 0 {
        return Some((wl_shm::Error::InvalidStride, "invalid stride"));
    }
    let bpp = wl_bytes_per_pixel(format);
    if bpp <= 0 {
        return match format {
            WEnum::Unknown(_) => Some((wl_shm::Error::InvalidFormat, "unknown format")),
            WEnum::Value(_) => Some((wl_shm::Error::InvalidStride, "invalid format bpp")),
        };
    }
    let Some(row_bytes) = width.checked_mul(bpp) else {
        return Some((wl_shm::Error::InvalidStride, "width overflows stride"));
    };
    if stride < row_bytes {
        return Some((wl_shm::Error::InvalidStride, "stride smaller than width"));
    }
    let Some(total) = stride.checked_mul(height) else {
        return Some((wl_shm::Error::InvalidStride, "buffer size overflow"));
    };
    if offset.checked_add(total).is_none() {
        return Some((wl_shm::Error::InvalidStride, "buffer offset overflow"));
    }
    None
}

impl TabletSeatHandler for State {}

delegate_compositor!(State);
delegate_xdg_shell!(State);
delegate_xdg_decoration!(State);
delegate_global_dispatch!(State: [WlShm: ()] => ShmState);
delegate_dispatch!(State: [WlShm: ()] => ShmState);
delegate_dispatch!(State: [WlBuffer: ShmBufferUserData] => ShmState);
delegate_output!(State);
delegate_seat!(State);
delegate_data_device!(State);
delegate_viewporter!(State);
delegate_cursor_shape!(State);
