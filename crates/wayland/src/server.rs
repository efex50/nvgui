//! Compositor calloop döngüsü ve soket kaynakları.

use std::{
    io,
    os::fd::AsFd,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};

use calloop::{
    EventLoop, Interest, Mode, PostAction,
    channel::{Channel, Event as ChannelEvent, Sender},
    generic::Generic,
    timer::{TimeoutAction, Timer},
};
use nvgui_core::{frame::DmabufSupport, geometry::Size};
use smithay::reexports::wayland_server::Display;

use crate::{
    WaylandCmd,
    runtime::{EventQueue, WaylandError, panic_message},
    state::{ClientState, State},
};

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_loop(
    runtime_dir: PathBuf,
    output_size: Size,
    keymap: Option<String>,
    dmabuf: Option<DmabufSupport>,
    cmd_tx: Sender<WaylandCmd>,
    events: Arc<EventQueue>,
    pending_callbacks: Arc<AtomicBool>,
    cmd_rx: Channel<WaylandCmd>,
    init_tx: mpsc::SyncSender<Result<(), WaylandError>>,
    initialized: Arc<AtomicBool>,
    #[cfg(test)] panic_on_tick: Option<Arc<AtomicBool>>,
) {
    let mut display: Display<State> = match Display::new() {
        Ok(d) => d,
        Err(err) => {
            let _ = init_tx.send(Err(WaylandError::DisplayInit(err.to_string())));
            return;
        }
    };
    let dh = display.handle();

    let mut event_loop: EventLoop<'static, State> = match EventLoop::try_new() {
        Ok(el) => el,
        Err(err) => {
            let _ = init_tx.send(Err(WaylandError::EventLoop(err.to_string())));
            return;
        }
    };
    let mut state = match State::new(
        &dh,
        runtime_dir,
        output_size,
        keymap,
        dmabuf,
        event_loop.handle(),
        cmd_tx,
        events,
        pending_callbacks,
    ) {
        Ok(s) => s,
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };

    let loop_handle = event_loop.handle();
    let loop_signal = event_loop.get_signal();

    let display_fd = match display.as_fd().try_clone_to_owned() {
        Ok(fd) => fd,
        Err(err) => {
            let _ = init_tx.send(Err(WaylandError::EventLoop(err.to_string())));
            return;
        }
    };

    let display_token = match loop_handle.insert_source(
        Generic::new(display_fd, Interest::READ, Mode::Level),
        |_, _, _state| Ok(PostAction::Continue),
    ) {
        Ok(t) => t,
        Err(err) => {
            let _ = init_tx.send(Err(WaylandError::EventLoop(err.to_string())));
            return;
        }
    };

    let mut cmd_queue = Vec::new();
    let mut needs_shutdown = false;
    let cmd_slot = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let cmd_slot_cb = std::rc::Rc::clone(&cmd_slot);

    let cmd_token = match loop_handle.insert_source(cmd_rx, move |event, _, _state| match event {
        ChannelEvent::Msg(cmd) => cmd_slot_cb.borrow_mut().push(cmd),
        ChannelEvent::Closed => cmd_slot_cb.borrow_mut().push(WaylandCmd::Shutdown),
    }) {
        Ok(t) => t,
        Err(err) => {
            let _ = init_tx.send(Err(WaylandError::EventLoop(err.to_string())));
            return;
        }
    };

    let timer_fired = std::rc::Rc::new(std::cell::Cell::new(false));
    let timer_fired_cb = std::rc::Rc::clone(&timer_fired);
    let mut timer_token = None;

    initialized.store(true, Ordering::Release);
    let _ = init_tx.send(Ok(()));

    let loop_res = catch_unwind(AssertUnwindSafe(|| {
        loop {
            if let Err(err) = event_loop.dispatch(None, &mut state) {
                tracing::error!(error = %err, "calloop dispatch hatası");
                break;
            }

            // 1) Bekleyen komutları işle.
            cmd_queue.append(&mut *cmd_slot.borrow_mut());
            let mut arm_timer = false;
            for cmd in cmd_queue.drain(..) {
                match cmd {
                    WaylandCmd::Isolate(owner) => state.isolate(owner),
                    WaylandCmd::Data(data) => state.selection(data),
                    WaylandCmd::Paste(owner, shift) => {
                        state.paste(owner, shift);
                        arm_timer = true;
                    }
                    WaylandCmd::Drag(id, key, p) => state.drag(id, key, p),
                    WaylandCmd::EndDrag(drop) => state.end_drag(drop),
                    WaylandCmd::Fullscreen(owner, on) => state.set_fullscreen(owner, on),
                    WaylandCmd::Spawn(sref, spec) => {
                        if let Some(listener) = state.spawn_surface(sref, spec) {
                            let mut dh_clone = dh.clone();
                            let res = loop_handle.insert_source(
                                Generic::new(listener, Interest::READ, Mode::Level),
                                move |_, listener, _state| {
                                    loop {
                                        match listener.accept() {
                                            Ok((stream, _)) => {
                                                if let Err(err) = dh_clone.insert_client(
                                                    stream,
                                                    Arc::new(ClientState::new(sref)),
                                                ) {
                                                    tracing::warn!(
                                                        surface = ?sref,
                                                        error = %err,
                                                        "istemci eklenemedi"
                                                    );
                                                }
                                            }
                                            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                                                break;
                                            }
                                            Err(err) => {
                                                tracing::warn!(
                                                    surface = ?sref,
                                                    error = %err,
                                                    "accept hatası"
                                                );
                                                break;
                                            }
                                        }
                                    }
                                    Ok(PostAction::Continue)
                                },
                            );
                            match res {
                                Ok(token) => {
                                    if let Some(record) = state.surfaces.get_mut(&sref) {
                                        record.listener_token = Some(token);
                                    }
                                    arm_timer = true;
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        surface = ?sref,
                                        error = %err,
                                        "soket calloop'a eklenemedi"
                                    );
                                    if let Some(mut record) = state.surfaces.remove(&sref) {
                                        if let Some(mut proc) = record.process.take() {
                                            proc.terminate_blocking();
                                        }
                                        let _ = std::fs::remove_file(&record.socket_path);
                                    }
                                    state.events.push(crate::WaylandEvent::Failed(
                                        sref,
                                        format!("soket izlenemedi: {err}"),
                                    ));
                                }
                            }
                        }
                    }
                    WaylandCmd::Configure(sref, size) => state.configure_surface(sref, size),
                    WaylandCmd::Visible(sref, visible) => state.set_visible(sref, visible),
                    WaylandCmd::KeyboardFocus(target) => state.set_keyboard_focus(target),
                    WaylandCmd::Key(ev) => state.handle_key(ev),
                    WaylandCmd::Pointer {
                        target,
                        local,
                        event,
                    } => state.handle_pointer(target, local, event),
                    WaylandCmd::Keymap(km) => state.set_keymap(km),
                    WaylandCmd::LayoutGroup(group) => state.set_layout_group(group),
                    WaylandCmd::RepeatInfo { rate, delay } => state.set_repeat_info(rate, delay),
                    WaylandCmd::FrameTick => {
                        #[cfg(test)]
                        if let Some(trigger) = &panic_on_tick
                            && trigger.load(Ordering::Acquire)
                        {
                            panic!("test compositor paniği");
                        }
                        state.frame_tick();
                    }
                    // Döngünün sonunda zaten gönderilir.
                    WaylandCmd::Flush => {}
                    WaylandCmd::Close(sref) => {
                        state.close_surface(sref);
                        arm_timer = true;
                    }
                    WaylandCmd::Terminate(sref) => {
                        state.terminate_surface(sref);
                        arm_timer = true;
                    }
                    WaylandCmd::Shutdown => {
                        needs_shutdown = true;
                    }
                }
            }

            // 2) Wayland istemcilerini işle.
            if let Err(err) = display.dispatch_clients(&mut state) {
                tracing::warn!(error = %err, "display dispatch hatası");
            }

            state.watch_exits(|fd| {
                let flag = std::rc::Rc::clone(&timer_fired_cb);
                loop_handle
                    .insert_source(
                        Generic::new(fd, Interest::READ, Mode::Level),
                        move |_, _, _| {
                            flag.set(true);
                            Ok(PostAction::Remove)
                        },
                    )
                    .inspect_err(|err| tracing::warn!(error = %err, "süreç çıkışı izlenemedi"))
                    .is_ok()
            });

            // 3) Çocuk süreçleri topla / Close zaman aşımlarını işlet.
            if arm_timer || timer_fired.replace(false) {
                if let Some(token) = timer_token.take() {
                    loop_handle.remove(token);
                }
                let paste_at = state.tick_paste();
                let next = state.tick_processes().into_iter().chain(paste_at).min();
                if let Some(next_at) = next {
                    let dur = next_at.saturating_duration_since(Instant::now());
                    let flag = std::rc::Rc::clone(&timer_fired_cb);
                    match loop_handle.insert_source(Timer::from_duration(dur), move |_, _, _| {
                        flag.set(true);
                        TimeoutAction::Drop
                    }) {
                        Ok(token) => timer_token = Some(token),
                        Err(err) => tracing::warn!(error = %err, "zamanlayıcı eklenemedi"),
                    }
                }
            }

            // 4) Kapanan yüzeylerin dinleme soketlerini calloop'tan kaldır.
            for token in state.pending_listener_removals.drain(..) {
                loop_handle.remove(token);
            }

            if let Err(err) = display.flush_clients() {
                tracing::warn!(error = %err, "display flush hatası");
            }

            if needs_shutdown {
                loop_signal.stop();
                break;
            }
        }

        state.shutdown_all();
        for token in state.pending_listener_removals.drain(..) {
            loop_handle.remove(token);
        }
        if let Some(token) = timer_token.take() {
            loop_handle.remove(token);
        }
        loop_handle.remove(cmd_token);
        loop_handle.remove(display_token);
    }));

    if let Err(payload) = loop_res {
        let msg = panic_message(payload);
        tracing::error!(panic = %msg, "compositor thread'i panikledi");
        state.fail_all_and_terminate(format!("compositor panikledi: {msg}"));
    }
}
