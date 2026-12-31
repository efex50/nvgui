//! Arka planda `$NVIM` Unix soketi üzerinden msgpack-rpc istemcisi.

use crate::{Inner, Kind, MAX_ID, VideoStatus, lock_unpoison};
use rmpv::Value;
use std::collections::HashMap;
use std::io::{self, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const MSG_REQUEST: u64 = 0;
const MSG_RESPONSE: u64 = 1;
const MSG_NOTIFICATION: u64 = 2;

const MSGID_API_INFO: u64 = 1;
const MSGID_HELLO: u64 = 2;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_millis(250);
const MIN_BACKOFF: Duration = Duration::from_millis(50);
const MAX_BACKOFF: Duration = Duration::from_millis(500);
const MAX_DECODE_DEPTH: usize = 64;

pub(crate) enum Msg {
    SyncSurface(u8, u64),
    Video {
        id: u8,
        uid: u64,
        pause: Option<bool>,
        seek: Option<f64>,
        relative: bool,
        volume: Option<u8>,
    },
    Remove(u8, u64),
    Bye,
    Reply {
        conn_id: u64,
        msgid: u64,
        error: Value,
        result: Value,
    },
    Event {
        conn_id: u64,
        map: Vec<(Value, Value)>,
    },
    ServerRequest {
        conn_id: u64,
        msgid: u64,
    },
    Disconnected(u64),
}

struct RetryRead<R>(R);

impl<R: Read> Read for RetryRead<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.0.read(buf) {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                other => return other,
            }
        }
    }
}

struct Conn {
    writer: UnixStream,
    reader: Option<JoinHandle<()>>,
}

impl Conn {
    fn shutdown(mut self) {
        let _ = self.writer.shutdown(Shutdown::Both);
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }
}

enum Handshake {
    Ok {
        chan: u64,
        attached: bool,
        pending_events: Vec<Vec<(Value, Value)>>,
    },
    Retry,
    Reject,
    Exit,
}

pub(crate) fn run(path: PathBuf, inner: Weak<Inner>, tx: Sender<Msg>, rx: Receiver<Msg>) {
    let mut conn_id: u64 = 0;
    let mut backoff = MIN_BACKOFF;

    loop {
        conn_id = conn_id.wrapping_add(1);
        let Some(mut conn) = connect_once(&path, conn_id, &tx) else {
            if wait_backoff(&rx, backoff) {
                return;
            }
            backoff = next_backoff(backoff);
            continue;
        };

        let (chan, attached, pending_events) = match handshake(&mut conn.writer, conn_id, &rx) {
            Handshake::Ok {
                chan,
                attached,
                pending_events,
            } => (chan, attached, pending_events),
            Handshake::Retry => {
                conn.shutdown();
                if wait_backoff(&rx, backoff) {
                    return;
                }
                backoff = next_backoff(backoff);
                continue;
            }
            Handshake::Reject | Handshake::Exit => {
                conn.shutdown();
                return;
            }
        };

        backoff = MIN_BACKOFF;
        let Some(shared) = inner.upgrade() else {
            let _ = write_bye(&mut conn.writer, chan);
            conn.shutdown();
            return;
        };
        {
            let mut state = lock_unpoison(&shared.state);
            state.chan = Some(chan);
            if state.attached != attached {
                state.attached = attached;
                state.changed = true;
            }
            for entry in state.surfaces.values_mut() {
                entry.sent_spec = None;
                entry.sent_any = false;
            }
        }
        drop(shared);

        let mut active: HashMap<u8, u64> = HashMap::new();
        let mut alive = true;
        let mut exit = false;
        if attached {
            let Some(shared) = inner.upgrade() else {
                let _ = write_bye(&mut conn.writer, chan);
                conn.shutdown();
                return;
            };
            if sync_all_live(&shared, &mut conn.writer, chan, &mut active).is_err() {
                alive = false;
            }
        }
        if alive {
            for map in pending_events {
                let Some(shared) = inner.upgrade() else {
                    let _ = write_bye(&mut conn.writer, chan);
                    conn.shutdown();
                    return;
                };
                if handle_event(&shared, &mut conn.writer, chan, &mut active, &map).is_err() {
                    alive = false;
                    break;
                }
            }
        }

        while alive {
            match rx.recv() {
                Ok(Msg::SyncSurface(id, uid)) => {
                    let Some(shared) = inner.upgrade() else {
                        let _ = write_bye(&mut conn.writer, chan);
                        exit = true;
                        break;
                    };
                    if sync_surface(&shared, &mut conn.writer, chan, &mut active, id, uid).is_err()
                    {
                        alive = false;
                    }
                }
                Ok(Msg::Video {
                    id,
                    uid,
                    pause,
                    seek,
                    relative,
                    volume,
                }) => {
                    let Some(shared) = inner.upgrade() else {
                        let _ = write_bye(&mut conn.writer, chan);
                        exit = true;
                        break;
                    };
                    let is_active = active.get(&id) == Some(&uid);
                    let attached = lock_unpoison(&shared.state).attached;
                    drop(shared);
                    if attached
                        && is_active
                        && write_video(&mut conn.writer, chan, id, pause, seek, relative, volume)
                            .is_err()
                    {
                        alive = false;
                    }
                }
                Ok(Msg::Remove(id, uid)) => {
                    if active.get(&id) == Some(&uid) {
                        active.remove(&id);
                        if write_remove(&mut conn.writer, chan, id).is_err() {
                            alive = false;
                        }
                    }
                }
                Ok(Msg::Event { conn_id: g, map }) if g == conn_id => {
                    let Some(shared) = inner.upgrade() else {
                        let _ = write_bye(&mut conn.writer, chan);
                        exit = true;
                        break;
                    };
                    if handle_event(&shared, &mut conn.writer, chan, &mut active, &map).is_err() {
                        alive = false;
                    }
                }
                Ok(Msg::ServerRequest { conn_id: g, msgid }) if g == conn_id => {
                    if write_error_reply(&mut conn.writer, msgid).is_err() {
                        alive = false;
                    }
                }
                Ok(Msg::Disconnected(g)) if g == conn_id => {
                    alive = false;
                }
                Ok(Msg::Bye) | Err(_) => {
                    let _ = write_bye(&mut conn.writer, chan);
                    exit = true;
                    break;
                }
                Ok(
                    Msg::Reply { .. }
                    | Msg::Event { .. }
                    | Msg::ServerRequest { .. }
                    | Msg::Disconnected(_),
                ) => {}
            }
        }

        if let Some(shared) = inner.upgrade() {
            handle_disconnect(&shared);
        }
        conn.shutdown();
        if exit || wait_backoff(&rx, backoff) {
            return;
        }
        backoff = next_backoff(backoff);
    }
}

fn connect_once(path: &Path, conn_id: u64, tx: &Sender<Msg>) -> Option<Conn> {
    let stream = UnixStream::connect(path).ok()?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT)).ok()?;
    stream.set_read_timeout(None).ok()?;
    let reader_stream = stream.try_clone().ok()?;
    let reader_tx = tx.clone();
    let reader = std::thread::Builder::new()
        .name("nvgui-rpc-rx".to_owned())
        .spawn(move || reader_loop(reader_stream, conn_id, reader_tx))
        .ok()?;
    Some(Conn {
        writer: stream,
        reader: Some(reader),
    })
}

fn reader_loop(stream: UnixStream, conn_id: u64, tx: Sender<Msg>) {
    let mut reader = RetryRead(BufReader::new(stream));
    while let Ok(value) = rmpv::decode::read_value_with_max_depth(&mut reader, MAX_DECODE_DEPTH) {
        let Some(items) = value.as_array() else {
            continue;
        };
        let Some(kind) = items.first().and_then(Value::as_u64) else {
            continue;
        };
        match kind {
            MSG_REQUEST => {
                if items.len() == 4
                    && let Some(msgid) = items[1].as_u64()
                    && tx.send(Msg::ServerRequest { conn_id, msgid }).is_err()
                {
                    return;
                }
            }
            MSG_RESPONSE => {
                if items.len() == 4
                    && let Some(msgid) = items[1].as_u64()
                    && tx
                        .send(Msg::Reply {
                            conn_id,
                            msgid,
                            error: items[2].clone(),
                            result: items[3].clone(),
                        })
                        .is_err()
                {
                    return;
                }
            }
            MSG_NOTIFICATION => {
                if items.len() == 3
                    && items[1].as_str() == Some("nvgui_embed")
                    && let Some(params) = items[2].as_array()
                    && let Some(map) = params.first().and_then(Value::as_map)
                    && tx
                        .send(Msg::Event {
                            conn_id,
                            map: map.clone(),
                        })
                        .is_err()
                {
                    return;
                }
            }
            _ => {}
        }
    }
    let _ = tx.send(Msg::Disconnected(conn_id));
}

fn handshake(writer: &mut UnixStream, conn_id: u64, rx: &Receiver<Msg>) -> Handshake {
    if write_request(writer, MSGID_API_INFO, "nvim_get_api_info", vec![]).is_err() {
        return Handshake::Retry;
    }
    let mut pending_events = Vec::new();
    let (error, result) = match wait_reply(writer, conn_id, MSGID_API_INFO, rx, &mut pending_events)
    {
        Ok(pair) => pair,
        Err(status) => return status,
    };
    if !error.is_nil() {
        return Handshake::Reject;
    }
    let Some(chan) = result
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(Value::as_u64)
    else {
        return Handshake::Retry;
    };

    let hello_args = Value::Map(vec![
        (Value::from("chan"), Value::from(chan)),
        (
            Value::from("pid"),
            Value::from(u64::from(std::process::id())),
        ),
        (Value::from("v"), Value::from(1u64)),
    ]);
    let params = vec![
        Value::from("return require(\"nvgui.embed\").hello(...)"),
        Value::Array(vec![hello_args]),
    ];
    if write_request(writer, MSGID_HELLO, "nvim_exec_lua", params).is_err() {
        return Handshake::Retry;
    }
    let (error, result) = match wait_reply(writer, conn_id, MSGID_HELLO, rx, &mut pending_events) {
        Ok(pair) => pair,
        Err(status) => return status,
    };
    if !error.is_nil() {
        return Handshake::Reject;
    }
    let Some(map) = result.as_map() else {
        return Handshake::Reject;
    };
    if map_get(map, "ok").and_then(Value::as_bool) != Some(true) {
        return Handshake::Reject;
    }
    let attached = map_get(map, "attached")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Handshake::Ok {
        chan,
        attached,
        pending_events,
    }
}

fn wait_reply(
    writer: &mut UnixStream,
    conn_id: u64,
    expected_msgid: u64,
    rx: &Receiver<Msg>,
    pending_events: &mut Vec<Vec<(Value, Value)>>,
) -> Result<(Value, Value), Handshake> {
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(Handshake::Retry);
        };
        match rx.recv_timeout(remaining) {
            Ok(Msg::Reply {
                conn_id: g,
                msgid,
                error,
                result,
            }) if g == conn_id && msgid == expected_msgid => return Ok((error, result)),
            Ok(Msg::Event { conn_id: g, map }) if g == conn_id => pending_events.push(map),
            Ok(Msg::ServerRequest { conn_id: g, msgid }) if g == conn_id => {
                if write_error_reply(writer, msgid).is_err() {
                    return Err(Handshake::Retry);
                }
            }
            Ok(Msg::Disconnected(g)) if g == conn_id => return Err(Handshake::Retry),
            Ok(Msg::Bye) | Err(RecvTimeoutError::Disconnected) => return Err(Handshake::Exit),
            Err(RecvTimeoutError::Timeout) => return Err(Handshake::Retry),
            Ok(_) => {}
        }
    }
}

fn handle_event(
    inner: &Inner,
    writer: &mut UnixStream,
    chan: u64,
    active: &mut HashMap<u8, u64>,
    map: &[(Value, Value)],
) -> io::Result<()> {
    let Some(event) = map_get(map, "event").and_then(Value::as_str) else {
        return Ok(());
    };
    match event {
        "attached" => {
            let Some(attached) = map_get(map, "attached").and_then(Value::as_bool) else {
                return Ok(());
            };
            {
                let mut state = lock_unpoison(&inner.state);
                if state.attached != attached {
                    state.attached = attached;
                    state.changed = true;
                }
                for entry in state.surfaces.values_mut() {
                    entry.sent_spec = None;
                }
            }
            if attached {
                sync_all_live(inner, writer, chan, active)?;
            }
        }
        "ready" => {
            let Some(id) = map_get(map, "id").and_then(as_surface_id) else {
                return Ok(());
            };
            let mut state = lock_unpoison(&inner.state);
            if let Some(entry) = state.surfaces.get_mut(&id)
                && entry.error.take().is_some()
            {
                state.changed = true;
            }
        }
        "error" => {
            let Some(id) = map_get(map, "id").and_then(as_surface_id) else {
                return Ok(());
            };
            let message = map_get(map, "message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let mut state = lock_unpoison(&inner.state);
            if let Some(entry) = state.surfaces.get_mut(&id) {
                entry.error = Some(message);
                state.changed = true;
            }
        }
        "video" => {
            let Some(id) = map_get(map, "id").and_then(as_surface_id) else {
                return Ok(());
            };
            let status = VideoStatus {
                time: map_get(map, "time").and_then(as_f64).unwrap_or(0.0),
                duration: map_get(map, "duration").and_then(as_f64).unwrap_or(0.0),
                paused: map_get(map, "paused")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                ended: map_get(map, "ended")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            };
            let mut state = lock_unpoison(&inner.state);
            if let Some(entry) = state.surfaces.get_mut(&id)
                && entry.kind == Kind::Video
            {
                entry.video = Some(status);
                state.changed = true;
            }
        }
        _ => {}
    }
    Ok(())
}

fn sync_all_live(
    inner: &Inner,
    writer: &mut UnixStream,
    chan: u64,
    active: &mut HashMap<u8, u64>,
) -> io::Result<()> {
    let items: Vec<(u8, u64)> = {
        let state = lock_unpoison(&inner.state);
        state
            .surfaces
            .iter()
            .filter(|(_, e)| e.desired_size.is_some())
            .map(|(&id, e)| (id, e.uid))
            .collect()
    };
    for (id, uid) in items {
        sync_surface(inner, writer, chan, active, id, uid)?;
    }
    Ok(())
}

struct SetPayload {
    kind: Kind,
    path: String,
    rows: u16,
    cols: u16,
    background: Option<String>,
    paused: Option<bool>,
    volume: Option<u8>,
}

fn sync_surface(
    inner: &Inner,
    writer: &mut UnixStream,
    chan: u64,
    active: &mut HashMap<u8, u64>,
    id: u8,
    uid: u64,
) -> io::Result<()> {
    let payload = {
        let state = lock_unpoison(&inner.state);
        if !state.attached {
            return Ok(());
        }
        let Some(entry) = state.surfaces.get(&id) else {
            return Ok(());
        };
        if entry.uid != uid {
            return Ok(());
        }
        let Some((rows, cols)) = entry.desired_size else {
            return Ok(());
        };
        let target = (rows, cols, entry.desired_bg.clone());
        if entry.sent_spec.as_ref() == Some(&target) {
            return Ok(());
        }
        SetPayload {
            kind: entry.kind,
            path: entry.path.clone(),
            rows,
            cols,
            background: entry.desired_bg.clone(),
            paused: entry.paused,
            volume: entry.volume,
        }
    };

    write_set(writer, chan, id, &payload)?;
    active.insert(id, uid);

    let mut state = lock_unpoison(&inner.state);
    if let Some(entry) = state.surfaces.get_mut(&id)
        && entry.uid == uid
    {
        entry.sent_any = true;
        if entry.path == payload.path
            && entry.desired_size == Some((payload.rows, payload.cols))
            && entry.desired_bg == payload.background
        {
            entry.sent_spec = Some((payload.rows, payload.cols, payload.background));
        }
    }
    Ok(())
}

fn handle_disconnect(inner: &Inner) {
    let mut state = lock_unpoison(&inner.state);
    state.chan = None;
    if state.attached {
        state.attached = false;
        state.changed = true;
    }
    for entry in state.surfaces.values_mut() {
        entry.sent_spec = None;
        entry.sent_any = false;
    }
}

fn wait_backoff(rx: &Receiver<Msg>, delay: Duration) -> bool {
    let deadline = Instant::now() + delay;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        match rx.recv_timeout(remaining) {
            Ok(Msg::Bye) | Err(RecvTimeoutError::Disconnected) => return true,
            Err(RecvTimeoutError::Timeout) => return false,
            Ok(_) => {}
        }
    }
}

fn next_backoff(current: Duration) -> Duration {
    current.saturating_mul(2).min(MAX_BACKOFF)
}

fn write_request(
    writer: &mut UnixStream,
    msgid: u64,
    method: &str,
    params: Vec<Value>,
) -> io::Result<()> {
    let frame = Value::Array(vec![
        Value::from(MSG_REQUEST),
        Value::from(msgid),
        Value::from(method),
        Value::Array(params),
    ]);
    write_frame(writer, &frame)
}

fn write_error_reply(writer: &mut UnixStream, msgid: u64) -> io::Result<()> {
    let frame = Value::Array(vec![
        Value::from(MSG_RESPONSE),
        Value::from(msgid),
        Value::from("unsupported"),
        Value::Nil,
    ]);
    write_frame(writer, &frame)
}

fn write_lua_notify(
    writer: &mut UnixStream,
    func: &str,
    args: Vec<(Value, Value)>,
) -> io::Result<()> {
    let code = format!("require(\"nvgui.embed\").{func}(...)");
    let frame = Value::Array(vec![
        Value::from(MSG_NOTIFICATION),
        Value::from("nvim_exec_lua"),
        Value::Array(vec![
            Value::from(code),
            Value::Array(vec![Value::Map(args)]),
        ]),
    ]);
    write_frame(writer, &frame)
}

fn write_set(writer: &mut UnixStream, chan: u64, id: u8, payload: &SetPayload) -> io::Result<()> {
    let mut args = vec![
        (Value::from("chan"), Value::from(chan)),
        (Value::from("id"), Value::from(u64::from(id))),
        (Value::from("kind"), Value::from(payload.kind.as_str())),
        (Value::from("path"), Value::from(payload.path.as_str())),
        (Value::from("rows"), Value::from(u64::from(payload.rows))),
        (Value::from("cols"), Value::from(u64::from(payload.cols))),
    ];
    if payload.kind == Kind::Video {
        if let Some(paused) = payload.paused {
            args.push((Value::from("paused"), Value::from(paused)));
        }
        if let Some(volume) = payload.volume {
            args.push((Value::from("volume"), Value::from(u64::from(volume))));
        }
    }
    if let Some(bg) = payload.background.as_deref() {
        args.push((Value::from("background"), Value::from(bg)));
    }
    write_lua_notify(writer, "set", args)
}

fn write_video(
    writer: &mut UnixStream,
    chan: u64,
    id: u8,
    pause: Option<bool>,
    seek: Option<f64>,
    relative: bool,
    volume: Option<u8>,
) -> io::Result<()> {
    let mut args = vec![
        (Value::from("chan"), Value::from(chan)),
        (Value::from("id"), Value::from(u64::from(id))),
    ];
    if let Some(pause) = pause {
        args.push((Value::from("pause"), Value::from(pause)));
    }
    if let Some(seek) = seek {
        args.push((Value::from("seek"), Value::from(seek)));
        args.push((Value::from("relative"), Value::from(relative)));
    }
    if let Some(volume) = volume {
        args.push((Value::from("volume"), Value::from(u64::from(volume))));
    }
    write_lua_notify(writer, "video", args)
}

fn write_remove(writer: &mut UnixStream, chan: u64, id: u8) -> io::Result<()> {
    write_lua_notify(
        writer,
        "remove",
        vec![
            (Value::from("chan"), Value::from(chan)),
            (Value::from("id"), Value::from(u64::from(id))),
        ],
    )
}

fn write_bye(writer: &mut UnixStream, chan: u64) -> io::Result<()> {
    write_lua_notify(
        writer,
        "bye",
        vec![(Value::from("chan"), Value::from(chan))],
    )
}

fn write_frame(writer: &mut UnixStream, frame: &Value) -> io::Result<()> {
    let mut buf = Vec::new();
    rmpv::encode::write_value(&mut buf, frame).map_err(|err| io::Error::other(err.to_string()))?;
    writer.write_all(&buf)?;
    writer.flush()
}

fn map_get<'a>(map: &'a [(Value, Value)], key: &str) -> Option<&'a Value> {
    map.iter()
        .find(|(k, _)| k.as_str() == Some(key))
        .map(|(_, v)| v)
}

fn as_surface_id(value: &Value) -> Option<u8> {
    value
        .as_u64()
        .and_then(|n| u8::try_from(n).ok())
        .filter(|&id| (1..=MAX_ID).contains(&id))
}

fn as_f64(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_i64().map(|n| n as f64))
        .or_else(|| value.as_u64().map(|n| n as f64))
}
