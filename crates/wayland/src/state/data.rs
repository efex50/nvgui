use super::*;
use nvgui_core::clipboard::{Data, Pipe, URI, supported};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle,
    backend::ClientId,
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_surface::WlSurface,
    },
};
use smithay::{
    input::pointer::GrabStartData,
    reexports::wayland_server::protocol::wl_data_device_manager::DndAction,
    wayland::selection::{
        SelectionSource, SelectionTarget,
        data_device::{
            DataDeviceUserData, SourceMetadata, clear_data_device_selection,
            request_data_device_client_selection, set_data_device_focus, set_data_device_selection,
            start_dnd,
        },
    },
};
use std::{
    collections::HashSet,
    os::fd::OwnedFd,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Transfer {
    seq: u64,
    drag: Option<(u64, ImageKey)>,
    isolated: HashSet<SurfaceRef>,
    mime: bool,
    copy: bool,
    paste: Option<(SurfaceRef, bool, Instant)>,
}

/// Qt odağı bir olay turu sonra işler; `enter` ile aynı anda gelen kısayolu yutar.
const FOCUS_SETTLE: Duration = Duration::from_millis(80);

impl SelectionHandler for State {
    type SelectionUserData = u64;
    fn new_selection(&mut self, ty: SelectionTarget, src: Option<SelectionSource>, _: Seat<Self>) {
        if ty != SelectionTarget::Clipboard {
            return;
        }
        self.transfer.seq = self.transfer.seq.wrapping_add(1);
        let mut mimes = src.map(|s| s.mime_types()).unwrap_or_default();
        mimes.retain(|m| supported(m));
        mimes.sort();
        mimes.dedup();
        self.events
            .push(WaylandEvent::Data(Data::Offer(self.transfer.seq, mimes)));
    }
    fn send_selection(
        &mut self,
        ty: SelectionTarget,
        mime: String,
        fd: OwnedFd,
        _: Seat<Self>,
        id: &u64,
    ) {
        if ty == SelectionTarget::Clipboard
            && supported(&mime)
            && self
                .keyboard_owner
                .is_some_and(|o| !self.transfer.isolated.contains(&o))
        {
            self.events
                .push(WaylandEvent::Data(Data::Read(*id, mime, fd.into())));
        }
    }
}

/// Smithay seçimi `new_selection` ne derse desin kurar ve öbür uygulamalara sunar;
/// yalıtılmış istemcinin isteği bu yüzden ona hiç ulaşmaz.
impl Dispatch<WlDataDevice, DataDeviceUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        device: &WlDataDevice,
        request: wl_data_device::Request,
        data: &DataDeviceUserData,
        dh: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        let isolated = client
            .get_data::<ClientState>()
            .is_some_and(|c| state.transfer.isolated.contains(&c.surface));
        if isolated && matches!(request, wl_data_device::Request::SetSelection { .. }) {
            return;
        }
        <DataDeviceState as Dispatch<WlDataDevice, DataDeviceUserData, Self>>::request(
            state, client, device, request, data, dh, init,
        );
    }

    fn destroyed(
        state: &mut Self,
        client: ClientId,
        device: &WlDataDevice,
        data: &DataDeviceUserData,
    ) {
        <DataDeviceState as Dispatch<WlDataDevice, DataDeviceUserData, Self>>::destroyed(
            state, client, device, data,
        );
    }
}

impl State {
    pub(crate) fn isolate(&mut self, owner: SurfaceRef) {
        self.transfer.isolated.insert(owner);
        if self.keyboard_owner == Some(owner) {
            set_data_device_focus(&self.display_handle, &self.seat, None);
        }
        if self.transfer.drag.is_some_and(|(_, k)| k.owner == owner) {
            self.end_drag(false);
        }
    }

    pub(super) fn remove_isolated(&mut self, owner: SurfaceRef) {
        self.transfer.isolated.remove(&owner);
    }

    pub(super) fn clear_isolated(&mut self) {
        self.transfer.isolated.clear();
    }

    pub(crate) fn is_isolated(&self, surface: &WlSurface) -> bool {
        surface_ref_of_wl(surface).is_some_and(|o| self.transfer.isolated.contains(&o))
    }

    pub(crate) fn selection(&mut self, data: Data) {
        match data {
            Data::Offer(_, m) if m.is_empty() => {
                clear_data_device_selection(&self.display_handle, &self.seat)
            }
            Data::Offer(id, m) => {
                set_data_device_selection(&self.display_handle, &self.seat, m, id)
            }
            Data::Read(id, m, Pipe(Some(fd))) if self.transfer.seq == id => match fd.try_clone() {
                Ok(fd) => {
                    if let Err(e) = request_data_device_client_selection(&self.seat, m, fd) {
                        tracing::warn!(%e,"istemci panosu alınamadı")
                    }
                }
                Err(e) => tracing::warn!(%e,"pano borusu çoğaltılamadı"),
            },
            _ => {}
        }
    }

    pub(crate) fn paste(&mut self, owner: SurfaceRef, shift: bool) {
        self.flush_paste();
        self.transfer.paste = Some((owner, shift, self.focused_at + FOCUS_SETTLE));
    }

    /// Zamanı gelen yapıştırmayı yapar; gelmediyse ne zaman geleceğini döner.
    pub(crate) fn tick_paste(&mut self) -> Option<Instant> {
        let at = self.transfer.paste?.2;
        if Instant::now() < at {
            return Some(at);
        }
        self.flush_paste();
        None
    }

    pub(super) fn flush_paste(&mut self) {
        if let Some((owner, shift, _)) = self.transfer.paste.take() {
            self.press_paste(owner, shift);
        }
    }

    fn press_paste(&mut self, owner: SurfaceRef, shift: bool) {
        if self.keyboard_owner != Some(owner) || self.keyboard.current_focus().is_none() {
            return;
        }
        let kb = self.keyboard.clone();
        let held = kb.pressed_keys();
        let mut key = |code: u32, down: bool| {
            let time = self.now_ms();
            kb.input(
                self,
                Keycode::new(code + 8),
                if down {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                },
                next_serial(),
                time,
                |_, _, _| FilterResult::Forward::<()>,
            );
        };
        let ctrl = ![29, 97].iter().any(|c| held.contains(&Keycode::new(c + 8)));
        let shifts: Vec<u32> = [42, 54]
            .into_iter()
            .filter(|c| held.contains(&Keycode::new(c + 8)))
            .collect();
        if ctrl {
            key(29, true)
        }
        if shift && shifts.is_empty() {
            key(42, true)
        }
        if !shift {
            for &code in &shifts {
                key(code, false)
            }
        }
        key(47, true);
        key(47, false);
        if !shift {
            for &code in &shifts {
                key(code, true)
            }
        }
        if shift && shifts.is_empty() {
            key(42, false)
        }
        if ctrl {
            key(29, false)
        }
    }

    pub(crate) fn drag(&mut self, id: u64, target: ImageKey, p: Point) {
        if self.transfer.isolated.contains(&target.owner) {
            self.end_drag(false);
            self.events
                .push(WaylandEvent::Data(Data::Accept(id, false)));
            return;
        }
        if self.transfer.drag.is_some_and(|(_, old)| old != target) {
            self.end_drag(false)
        }
        if self.transfer.drag.is_none() {
            if self.pointer.is_grabbed() || self.find_part_surface(target).is_none() {
                return;
            }
            let start = GrabStartData {
                focus: None,
                button: 0x110,
                location: self.pointer.current_location(),
            };
            start_dnd(
                &self.display_handle.clone(),
                &self.seat.clone(),
                self,
                next_serial(),
                Some(start),
                None,
                SourceMetadata {
                    mime_types: vec![URI.into()],
                    dnd_action: DndAction::Copy,
                },
            );
            self.transfer.mime = false;
            self.transfer.copy = false;
        }
        self.transfer.drag = Some((id, target));
        self.handle_pointer(target, p, PointerEvent::Motion { position: p });
        self.report_accept();
    }
    fn report_accept(&self) {
        if let Some((id, _)) = self.transfer.drag {
            self.events.push(WaylandEvent::Data(Data::Accept(
                id,
                self.transfer.mime && self.transfer.copy,
            )));
        }
    }
    pub(crate) fn end_drag(&mut self, drop: bool) {
        if self.transfer.drag.take().is_none() {
            return;
        }
        let pointer = self.pointer.clone();
        let time = self.now_ms();
        if !drop || !self.transfer.mime || !self.transfer.copy {
            pointer.motion(
                self,
                None,
                &MotionEvent {
                    location: pointer.current_location(),
                    time,
                    serial: next_serial(),
                },
            );
        }
        pointer.unset_grab(self, next_serial(), time);
        pointer.frame(self);
    }

    pub(super) fn request_zoom(&mut self, surface: ToplevelSurface, on: bool) {
        if let Some(owner) = surface_ref_of_wl(surface.wl_surface()) {
            configure(&surface, on);
            self.events.push(WaylandEvent::Fullscreen(owner, on));
        }
    }
    pub(crate) fn set_fullscreen(&self, owner: SurfaceRef, on: bool) {
        if let Some(record) = self.surfaces.get(&owner) {
            for t in &record.toplevels {
                if t.alive() && record.root_toplevel.as_ref() == Some(&t.wl_surface().id()) {
                    configure(t, on)
                }
            }
        }
    }
}
fn configure(t: &ToplevelSurface, on: bool) {
    t.with_pending_state(|s| {
        if on {
            s.states.set(xdg_toplevel::State::Fullscreen);
        } else {
            s.states.unset(xdg_toplevel::State::Fullscreen);
        }
    });
    if t.is_initial_configure_sent() {
        t.send_configure();
    }
}

impl ServerDndGrabHandler for State {
    fn accept(&mut self, mime: Option<String>, _: Seat<Self>) {
        self.transfer.mime = mime.as_deref() == Some(URI);
        self.report_accept();
    }
    fn action(&mut self, action: DndAction, _: Seat<Self>) {
        self.transfer.copy = action == DndAction::Copy;
        self.report_accept();
    }
    fn send(&mut self, mime: String, fd: OwnedFd, _: Seat<Self>) {
        if mime == URI {
            self.events.push(WaylandEvent::DropRead(Arc::new(fd)))
        }
    }
}
