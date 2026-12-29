//! Tokio'suz Neovim msgpack-RPC istemcisi: bir okuyucu, bir yazıcı thread.

use crate::lua::parse_lua_notification;
use crate::redraw::RedrawParser;
use crate::transport::{self, TransportGuard, TransportReader, TransportShutdown, TransportWriter};
use crate::{Endpoint, NvimEvent, RequestId};
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded, select};
use rmpv::Value;
use std::io::{self, BufReader, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Okuyucu -> tüketici FIFO kapasitesi (mimari §5).
const EVENT_QUEUE_CAP: usize = 128;
/// İstek/bildirim yazma kuyruğu kapasitesi; dolduğunda bloklamak yerine `Backpressure` döner.
const WRITE_QUEUE_CAP: usize = 256;
/// Ters yönlü RPC isteklerinin hata yanıtları için öncelikli kuyruk.
const REPLY_QUEUE_CAP: usize = 64;
/// Boru kapandıktan sonra gömülü Neovim'in çıkmasına tanınan süre.
const EXIT_WAIT: Duration = Duration::from_millis(500);

#[derive(Debug, thiserror::Error)]
pub enum NvimError {
    #[error("neovim connection closed")]
    Closed,
    #[error("neovim write queue full")]
    Backpressure,
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("msgpack encode error: {0}")]
    Encode(String),
    #[error("failed to spawn rpc thread: {0}")]
    Thread(String),
}

pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub struct NvimClient {
    event_rx: Option<Receiver<NvimEvent>>,
    write_tx: Option<Sender<Vec<u8>>>,
    shutdown_tx: Option<Sender<()>>,
    next_id: AtomicU32,
    closed: Arc<AtomicBool>,
    /// Temiz EOF dışındaki ilk kopma nedeni.
    failure: Arc<OnceLock<String>>,
    guard: Option<TransportGuard>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
}

impl NvimClient {
    pub fn connect(endpoint: Endpoint, waker: Waker) -> Result<Self, NvimError> {
        let (reader_io, writer_io, shutdown_handle, guard) = transport::open(&endpoint)?;

        let (event_tx, event_rx) = bounded(EVENT_QUEUE_CAP);
        let (write_tx, write_rx) = bounded(WRITE_QUEUE_CAP);
        let (reply_tx, reply_rx) = bounded(REPLY_QUEUE_CAP);
        let (shutdown_tx, shutdown_rx) = bounded::<()>(0);
        let closed = Arc::new(AtomicBool::new(false));
        let failure = Arc::new(OnceLock::new());

        let reader_failure = Arc::clone(&failure);
        let writer_failure = Arc::clone(&failure);
        let reader_closed = Arc::clone(&closed);
        let reader_waker = Arc::clone(&waker);
        let reader_shutdown = shutdown_rx.clone();
        let reader = thread::Builder::new()
            .name("nvgui-nvim-read".into())
            .spawn(move || {
                reader_loop(
                    reader_io,
                    event_tx,
                    reply_tx,
                    reader_shutdown,
                    reader_closed,
                    reader_waker,
                    &reader_failure,
                );
            })
            .map_err(|e| NvimError::Thread(e.to_string()))?;

        let writer_closed = Arc::clone(&closed);
        let writer_waker = Arc::clone(&waker);
        let mut guard = Some(guard);
        let writer = match thread::Builder::new()
            .name("nvgui-nvim-write".into())
            .spawn(move || {
                writer_loop(
                    writer_io,
                    write_rx,
                    reply_rx,
                    shutdown_rx,
                    shutdown_handle,
                    writer_closed,
                    writer_waker,
                    &writer_failure,
                );
            }) {
            Ok(handle) => handle,
            Err(err) => {
                closed.store(true, Ordering::Release);
                drop(shutdown_tx);
                drop(event_rx);
                if let Some(mut g) = guard.take() {
                    g.terminate();
                }
                let _ = reader.join();
                return Err(NvimError::Thread(err.to_string()));
            }
        };

        Ok(Self {
            event_rx: Some(event_rx),
            write_tx: Some(write_tx),
            shutdown_tx: Some(shutdown_tx),
            next_id: AtomicU32::new(1),
            closed,
            failure,
            guard,
            reader: Some(reader),
            writer: Some(writer),
        })
    }

    /// İsteği yazma kuyruğuna koyar ve bloklamadan döner.
    pub fn request(&self, method: &str, args: Vec<Value>) -> Result<RequestId, NvimError> {
        if self.is_closed() {
            return Err(NvimError::Closed);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let frame = Value::Array(vec![
            Value::from(0u8),
            Value::from(id),
            Value::from(method),
            Value::Array(args),
        ]);
        self.enqueue(frame)?;
        Ok(RequestId(id))
    }

    /// Bildirimi yazma kuyruğuna koyar ve bloklamadan döner.
    pub fn notify(&self, method: &str, args: Vec<Value>) -> Result<(), NvimError> {
        if self.is_closed() {
            return Err(NvimError::Closed);
        }
        let frame = Value::Array(vec![
            Value::from(2u8),
            Value::from(method),
            Value::Array(args),
        ]);
        self.enqueue(frame)
    }

    pub fn try_recv(&self) -> Option<NvimEvent> {
        self.event_rx.as_ref()?.try_recv().ok()
    }

    /// Yalnızca açılışta, olay döngüsü başlamadan kullanılır.
    pub fn recv_timeout(&self, timeout: std::time::Duration) -> Option<NvimEvent> {
        self.event_rx.as_ref()?.recv_timeout(timeout).ok()
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// `Closed` sonrasında: kapanış olağan değilse nedeni. `:qa` ve sunucunun bağlantıyı
    /// temiz kapatması olağandır.
    pub fn failure_report(&mut self) -> Option<String> {
        let failure = self.failure.get().cloned();
        let status = self.guard.as_mut().and_then(|g| g.exit_status(EXIT_WAIT));
        match status {
            Some(Ok(Some(status))) if status.success() => None,
            Some(Ok(Some(status))) => Some(match failure {
                Some(err) => format!("neovim bitti: {status}\nrpc: {err}"),
                None => format!("neovim bitti: {status}"),
            }),
            Some(Ok(None)) => Some(format!(
                "neovim çalışırken bağlantı koptu: {}",
                failure.as_deref().unwrap_or("neden bilinmiyor")
            )),
            Some(Err(err)) => Some(format!("neovim durumu okunamadı: {err}")),
            None => failure,
        }
    }

    fn enqueue(&self, frame: Value) -> Result<(), NvimError> {
        let mut buf = Vec::new();
        rmpv::encode::write_value(&mut buf, &frame)
            .map_err(|e| NvimError::Encode(e.to_string()))?;
        let Some(tx) = &self.write_tx else {
            return Err(NvimError::Closed);
        };
        match tx.try_send(buf) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(NvimError::Backpressure),
            Err(TrySendError::Disconnected(_)) => Err(NvimError::Closed),
        }
    }
}

impl Drop for NvimClient {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        // Önce kanalları düşür: okuyucu dolu event kuyruğunda, yazıcı select'te uyanır.
        drop(self.shutdown_tx.take());
        drop(self.event_rx.take());
        drop(self.write_tx.take());
        // Embed'de nvim'i sonlandırıp bekle, Socket'te yalnızca bağlantıyı kapat.
        if let Some(mut guard) = self.guard.take() {
            guard.terminate();
        }
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

struct EintrReader<R>(R);

impl<R: Read> Read for EintrReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.0.read(buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                other => return other,
            }
        }
    }
}

fn reader_loop(
    io: TransportReader,
    event_tx: Sender<NvimEvent>,
    reply_tx: Sender<Vec<u8>>,
    shutdown_rx: Receiver<()>,
    closed: Arc<AtomicBool>,
    waker: Waker,
    failure: &OnceLock<String>,
) {
    let mut reader = BufReader::new(EintrReader(io));
    let mut redraw = RedrawParser::new();

    loop {
        if closed.load(Ordering::Acquire) {
            break;
        }
        let msg = match rmpv::decode::read_value(&mut reader) {
            Ok(v) => v,
            Err(err) => {
                if !closed.load(Ordering::Acquire) {
                    if is_eof(&err) {
                        tracing::debug!(error = %err, "nvim rpc read loop ended");
                    } else {
                        tracing::warn!(error = %err, "nvim rpc okunamadı");
                        let _ = failure.set(format!("okuma: {err}"));
                    }
                }
                break;
            }
        };

        let Some(event) = handle_message(msg, &mut redraw, &reply_tx, &shutdown_rx) else {
            continue;
        };

        if event_tx.send(event).is_err() {
            break;
        }
        waker();
    }

    let was_closed = closed.swap(true, Ordering::AcqRel);
    drop(reply_tx);
    if event_tx.send(NvimEvent::Closed).is_ok() || !was_closed {
        waker();
    }
}

fn is_eof(err: &rmpv::decode::Error) -> bool {
    use rmpv::decode::Error;
    matches!(
        err,
        Error::InvalidMarkerRead(e) | Error::InvalidDataRead(e)
            if matches!(e.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset)
    )
}

fn handle_message(
    msg: Value,
    redraw: &mut RedrawParser,
    reply_tx: &Sender<Vec<u8>>,
    shutdown_rx: &Receiver<()>,
) -> Option<NvimEvent> {
    let Value::Array(mut items) = msg else {
        tracing::debug!(?msg, "rpc frame is not an array");
        return None;
    };
    let msg_type = items.first().and_then(Value::as_u64)?;

    match msg_type {
        // Ters yönlü REQUEST: [0, msgid, method, params]
        0 => {
            if items.len() < 4 {
                tracing::debug!(len = items.len(), "malformed reverse rpc request");
                return None;
            }
            let mut drain = items.drain(..);
            let _ = drain.next();
            let msgid = drain.next()?;
            if !msgid.is_u64() && !msgid.is_i64() {
                tracing::debug!(?msgid, "reverse rpc request has non-integer msgid");
                return None;
            }
            let method = drain.next()?;
            if method.as_str() == Some("nvgui_clipboard") {
                // rpcrequest Neovim'i bekletir. Okuyucu ve GUI hiç beklemez;
                // GUI henüz açılmamış olsa da öncelikli kuyruk bir saniyede nil döner.
                let (tx, rx) = bounded(1);
                let out = reply_tx.clone();
                let stop = shutdown_rx.clone();
                let id = msgid.clone();
                if let Err(e) =
                    thread::Builder::new()
                        .name("nvgui-pano-rpc".into())
                        .spawn(move || {
                            let value = select! {
                                recv(rx)->v=>v.unwrap_or(Value::Nil),
                                recv(stop)->_=>return,
                                default(std::time::Duration::from_secs(1))=>Value::Nil,
                            };
                            let mut buf = Vec::new();
                            let reply = Value::Array(vec![1.into(), id, Value::Nil, value]);
                            if let Err(e) = rmpv::encode::write_value(&mut buf, &reply) {
                                return tracing::warn!(%e,"pano yanıtı kodlanamadı");
                            }
                            select! {send(out,buf)->_=>{}, recv(stop)->_=>{}}
                        })
                {
                    send_error_reply(msgid, e.to_string(), reply_tx, shutdown_rx);
                    return None;
                }
                return Some(NvimEvent::Clipboard(tx));
            }
            let err_msg = match method.as_str() {
                Some(name) => {
                    tracing::debug!(method = name, "rejecting unknown reverse rpc request");
                    format!("unknown method: {name}")
                }
                None => {
                    tracing::debug!(?method, "rejecting reverse rpc request with invalid method");
                    "invalid method name".to_owned()
                }
            };
            send_error_reply(msgid, err_msg, reply_tx, shutdown_rx);
            None
        }
        // RESPONSE: [1, msgid, error, result]
        1 => {
            if items.len() < 4 {
                tracing::debug!(len = items.len(), "malformed rpc response");
                return None;
            }
            let mut drain = items.drain(..);
            let _ = drain.next();
            let id = drain.next()?.as_u64().and_then(|v| u32::try_from(v).ok())?;
            let error = drain.next()?;
            let result = drain.next()?;
            let outcome = if error.is_nil() {
                Ok(result)
            } else {
                Err(error)
            };
            Some(NvimEvent::Reply(RequestId(id), outcome))
        }
        // NOTIFICATION: [2, method, params]
        2 => {
            if items.len() < 3 {
                tracing::debug!(len = items.len(), "malformed rpc notification");
                return None;
            }
            let method = items[1].as_str()?;
            let params = items[2].as_array()?;
            match method {
                "redraw" => {
                    let ops = redraw.parse_redraw(params);
                    (!ops.is_empty()).then_some(NvimEvent::Redraw(ops))
                }
                "nvgui" if params.first().and_then(Value::as_str) == Some("transfer") => {
                    Some(NvimEvent::Transfer(params.get(1)?.clone()))
                }
                "nvgui" => parse_lua_notification(params).map(NvimEvent::Lua),
                other => {
                    tracing::debug!(method = other, "ignoring unknown nvim notification");
                    None
                }
            }
        }
        other => {
            tracing::debug!(msg_type = other, "ignoring unknown rpc message type");
            None
        }
    }
}

fn send_error_reply(
    msgid: Value,
    err_msg: String,
    reply_tx: &Sender<Vec<u8>>,
    shutdown_rx: &Receiver<()>,
) {
    let response = Value::Array(vec![
        Value::from(1u8),
        msgid,
        Value::from(err_msg),
        Value::Nil,
    ]);
    let mut buf = Vec::new();
    if let Err(err) = rmpv::encode::write_value(&mut buf, &response) {
        tracing::debug!(error = %err, "failed to encode reverse rpc error reply");
        return;
    }
    select! {
        send(reply_tx, buf) -> _ => {}
        recv(shutdown_rx) -> _ => {}
    }
}

// İş parçacığı giriş noktası: her bağımsız değişken ayrı bir kanal ya da bayraktır.
#[allow(clippy::too_many_arguments)]
fn writer_loop(
    mut io: TransportWriter,
    write_rx: Receiver<Vec<u8>>,
    reply_rx: Receiver<Vec<u8>>,
    shutdown_rx: Receiver<()>,
    shutdown_handle: TransportShutdown,
    closed: Arc<AtomicBool>,
    waker: Waker,
    failure: &OnceLock<String>,
) {
    loop {
        if closed.load(Ordering::Acquire) {
            break;
        }
        // Önce ters yönlü hata yanıtlarını boşalt; kullanıcı kuyruğu dolsa da bekletme.
        let frame = match reply_rx.try_recv() {
            Ok(buf) => buf,
            Err(crossbeam_channel::TryRecvError::Disconnected) => break,
            Err(crossbeam_channel::TryRecvError::Empty) => {
                select! {
                    recv(shutdown_rx) -> _ => break,
                    recv(reply_rx) -> msg => match msg {
                        Ok(buf) => buf,
                        Err(_) => break,
                    },
                    recv(write_rx) -> msg => match msg {
                        Ok(buf) => buf,
                        Err(_) => break,
                    },
                }
            }
        };

        if let Err(err) = write_all_retry(&mut io, &frame) {
            if !closed.load(Ordering::Acquire) {
                tracing::warn!(error = %err, "nvim rpc yazılamadı");
                // Neovim biterken boruyu kapatır; o durumda belirleyici olan çıkış durumudur.
                if err.kind() != io::ErrorKind::BrokenPipe {
                    let _ = failure.set(format!("yazma: {err}"));
                }
            }
            closed.store(true, Ordering::Release);
            shutdown_handle.shutdown();
            waker();
            break;
        }
    }
}

fn write_all_retry<W: Write>(writer: &mut W, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        match writer.write(buf) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write rpc frame",
                ));
            }
            Ok(n) => buf = &buf[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvgui_core::ui::{LuaEvent, UiOp};
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    const TIMEOUT: Duration = Duration::from_secs(10);

    fn noop_waker() -> (Waker, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&count);
        (
            Arc::new(move || {
                c.fetch_add(1, Ordering::Relaxed);
            }),
            count,
        )
    }

    fn wait_event<F>(client: &NvimClient, timeout: Duration, mut pred: F) -> Option<NvimEvent>
    where
        F: FnMut(&NvimEvent) -> bool,
    {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(ev) = client.try_recv() {
                if pred(&ev) {
                    return Some(ev);
                }
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
        None
    }

    fn wait_reply(client: &NvimClient, id: RequestId) -> Result<Value, Value> {
        match wait_event(
            client,
            TIMEOUT,
            |ev| matches!(ev, NvimEvent::Reply(rid, _) if *rid == id),
        )
        .expect("timed out waiting for rpc reply")
        {
            NvimEvent::Reply(_, res) => res,
            _ => unreachable!(),
        }
    }

    fn attach_ui(client: &NvimClient) {
        let opts = Value::Map(vec![
            (Value::from("rgb"), Value::from(true)),
            (Value::from("ext_linegrid"), Value::from(true)),
            (Value::from("ext_multigrid"), Value::from(true)),
        ]);
        let id = client
            .request(
                "nvim_ui_attach",
                vec![Value::from(80u64), Value::from(24u64), opts],
            )
            .expect("attach request");
        assert!(wait_reply(client, id).is_ok());
    }

    fn embed_client() -> (NvimClient, Arc<AtomicUsize>) {
        let (waker, count) = noop_waker();
        // Temiz ortamda günlük dizini yoktur; nvim'in uyarısı ENTER isteminde takılır.
        // Paralel açılan nvim'ler `~/.local`i aynı anda oluşturmaya kalkınca kaybeden de öyle takılır.
        let state = std::env::current_exe()
            .expect("test ikilisi")
            .with_file_name("nvim-state");
        std::fs::create_dir_all(state.join("nvim/logs")).expect("durum dizini");
        let client = NvimClient::connect(
            Endpoint::Embed {
                program: "env".into(),
                args: vec![
                    "NVIM_LOG_FILE=/dev/null".into(),
                    format!("XDG_STATE_HOME={}", state.display()),
                    "nvim".into(),
                    "--clean".into(),
                    "-u".into(),
                    "NONE".into(),
                    "--embed".into(),
                    "-n".into(),
                ],
            },
            waker,
        )
        .expect("connect embed");
        (client, count)
    }

    /// Çizim gelmediyse Neovim'in bir istemde beklediğini gösterir (`blocking`).
    fn mode_of(client: &NvimClient) -> String {
        let id = client
            .request("nvim_get_mode", vec![])
            .expect("get_mode request");
        let mode = wait_reply(client, id);
        let lua = "return vim.fn.execute('messages') .. '|' .. vim.v.errmsg";
        let id = client
            .request(
                "nvim_exec_lua",
                vec![Value::from(lua), Value::Array(vec![])],
            )
            .expect("messages request");
        format!("{mode:?} iletiler={:?}", wait_reply(client, id))
    }

    #[test]
    fn embed_attach_vsplit_float_reply_error_and_reverse_request() {
        let (client, wakes) = embed_client();
        attach_ui(&client);

        // Request/reply success.
        let id = client
            .request("nvim_eval", vec![Value::from("1 + 2")])
            .expect("eval request");
        assert_eq!(wait_reply(&client, id), Ok(Value::from(3u64)));
        assert!(wakes.load(Ordering::Relaxed) > 0);

        // Request/reply error.
        let err_id = client
            .request("nvim_command", vec![Value::from("nonexistent_nvgui_cmd")])
            .expect("bad command");
        assert!(wait_reply(&client, err_id).is_err());

        // vsplit + float produce WinPos and WinFloatPos redraw ops.
        let mut ops = Vec::new();
        let vsplit_id = client
            .request("nvim_command", vec![Value::from("vsplit")])
            .expect("vsplit");
        let float_lua = r#"
            local b = vim.api.nvim_create_buf(false, true)
            vim.api.nvim_open_win(b, false, {
                relative = "win", row = 2, col = 3, width = 10, height = 4, anchor = "NW", zindex = 50
            })
        "#;
        let float_id = client
            .request(
                "nvim_exec_lua",
                vec![Value::from(float_lua), Value::Array(vec![])],
            )
            .expect("open float");

        let mut got_vsplit = false;
        let mut got_float = false;
        let mut saw_win_pos = false;
        let mut saw_float_pos = false;
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline
            && (!got_vsplit || !got_float || !saw_win_pos || !saw_float_pos)
        {
            if let Some(ev) = client.try_recv() {
                match ev {
                    NvimEvent::Reply(rid, res) if rid == vsplit_id => {
                        assert!(res.is_ok(), "vsplit failed: {res:?}");
                        got_vsplit = true;
                    }
                    NvimEvent::Reply(rid, res) if rid == float_id => {
                        assert!(res.is_ok(), "open float failed: {res:?}");
                        got_float = true;
                    }
                    NvimEvent::Redraw(batch) => {
                        for op in batch {
                            match op {
                                UiOp::WinPos { .. } => saw_win_pos = true,
                                UiOp::WinFloatPos { .. } => saw_float_pos = true,
                                _ => {}
                            }
                            ops.push(op);
                        }
                    }
                    _ => {}
                }
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(got_vsplit && got_float, "expected vsplit and float replies");
        assert!(
            saw_win_pos,
            "expected WinPos after vsplit; mode={} ops={ops:?}",
            mode_of(&client)
        );
        assert!(
            saw_float_pos,
            "expected WinFloatPos after nvim_open_win; ops={ops:?}"
        );

        // Reverse REQUEST (type 0) must receive an error reply and never hang.
        let info_id = client
            .request("nvim_get_api_info", vec![])
            .expect("get api info");
        let chan = match wait_reply(&client, info_id).expect("api info") {
            Value::Array(arr) => arr[0].as_u64().expect("chan id"),
            other => panic!("unexpected api_info: {other:?}"),
        };
        let rev_lua = format!(
            "local ok, err = pcall(vim.fn.rpcrequest, {chan}, 'nvgui_unknown_method', 1); return {{ok, tostring(err)}}"
        );
        let rev_id = client
            .request(
                "nvim_exec_lua",
                vec![Value::from(rev_lua), Value::Array(vec![])],
            )
            .expect("reverse request test");
        match wait_reply(&client, rev_id).expect("reverse request lua result") {
            Value::Array(arr) => {
                assert_eq!(arr[0], Value::from(false));
                assert!(arr[1].as_str().unwrap_or("").contains("unknown method"));
            }
            other => panic!("unexpected reverse request result: {other:?}"),
        }

        // Closed event after nvim quits.
        let _ = client.notify("nvim_command", vec![Value::from("qall!")]);
        assert!(
            wait_event(&client, TIMEOUT, |ev| matches!(ev, NvimEvent::Closed)).is_some(),
            "expected NvimEvent::Closed after qall!"
        );
        assert!(client.is_closed());
    }

    #[test]
    fn clipboard_request_is_answered_or_times_out() {
        let (client, _) = embed_client();
        let info = client
            .request("nvim_get_api_info", vec![])
            .expect("api info");
        let chan = match wait_reply(&client, info).expect("api info") {
            Value::Array(arr) => arr[0].as_u64().expect("chan id"),
            other => panic!("unexpected api_info: {other:?}"),
        };
        for answer in [Some("yanıt ğ"), None] {
            let code = format!("return vim.rpcrequest({chan}, 'nvgui_clipboard')");
            let id = client
                .request(
                    "nvim_exec_lua",
                    vec![Value::from(code), Value::Array(vec![])],
                )
                .expect("request");
            let start = Instant::now();
            let held = wait_event(&client, TIMEOUT, |ev| matches!(ev, NvimEvent::Clipboard(_)));
            let Some(NvimEvent::Clipboard(reply)) = held else {
                panic!("clipboard request not delivered");
            };
            if let Some(text) = answer {
                reply.send(Value::from(text)).expect("reply");
            }
            let got = wait_reply(&client, id).expect("lua result");
            assert_eq!(got, answer.map_or(Value::Nil, Value::from));
            if answer.is_none() {
                let waited = start.elapsed();
                assert!(waited >= Duration::from_millis(900), "{waited:?}");
                assert!(waited < Duration::from_secs(3), "{waited:?}");
            }
        }
    }

    #[test]
    fn only_abnormal_nvim_exit_is_reported() {
        for (command, abnormal) in [("qall!", false), ("cquit 3", true)] {
            let (mut client, _) = embed_client();
            attach_ui(&client);
            let _ = client.notify("nvim_command", vec![Value::from(command)]);
            assert!(wait_event(&client, TIMEOUT, |ev| matches!(ev, NvimEvent::Closed)).is_some());
            let report = client.failure_report();
            assert_eq!(report.is_some(), abnormal, "{command}: {report:?}");
        }
    }

    #[test]
    fn lua_notification_arrives_before_flush() {
        let (client, _) = embed_client();
        attach_ui(&client);

        let info_id = client
            .request("nvim_get_api_info", vec![])
            .expect("get api info");
        let chan = match wait_reply(&client, info_id).expect("api info") {
            Value::Array(arr) => arr[0].as_u64().expect("chan id"),
            other => panic!("unexpected api_info: {other:?}"),
        };

        // Açılış bitmeden `redraw` etkisizdir; yük altında sabit bekleme yetmez.
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let id = client
                .request("nvim_eval", vec![Value::from("v:vim_did_enter")])
                .expect("vim_did_enter");
            if wait_reply(&client, id).expect("eval") == Value::from(1) {
                break;
            }
            assert!(Instant::now() < deadline, "nvim açılışı bitmedi");
            thread::sleep(Duration::from_millis(5));
        }
        let drain_until = Instant::now() + Duration::from_millis(150);
        while Instant::now() < drain_until {
            if client.try_recv().is_none() {
                thread::sleep(Duration::from_millis(5));
            }
        }

        let lua = format!(
            r#"
            vim.api.nvim_create_autocmd("BufWinEnter", {{
                callback = function(ev)
                    local w = vim.api.nvim_get_current_win()
                    vim.rpcnotify({chan}, "nvgui", "win_buf", {{ win = w, buf = ev.buf }})
                end
            }})
            local b = vim.api.nvim_create_buf(false, true)
            local w = vim.api.nvim_get_current_win()
            vim.api.nvim_win_set_buf(w, b)
            vim.cmd("redraw")
            return {{ w, b }}
            "#
        );
        let id = client
            .request(
                "nvim_exec_lua",
                vec![Value::from(lua), Value::Array(vec![])],
            )
            .expect("exec lua");

        let mut got_pair = None;
        let mut lua_before_flush = false;
        let mut expected_pair = None;
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline && (!lua_before_flush || expected_pair.is_none()) {
            if let Some(ev) = client.try_recv() {
                match ev {
                    NvimEvent::Lua(LuaEvent::WinBuf { win, buf }) => {
                        got_pair = Some((win.0, buf.0));
                    }
                    NvimEvent::Redraw(ops) if got_pair.is_some() && ops.contains(&UiOp::Flush) => {
                        lua_before_flush = true;
                    }
                    NvimEvent::Reply(rid, Ok(Value::Array(arr))) if rid == id => {
                        expected_pair =
                            Some((arr[0].as_i64().expect("win"), arr[1].as_i64().expect("buf")));
                    }
                    _ => {}
                }
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(
            lua_before_flush,
            "expected Lua WinBuf before Redraw Flush; mode={}",
            mode_of(&client)
        );
        assert!(expected_pair.is_some(), "expected lua reply with win/buf");
        assert_eq!(got_pair, expected_pair);
    }

    struct ChildGuard(Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn socket_drop_keeps_nvim_alive() {
        let sock_path: PathBuf = std::env::temp_dir().join(format!(
            "nvgui-nvim-test-{}-{}.sock",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_file(&sock_path);

        let child = Command::new("nvim")
            .args(["--clean", "-n", "-u", "NONE", "--headless", "--listen"])
            .arg(&sock_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn listening nvim");
        let mut child = ChildGuard(child);

        let deadline = Instant::now() + TIMEOUT;
        while !sock_path.exists() {
            assert!(Instant::now() < deadline, "socket never appeared");
            thread::sleep(Duration::from_millis(10));
        }

        let (waker1, _) = noop_waker();
        let client1 =
            NvimClient::connect(Endpoint::Socket(sock_path.clone()), waker1).expect("connect 1");
        let id1 = client1
            .request("nvim_eval", vec![Value::from("40 + 2")])
            .expect("eval 1");
        assert_eq!(wait_reply(&client1, id1), Ok(Value::from(42u64)));
        drop(client1);

        // Give the kernel a moment; server must still be alive.
        thread::sleep(Duration::from_millis(50));
        assert!(
            child.0.try_wait().expect("try_wait").is_none(),
            "nvim died when socket client dropped"
        );

        let (waker2, _) = noop_waker();
        let client2 =
            NvimClient::connect(Endpoint::Socket(sock_path.clone()), waker2).expect("connect 2");
        let id2 = client2
            .request("nvim_eval", vec![Value::from("2 + 3")])
            .expect("eval 2");
        assert_eq!(wait_reply(&client2, id2), Ok(Value::from(5u64)));
        drop(client2);

        drop(child);
        let _ = std::fs::remove_file(&sock_path);
    }

    #[test]
    fn drop_while_event_queue_full_does_not_deadlock() {
        let (client, _) = embed_client();
        attach_ui(&client);

        let info_id = client
            .request("nvim_get_api_info", vec![])
            .expect("get api info");
        let chan = match wait_reply(&client, info_id).expect("api info") {
            Value::Array(arr) => arr[0].as_u64().expect("chan id"),
            other => panic!("unexpected api_info: {other:?}"),
        };

        // Flood more than EVENT_QUEUE_CAP (128) notifications without reading them.
        let flood =
            format!("for i = 1, 300 do vim.rpcnotify({chan}, 'nvgui', 'focus', {{ buf = i }}) end");
        client
            .notify(
                "nvim_exec_lua",
                vec![Value::from(flood), Value::Array(vec![])],
            )
            .expect("flood notify");

        // Let the reader thread fill the 128-slot queue and block.
        thread::sleep(Duration::from_millis(150));

        let start = Instant::now();
        drop(client);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "drop deadlocked while event queue was full"
        );
    }

    #[test]
    fn write_queue_returns_backpressure_without_blocking() {
        let sock_path: PathBuf = std::env::temp_dir().join(format!(
            "nvgui-nvim-bp-{}-{}.sock",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = std::os::unix::net::UnixListener::bind(&sock_path).expect("bind socket");

        let (waker, _) = noop_waker();
        let client =
            NvimClient::connect(Endpoint::Socket(sock_path.clone()), waker).expect("connect");
        let _peer = listener.accept().expect("accept");

        let payload = Value::Binary(vec![0xAB; 64 * 1024]);
        let start = Instant::now();
        let mut saw_backpressure = false;
        for _ in 0..(WRITE_QUEUE_CAP * 4) {
            match client.notify("noop", vec![payload.clone()]) {
                Ok(()) => {}
                Err(NvimError::Backpressure) => {
                    saw_backpressure = true;
                    break;
                }
                Err(other) => panic!("unexpected error: {other}"),
            }
        }
        assert!(saw_backpressure, "expected Err(Backpressure)");
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "notify blocked instead of returning Backpressure"
        );

        drop(client);
        drop(_peer);
        drop(listener);
        let _ = std::fs::remove_file(&sock_path);
    }
}
