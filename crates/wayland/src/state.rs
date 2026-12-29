//! Smithay compositor durumu ve tüm protokol handler uygulamaları.

use std::{
    collections::{HashMap, HashSet},
    fs,
    os::{fd::OwnedFd, unix::net::UnixListener},
    path::PathBuf,
    sync::Arc,
    time::Instant,
};

mod data;
use calloop::{Interest, LoopHandle, RegistrationToken, channel::Sender};
use nvgui_core::{
    frame::{
        BufferLease, CpuFrame, DRM_FORMATS, DmabufFrame, DmabufImage, DmabufSupport, PixelLayout,
    },
    geometry::{Point, Rect, Size},
    id::{ImageKey, PartId, SurfaceRef},
    input::{KeyEvent, PointerEvent},
};
use smithay::{
    backend::allocator::{Buffer as _, Format, Fourcc, Modifier, dmabuf::Dmabuf},
    backend::input::{Axis, AxisSource, ButtonState, KeyState},
    delegate_compositor, delegate_cursor_shape, delegate_dmabuf, delegate_kde_decoration,
    delegate_output, delegate_seat, delegate_viewporter, delegate_xdg_decoration,
    delegate_xdg_shell,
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
        wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration_manager::Mode as KdeMode,
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, Resource, WEnum,
            backend::{ClientData, ClientId, DisconnectReason, ObjectId},
            delegate_dispatch, delegate_global_dispatch,
            protocol::{
                wl_buffer::WlBuffer,
                wl_callback::WlCallback,
                wl_data_device_manager::WlDataDeviceManager,
                wl_data_source::WlDataSource,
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
            SubsurfaceCachedState, SurfaceAttributes, SurfaceData, TraversalAction, add_blocker,
            add_pre_commit_hook, get_parent, with_states, with_surface_tree_upward,
        },
        cursor_shape::CursorShapeManagerState,
        dmabuf::{
            DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier,
            get_dmabuf,
        },
        output::{OutputHandler, OutputManagerState},
        selection::{
            SelectionHandler,
            data_device::{
                ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, DataSourceUserData,
                ServerDndGrabHandler,
            },
        },
        shell::kde::decoration::{KdeDecorationHandler, KdeDecorationState},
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
    SpawnSpec, WaylandCmd, WaylandEvent,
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
    /// `xdg_popup.grab` isteyen açık popup'lar, alttan üste.
    grabs: Vec<PopupSurface>,
    /// Klavyeyi alacak toplevel (ana pencere ya da son açılan/tıklanan diyalog).
    active_toplevel: Option<ObjectId>,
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
            grabs: Vec::new(),
            active_toplevel: None,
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
        self.grabs
            .retain(|p| p.wl_surface().id() != *id && p.alive());
        self.parts.remove(id);
        if self.active_toplevel.as_ref() == Some(id) {
            self.active_toplevel = None;
        }
    }

    fn is_mapped_toplevel(&self, id: &ObjectId) -> bool {
        self.toplevels
            .iter()
            .any(|t| t.wl_surface().id() == *id && t.alive())
            && self.parts.get(id).is_some_and(|p| p.buffer_size.is_some())
    }

    /// Klavyenin gideceği yüzey: en üstteki yakalayan popup, yoksa etkin toplevel.
    fn keyboard_surface(&self) -> Option<WlSurface> {
        if let Some(popup) = self.grabs.iter().rev().find(|p| p.alive()) {
            return Some(popup.wl_surface().clone());
        }
        let active = self
            .active_toplevel
            .as_ref()
            .filter(|id| self.is_mapped_toplevel(id))
            .and_then(|id| self.toplevels.iter().find(|t| t.wl_surface().id() == *id));
        active
            .or_else(|| {
                self.toplevels
                    .iter()
                    .rev()
                    .find(|t| self.is_mapped_toplevel(&t.wl_surface().id()))
            })
            .or_else(|| self.toplevels.iter().find(|t| t.alive()))
            .map(|t| t.wl_surface().clone())
    }

    /// Bir parçanın (alt yüzey, popup) ait olduğu toplevel.
    fn toplevel_of(&self, wl: &WlSurface) -> Option<ObjectId> {
        let root = root_of_surface(wl);
        if let Some(popup) = self
            .popups
            .iter()
            .find(|p| p.wl_surface().id() == root.id())
        {
            return popup_root_toplevel(popup, &self.popups);
        }
        Some(root.id())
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
    kde_decoration_state: KdeDecorationState,
    shm_state: ShmState,
    _output_manager_state: OutputManagerState,
    output: Output,
    seat_state: SeatState<Self>,
    seat: Seat<Self>,
    transfer: data::Transfer,
    keyboard: KeyboardHandle<Self>,
    pointer: PointerHandle<Self>,
    data_device_state: DataDeviceState,
    _viewporter_state: ViewporterState,
    _cursor_shape_state: CursorShapeManagerState,

    dmabuf_state: DmabufState,
    dmabuf: Option<DmabufSupport>,
    display_handle: DisplayHandle,
    loop_handle: LoopHandle<'static, Self>,
    cmd_tx: Sender<WaylandCmd>,

    pub(crate) runtime_dir: PathBuf,
    pub(crate) events: Arc<EventQueue>,
    pending_callbacks_flag: Arc<std::sync::atomic::AtomicBool>,
    start_time: Instant,
    pub(crate) surfaces: HashMap<SurfaceRef, SurfaceRecord>,
    pub(crate) pending_listener_removals: Vec<RegistrationToken>,

    pressed_buttons: HashSet<u32>,
    pointer_lock: Option<PointerLock>,
    /// Oturumun klavyeyi verdiği surface; içindeki yüzeyi compositor seçer.
    keyboard_owner: Option<SurfaceRef>,
    focused_at: Instant,
    cursor: Option<&'static str>,
    host_layout_group: u32,
}

impl State {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        dh: &DisplayHandle,
        runtime_dir: PathBuf,
        output_size: Size,
        keymap: Option<String>,
        dmabuf: Option<DmabufSupport>,
        loop_handle: LoopHandle<'static, Self>,
        cmd_tx: Sender<WaylandCmd>,
        events: Arc<EventQueue>,
        pending_callbacks_flag: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<Self, WaylandError> {
        let compositor_state = CompositorState::new::<Self>(dh);
        let xdg_shell_state = XdgShellState::new::<Self>(dh);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(dh);
        let shm_state = ShmState::new::<Self>(dh, []);
        let mut dmabuf_state = DmabufState::new();
        if let Some(support) = &dmabuf {
            let formats = support.formats.iter().filter_map(|&(code, modifier)| {
                Some(Format {
                    code: Fourcc::try_from(code).ok()?,
                    modifier: Modifier::from(modifier),
                })
            });
            match DmabufFeedbackBuilder::new(support.device, formats).build() {
                Ok(feedback) => {
                    dmabuf_state.create_global_with_default_feedback::<Self>(dh, &feedback);
                }
                Err(err) => tracing::warn!(error = %err, "DMA-BUF duyurulamadı"),
            }
        }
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
            dmabuf_state,
            dmabuf,
            display_handle: dh.clone(),
            loop_handle,
            cmd_tx,
            kde_decoration_state: KdeDecorationState::new::<Self>(dh, KdeMode::Server),
            shm_state,
            _output_manager_state: output_manager_state,
            output,
            seat_state,
            seat,
            transfer: Default::default(),
            keyboard,
            pointer,
            data_device_state,
            _viewporter_state: viewporter_state,
            _cursor_shape_state: cursor_shape_state,
            runtime_dir,
            events,
            pending_callbacks_flag,
            start_time: Instant::now(),
            surfaces: HashMap::new(),
            pending_listener_removals: Vec::new(),
            pressed_buttons: HashSet::new(),
            pointer_lock: None,
            keyboard_owner: None,
            focused_at: Instant::now(),
            cursor: Some("default"),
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

        self.events.push(WaylandEvent::Started(
            sref,
            child.pid(),
            child.output.log.clone(),
        ));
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
        let owner = target.map(|k| k.owner);
        // Başka yere geçilince açık menüler kapanır.
        let others: Vec<SurfaceRef> = self
            .surfaces
            .iter()
            .filter(|(sref, r)| Some(**sref) != owner && !r.grabs.is_empty())
            .map(|(sref, _)| *sref)
            .collect();
        for sref in others {
            self.dismiss_grabs(sref);
        }
        if let Some(key) = target {
            let clicked = self.find_part_surface(key);
            if let Some(record) = self.surfaces.get_mut(&key.owner)
                && let Some(wl) = clicked
                && let Some(id) = record.toplevel_of(&wl)
                // PartId(0) "uygulamaya gir" demektir; açık diyaloğu etkisizleştirmez.
                && (key.part != PartId(0) || record.active_toplevel.is_none())
            {
                record.active_toplevel = Some(id);
            }
        }
        if self.keyboard_owner != owner {
            self.release_pressed_keys();
            self.focused_at = Instant::now();
        }
        self.keyboard_owner = owner;
        self.refresh_keyboard_focus();
    }

    /// Odaklı surface içinde menü/diyalog açılıp kapandıkça klavyeyi doğru yüzeye verir.
    fn refresh_keyboard_focus(&mut self) {
        let wanted = self
            .keyboard_owner
            .and_then(|sref| self.surfaces.get(&sref))
            .and_then(SurfaceRecord::keyboard_surface);
        let keyboard = self.keyboard.clone();
        if keyboard.current_focus() != wanted {
            keyboard.set_focus(self, wanted, next_serial());
        }
    }

    fn dismiss_grabs(&mut self, sref: SurfaceRef) {
        let Some(record) = self.surfaces.get_mut(&sref) else {
            return;
        };
        for popup in std::mem::take(&mut record.grabs).into_iter().rev() {
            if popup.alive() {
                popup.send_popup_done();
            }
        }
    }

    pub(crate) fn handle_key(&mut self, event: KeyEvent) {
        if event.repeat {
            return;
        }
        // Yapıştırmadan sonra yazılan, metnin önüne geçmesin.
        self.flush_paste();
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
                    // GTK 4 konumla aynı pakette gelen kaydırmayı atıyor.
                    pointer.frame(self);
                }
                let steps = wheel_steps(dx, dy);
                let mut frame = AxisFrame::new(time).source(if steps.is_some() {
                    AxisSource::Wheel
                } else {
                    AxisSource::Continuous
                });
                if dx != 0.0 {
                    frame = frame.value(Axis::Horizontal, f64::from(dx));
                }
                if dy != 0.0 {
                    frame = frame.value(Axis::Vertical, f64::from(dy));
                }
                if let Some((x, y)) = steps {
                    if x != 0 {
                        frame = frame.v120(Axis::Horizontal, x * 120);
                    }
                    if y != 0 {
                        frame = frame.v120(Axis::Vertical, y * 120);
                    }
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

    pub(crate) fn set_repeat_info(&mut self, rate: i32, delay: i32) {
        if rate >= 0 && delay >= 0 {
            self.keyboard.change_repeat_info(rate, delay);
        }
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

    pub(crate) fn terminate_surface(&mut self, sref: SurfaceRef) {
        let now = Instant::now();
        let Some(record) = self.surfaces.get_mut(&sref) else {
            return;
        };
        if let Some(proc) = record.process.as_mut() {
            proc.begin_terminate(now);
        }
    }

    /// Çocuk süreçleri toplar, `Close` zaman aşımlarını ilerletir ve sıradaki zaman aşımını döner.
    pub(crate) fn tick_processes(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut exited = Vec::new();
        let mut must_poll = false;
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
                    must_poll |= !proc.watched;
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
            self.remove_isolated(sref);
            self.clear_focus_for_surface(sref);
            self.events.push(WaylandEvent::Exited {
                surface: sref,
                code,
            });
        }

        if had_exited {
            self.refresh_pending_callbacks(false);
        }

        if must_poll {
            let poll_at = now + std::time::Duration::from_millis(50);
            Some(match earliest_deadline {
                Some(d) => d.min(poll_at),
                None => poll_at,
            })
        } else {
            earliest_deadline
        }
    }

    /// Yeni süreçlerin çıkış olaylarını döngüye bağlar.
    pub(crate) fn watch_exits(&mut self, mut watch: impl FnMut(OwnedFd) -> bool) {
        for proc in self
            .surfaces
            .values_mut()
            .filter_map(|r| r.process.as_mut())
        {
            if let Some(fd) = proc.exit_fd.take() {
                proc.watched = watch(fd);
            }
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
        self.clear_isolated();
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
        self.clear_isolated();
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
        if self.keyboard_owner == Some(sref) {
            self.keyboard_owner = None;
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
                self.refresh_keyboard_focus();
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
        let content = match get_dmabuf(buffer) {
            Ok(dmabuf) => {
                let Some(image) = dmabuf_image(dmabuf) else {
                    buffer.release();
                    return;
                };
                let (buffer, cmd_tx) = (buffer.clone(), self.cmd_tx.clone());
                let lease = BufferLease::new(move || {
                    buffer.release();
                    let _ = cmd_tx.send(WaylandCmd::Flush);
                });
                Content::Dmabuf(image, lease)
            }
            Err(_) => {
                let copy_res = shm::copy_shm_buffer(buffer);
                // Sahipli belleğe kopyalama tamamlandıktan hemen sonra `wl_buffer.release`.
                buffer.release();
                match copy_res {
                    Ok(c) => Content::Shm(c),
                    Err(CopyError::BadMap) => {
                        self.events.push(WaylandEvent::Failed(
                            sref,
                            "wl_shm tamponu okunamadı (SIGBUS)".to_owned(),
                        ));
                        return;
                    }
                    Err(CopyError::InvalidGeometry) => {
                        self.events.push(WaylandEvent::Failed(
                            sref,
                            "geçersiz veya aşırı büyük wl_shm tamponu".to_owned(),
                        ));
                        return;
                    }
                    Err(err) => {
                        tracing::warn!(surface = ?sref, error = %err, "wl_shm tamponu atlandı");
                        return;
                    }
                }
            }
        };
        let layout = match &content {
            Content::Shm(c) => c.layout,
            Content::Dmabuf(image, _) => image.layout,
        };

        let buf_logical_w = (layout.width as i32 / buffer_scale.max(1)).max(1);
        let buf_logical_h = (layout.height as i32 / buffer_scale.max(1)).max(1);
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
                width: layout.width,
                height: layout.height,
            });
            part.buffer_scale = buffer_scale.max(1);
            part.seq = part.seq.wrapping_add(1);
            let seq = part.seq;

            let first_map = is_toplevel && !record.mapped;
            if first_map {
                record.mapped = true;
            }
            let size_changed = prev_size != part.buffer_size;
            if is_toplevel && prev_size.is_none() {
                record.active_toplevel = Some(wl_surface.id());
            }
            (part_id, seq, first_map, size_changed)
        };
        if is_toplevel {
            self.refresh_keyboard_focus();
        }

        self.output.enter(wl_surface);

        if first_map {
            self.events.push(WaylandEvent::Mapped(sref));
        }

        // Mapped / Layout her zaman Frame'den önce gönderilir.
        self.emit_layout_if_changed(sref);

        let key = ImageKey {
            owner: sref,
            part: part_id,
        };
        let copied = match content {
            Content::Shm(copied) => copied,
            Content::Dmabuf(image, lease) => {
                self.events.push(WaylandEvent::Dmabuf(DmabufFrame {
                    key,
                    seq,
                    image,
                    lease,
                }));
                return;
            }
        };
        let damage = if size_changed {
            vec![nvgui_core::geometry::PixelRect {
                x: 0,
                y: 0,
                width: layout.width,
                height: layout.height,
            }]
        } else {
            shm::convert_damage(raw_damage, layout.width, layout.height, buffer_scale)
        };
        self.events.push(WaylandEvent::Frame(CpuFrame {
            key,
            seq,
            layout,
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
                s.bounds = logical_size(desired);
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

    /// Popup'ı split'in içinde tutacak yer; sonuç üst yüzeyin pencere geometrisine göredir.
    fn popup_geometry(
        &self,
        popup: &PopupSurface,
        positioner: &PositionerState,
    ) -> smithay::utils::Rectangle<i32, Logical> {
        let bounds = popup.get_parent_surface().and_then(|parent| {
            let record = self.surfaces.get(&surface_ref_of_wl(&parent)?)?;
            let part = record.parts.get(&parent.id())?;
            let (_, rect) = record
                .last_layout
                .iter()
                .find(|(id, _)| *id == part.part_id)?;
            let geo = surface_window_geometry(&parent, part)?;
            let size = logical_size(record.desired_size)?;
            let x = rect.x.round() as i32 + geo.loc.x;
            let y = rect.y.round() as i32 + geo.loc.y;
            Some(smithay::utils::Rectangle::new((-x, -y).into(), size))
        });
        match bounds {
            Some(bounds) => positioner.get_unconstrained_geometry(bounds),
            None => positioner.get_geometry(),
        }
    }

    /// Ana pencere kapandıysa kalan pencereyi split'e yayar (açılış ekranından sonraki pencere).
    fn promote_root_toplevel(&mut self, sref: SurfaceRef) {
        let Some(record) = self.surfaces.get_mut(&sref) else {
            return;
        };
        let alive = |id: &ObjectId, r: &SurfaceRecord| {
            r.toplevels
                .iter()
                .any(|t| t.alive() && t.wl_surface().id() == *id)
        };
        if record
            .root_toplevel
            .as_ref()
            .is_some_and(|id| alive(id, record))
        {
            return;
        }
        let next = record
            .toplevels
            .iter()
            .find(|t| t.alive() && t.parent().is_none())
            .or_else(|| record.toplevels.iter().find(|t| t.alive()))
            .cloned();
        record.root_toplevel = next.as_ref().map(|t| t.wl_surface().id());
        if let Some(toplevel) = next {
            apply_root_toplevel_state(&toplevel, record.desired_size);
            if toplevel.is_initial_configure_sent() {
                toplevel.send_configure();
            }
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
        s.size = logical_size(size);
        s.decoration_mode = Some(DecorationMode::ServerSide);
        s.states.set(xdg_toplevel::State::Activated);
        s.states.set(xdg_toplevel::State::Maximized);
        s.states.set(xdg_toplevel::State::TiledTop);
        s.states.set(xdg_toplevel::State::TiledBottom);
        s.states.set(xdg_toplevel::State::TiledLeft);
        s.states.set(xdg_toplevel::State::TiledRight);
    });
}

fn logical_size(size: Size) -> Option<SmSize<i32, Logical>> {
    (size.width > 0 && size.height > 0).then(|| {
        SmSize::from((
            i32::try_from(size.width).unwrap_or(i32::MAX),
            i32::try_from(size.height).unwrap_or(i32::MAX),
        ))
    })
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

    fn new_surface(&mut self, surface: &WlSurface) {
        // İstemcinin GPU işi bitmeden commit uygulanmaz (örtük eşzamanlama).
        add_pre_commit_hook::<Self, _>(surface, |state, _dh, surface| {
            let dmabuf = with_states(surface, |states| {
                let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                match attrs.pending().buffer.as_ref() {
                    Some(BufferAssignment::NewBuffer(buffer)) => get_dmabuf(buffer).cloned().ok(),
                    _ => None,
                }
            });
            let (Some(dmabuf), Some(client)) = (dmabuf, surface.client()) else {
                return;
            };
            let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ) else {
                return;
            };
            let added = state.loop_handle.insert_source(source, move |_, _, state| {
                if let Some(data) = client.get_data::<ClientState>() {
                    let dh = state.display_handle.clone();
                    data.compositor_state.blocker_cleared(state, &dh);
                }
                Ok(())
            });
            if added.is_ok() {
                add_blocker(surface, blocker);
            }
        });
    }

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
            record.part_ids.remove(&surface.id());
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
        let geo = self.popup_geometry(&surface, &positioner);
        surface.with_pending_state(|s| {
            s.positioner = positioner;
            s.geometry = geo;
        });
        if let Some(record) = self.surfaces.get_mut(&sref) {
            record.ensure_part(surface.wl_surface(), false);
            record.popups.push(surface);
        }
    }

    fn grab(&mut self, surface: PopupSurface, _seat: WlSeat, _serial: Serial) {
        let Some(sref) = surface_ref_of_wl(surface.wl_surface()) else {
            return;
        };
        if let Some(record) = self.surfaces.get_mut(&sref) {
            record.grabs.push(surface);
            self.refresh_keyboard_focus();
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        let geo = self.popup_geometry(&surface, &positioner);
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
        self.promote_root_toplevel(sref);
        self.refresh_keyboard_focus();
        self.emit_layout_if_changed(sref);
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        let Some(sref) = surface_ref_of_wl(surface.wl_surface()) else {
            return;
        };
        if let Some(record) = self.surfaces.get_mut(&sref) {
            record.remove_surface(&surface.wl_surface().id());
        }
        self.refresh_keyboard_focus();
        self.emit_layout_if_changed(sref);
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        if let Some(owner) = surface_ref_of_wl(surface.wl_surface()) {
            let id = with_states(surface.wl_surface(), |s| {
                s.data_map
                    .get::<XdgToplevelSurfaceData>()
                    .and_then(|d| d.lock().ok()?.app_id.clone())
            });
            if let Some(id) = id {
                self.events.push(WaylandEvent::AppId(owner, id))
            }
        }
    }
    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        _: Option<smithay::reexports::wayland_server::protocol::wl_output::WlOutput>,
    ) {
        self.request_zoom(surface, true);
    }
    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        self.request_zoom(surface, false);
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

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        let ok = self.dmabuf.as_ref().is_some_and(|support| {
            dmabuf_image(&dmabuf).is_some_and(|image| {
                let format = dmabuf.format();
                support
                    .formats
                    .contains(&(format.code as u32, format.modifier.into()))
                    && (support.can_import)(&image)
            })
        });
        if ok {
            let _ = notifier.successful::<Self>();
        } else {
            notifier.failed();
        }
    }
}

enum Content {
    Shm(shm::CopiedBuffer),
    Dmabuf(DmabufImage, BufferLease),
}

/// Tek düzlemli, düz yönlü ve biçimi bilinen tamponu renderer'ın diline çevirir.
fn dmabuf_image(dmabuf: &Dmabuf) -> Option<DmabufImage> {
    if dmabuf.num_planes() != 1 || dmabuf.y_inverted() {
        return None;
    }
    let format = dmabuf.format();
    let &(_, pixel, alpha) = DRM_FORMATS
        .iter()
        .find(|(code, ..)| *code == format.code as u32)?;
    let size = dmabuf.size();
    Some(DmabufImage {
        layout: PixelLayout {
            width: u32::try_from(size.w).ok()?,
            height: u32::try_from(size.h).ok()?,
            stride: dmabuf.strides().next()?,
            format: pixel,
            alpha,
        },
        fd: Arc::new(dmabuf.handles().next()?.try_clone_to_owned().ok()?),
        offset: dmabuf.offsets().next()?,
        modifier: format.modifier.into(),
    })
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

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let client = focused
            .filter(|s| !self.is_isolated(s))
            .and_then(Resource::client);
        smithay::wayland::selection::data_device::set_data_device_focus(
            &self.display_handle,
            seat,
            client,
        );
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        let name = match image {
            CursorImageStatus::Hidden => None,
            CursorImageStatus::Named(icon) => Some(icon.name()),
            // İstemcinin çizdiği imleç resmi taşınmaz; host'un oku kalır.
            CursorImageStatus::Surface(_) => Some("default"),
        };
        if self.cursor != name {
            self.cursor = name;
            self.events.push(WaylandEvent::Cursor(name));
        }
    }
}

impl ClientDndGrabHandler for State {}

impl DataDeviceHandler for State {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

/// GTK3 yalnızca bu eski protokolü tanır; olmazsa split içinde kendi başlık çubuğunu çizer.
impl KdeDecorationHandler for State {
    fn kde_decoration_state(&self) -> &KdeDecorationState {
        &self.kde_decoration_state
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
delegate_dmabuf!(State);
delegate_xdg_decoration!(State);
delegate_kde_decoration!(State);
delegate_global_dispatch!(State: [WlShm: ()] => ShmState);
delegate_dispatch!(State: [WlShm: ()] => ShmState);
delegate_dispatch!(State: [WlBuffer: ShmBufferUserData] => ShmState);
delegate_output!(State);
delegate_seat!(State);
// `delegate_data_device!` yerine elle: yalıtılmış istemcinin seçimi süzülür (bkz. `state/data.rs`).
delegate_global_dispatch!(State: [WlDataDeviceManager: ()] => DataDeviceState);
delegate_dispatch!(State: [WlDataDeviceManager: ()] => DataDeviceState);
delegate_dispatch!(State: [WlDataSource: DataSourceUserData] => DataDeviceState);
delegate_viewporter!(State);
delegate_cursor_shape!(State);

/// Fare tekerleği tam adımlarla gelir (`nvgui_core::input::WHEEL_LINE_PX`). Uygulama
/// tekerlek olduğunu bilince adım başına kendi kaydırma miktarını kullanır.
fn wheel_steps(dx: f32, dy: f32) -> Option<(i32, i32)> {
    let step = |v: f32| {
        let n = v / nvgui_core::input::WHEEL_LINE_PX;
        (n.fract() == 0.0 && n.abs() < 1000.0).then_some(n as i32)
    };
    match (step(dx)?, step(dy)?) {
        (0, 0) => None,
        steps => Some(steps),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn whole_steps_are_a_wheel_and_the_rest_is_a_touchpad() {
        use super::wheel_steps;
        assert_eq!(wheel_steps(0.0, 15.0), Some((0, 1)));
        assert_eq!(wheel_steps(-30.0, 0.0), Some((-2, 0)));
        assert_eq!(wheel_steps(0.0, 7.5), None);
        assert_eq!(wheel_steps(1.25, 15.0), None);
        assert_eq!(wheel_steps(0.0, 0.0), None);
        assert_eq!(wheel_steps(0.0, f32::NAN), None);
    }

    use std::{
        os::unix::net::UnixStream,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering},
            mpsc,
        },
        thread,
        time::{Duration, Instant},
    };

    use calloop::EventLoop;
    use nvgui_core::{geometry::Size, id::SurfaceId};
    use smithay::reexports::wayland_server::Display;
    use wayland_client::{
        Connection, Dispatch, QueueHandle, delegate_noop,
        protocol::{
            wl_compositor::WlCompositor,
            wl_registry::{self, WlRegistry},
            wl_surface::WlSurface,
        },
    };
    use wayland_protocols::xdg::shell::client::{
        xdg_popup::{self, XdgPopup},
        xdg_positioner::XdgPositioner,
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::XdgToplevel,
        xdg_wm_base::{self, XdgWmBase},
    };

    use super::*;

    #[derive(Default)]
    struct TestClient {
        compositor: Option<WlCompositor>,
        wm_base: Option<XdgWmBase>,
    }

    impl Dispatch<WlRegistry, ()> for TestClient {
        fn event(
            state: &mut Self,
            registry: &WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
            {
                match interface.as_str() {
                    "wl_compositor" => {
                        state.compositor = Some(registry.bind(name, version.min(6), qh, ()));
                    }
                    "xdg_wm_base" => {
                        state.wm_base = Some(registry.bind(name, version.min(6), qh, ()));
                    }
                    _ => {}
                }
            }
        }
    }

    impl Dispatch<XdgWmBase, ()> for TestClient {
        fn event(
            _: &mut Self,
            wm_base: &XdgWmBase,
            event: xdg_wm_base::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_wm_base::Event::Ping { serial } = event {
                wm_base.pong(serial);
            }
        }
    }

    impl Dispatch<XdgSurface, ()> for TestClient {
        fn event(
            _: &mut Self,
            xdg_surface: &XdgSurface,
            event: xdg_surface::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_surface::Event::Configure { serial } = event {
                xdg_surface.ack_configure(serial);
            }
        }
    }

    impl Dispatch<XdgPopup, ()> for TestClient {
        fn event(
            _: &mut Self,
            _: &XdgPopup,
            _: xdg_popup::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    delegate_noop!(TestClient: ignore WlCompositor);
    delegate_noop!(TestClient: ignore WlSurface);
    delegate_noop!(TestClient: ignore XdgToplevel);
    delegate_noop!(TestClient: ignore XdgPositioner);

    #[test]
    fn destroyed_cleans_part_ids_for_popup_and_root() {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "nvgui-wl-partids-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("geçici dizin");

        let mut display: Display<State> = Display::new().expect("display");
        let mut dh = display.handle();
        let event_loop: EventLoop<'static, State> = EventLoop::try_new().expect("event loop");
        let (cmd_tx, _cmd_rx) = calloop::channel::channel();
        let events = Arc::new(EventQueue::new(Arc::new(|| {})));
        let pending = Arc::new(AtomicBool::new(false));
        let mut state = State::new(
            &dh,
            dir.clone(),
            Size {
                width: 320,
                height: 240,
            },
            None,
            None,
            event_loop.handle(),
            cmd_tx,
            events,
            pending,
        )
        .expect("state");

        let sref = SurfaceRef {
            id: SurfaceId(99),
            generation: 0,
        };
        state.surfaces.insert(
            sref,
            SurfaceRecord::new(
                dir.join("unused.sock"),
                Size {
                    width: 320,
                    height: 240,
                },
                None,
            ),
        );

        let (server_stream, client_stream) = UnixStream::pair().expect("socketpair");
        server_stream.set_nonblocking(true).expect("nonblock");
        dh.insert_client(server_stream, Arc::new(ClientState::new(sref)))
            .expect("insert_client");

        let (step_tx, step_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel();
        let client_thread = thread::spawn(move || {
            let conn = Connection::from_socket(client_stream).expect("conn");
            let mut queue = conn.new_event_queue();
            let qh = queue.handle();
            let mut cs = TestClient::default();
            let _reg = conn.display().get_registry(&qh, ());
            queue.roundtrip(&mut cs).expect("reg roundtrip");

            let comp = cs.compositor.clone().expect("wl_compositor");
            let wm = cs.wm_base.clone().expect("xdg_wm_base");
            let root_wl = comp.create_surface(&qh, ());
            let root_xdg = wm.get_xdg_surface(&root_wl, &qh, ());
            let root_tl = root_xdg.get_toplevel(&qh, ());
            root_wl.commit();
            queue.roundtrip(&mut cs).expect("root roundtrip");

            let pos = wm.create_positioner(&qh, ());
            pos.set_size(40, 30);
            pos.set_anchor_rect(0, 0, 10, 10);
            let popup_wl = comp.create_surface(&qh, ());
            let popup_xdg = wm.get_xdg_surface(&popup_wl, &qh, ());
            let popup = popup_xdg.get_popup(Some(&root_xdg), &pos, &qh, ());
            popup_wl.commit();
            queue.roundtrip(&mut cs).expect("popup roundtrip");
            step_tx.send("created").expect("send created");
            go_rx.recv_timeout(Duration::from_secs(5)).expect("go 1");

            popup.destroy();
            popup_xdg.destroy();
            popup_wl.destroy();
            queue.roundtrip(&mut cs).expect("popup destroy roundtrip");
            step_tx
                .send("popup_destroyed")
                .expect("send popup_destroyed");
            go_rx.recv_timeout(Duration::from_secs(5)).expect("go 2");

            root_tl.destroy();
            root_xdg.destroy();
            root_wl.destroy();
            queue.roundtrip(&mut cs).expect("root destroy roundtrip");
            step_tx.send("root_destroyed").expect("send root_destroyed");
        });

        let wait_step = |expected: &str, state: &mut State, display: &mut Display<State>| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                display.dispatch_clients(state).expect("dispatch");
                display.flush_clients().expect("flush");
                match step_rx.try_recv() {
                    Ok(msg) => {
                        assert_eq!(msg, expected);
                        return;
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                    Err(mpsc::TryRecvError::Disconnected) => {
                        panic!("istemci thread'i {expected} beklenirken kapandı");
                    }
                }
                assert!(Instant::now() < deadline, "zaman aşımı: {expected}");
                thread::sleep(Duration::from_millis(5));
            }
        };

        wait_step("created", &mut state, &mut display);
        assert_eq!(state.surfaces[&sref].part_ids.len(), 2);

        go_tx.send(()).expect("go 1");
        wait_step("popup_destroyed", &mut state, &mut display);
        assert_eq!(state.surfaces[&sref].part_ids.len(), 1);

        go_tx.send(()).expect("go 2");
        wait_step("root_destroyed", &mut state, &mut display);
        assert!(state.surfaces[&sref].part_ids.is_empty());

        client_thread.join().expect("client join");
        let _ = fs::remove_dir_all(&dir);
    }
}
