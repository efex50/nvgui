//! Borular yalnızca işçi thread'lerinde kullanılır. Rust'ın varsayılan SIGPIPE
//! davranışı kapalı okuyucuyu EPIPE olarak bildirir.
use super::*;
use nvgui_core::clipboard::{Data, LIMIT, PNG, Pipe, TEXT, URI};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::fd::{AsFd, OwnedFd},
    sync::atomic::{AtomicUsize, Ordering},
};

/// İlerleme olmadan beklenen en uzun süre.
const TIMEOUT: Duration = Duration::from_secs(5);
/// Ağdan gelen büyük içerik de buna sığar.
const TOTAL: Duration = Duration::from_secs(60);
/// Tek kullanımlık yapıştırma teklifinin en uzun ömrü.
const PRIVATE_TTL: Duration = Duration::from_secs(2);
type Bytes = Arc<Vec<u8>>;
type Fd = Arc<OwnedFd>;

fn wait(fd: &impl AsFd, flag: PollFlags, end: Instant) -> io::Result<()> {
    let left = end
        .checked_duration_since(Instant::now())
        .ok_or(io::ErrorKind::TimedOut)?
        .min(TIMEOUT);
    let ts = Timespec {
        tv_sec: left.as_secs() as _,
        tv_nsec: left.subsec_nanos().into(),
    };
    if poll(&mut [PollFd::new(fd, flag)], Some(&ts))? == 0 {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(())
}

fn nonblocking(fd: &impl AsFd) -> io::Result<()> {
    fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    Ok(())
}

fn read_pipe(fd: OwnedFd, end: Instant) -> io::Result<Vec<u8>> {
    nonblocking(&fd)?;
    let mut file = File::from(fd);
    let mut out = Vec::new();
    let mut buf = [0; 65536];
    loop {
        wait(&file, PollFlags::IN, end)?;
        match file.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) if out.len() + n <= LIMIT => out.extend_from_slice(&buf[..n]),
            Ok(_) => return Err(io::ErrorKind::FileTooLarge.into()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
}

fn write_pipe(fd: &OwnedFd, mut bytes: &[u8], end: Instant) -> io::Result<()> {
    if bytes.len() > LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    nonblocking(fd)?;
    let mut file = File::from(fd.try_clone()?);
    while !bytes.is_empty() {
        wait(&file, PollFlags::OUT, end)?;
        match file.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn worker(f: impl FnOnce(Instant) -> io::Result<()> + Send + 'static) {
    static JOBS: AtomicUsize = AtomicUsize::new(0);
    if JOBS.fetch_add(1, Ordering::Relaxed) >= 8 {
        JOBS.fetch_sub(1, Ordering::Relaxed);
        return tracing::warn!("pano işçi sınırı aşıldı");
    }
    let end = Instant::now() + TOTAL;
    if let Err(e) = std::thread::Builder::new()
        .name("nvgui-aktar".into())
        .spawn(move || {
            if let Err(e) = f(end) {
                tracing::warn!(%e,"pano aktarımı kesildi")
            }
            JOBS.fetch_sub(1, Ordering::Relaxed);
        })
    {
        JOBS.fetch_sub(1, Ordering::Relaxed);
        tracing::warn!(%e,"pano işçisi başlatılamadı")
    }
}

enum Source {
    Desktop(u64),
    Client(u64),
    Local(Bytes),
}
struct Clipboard {
    seq: u64,
    mimes: Vec<String>,
    source: Source,
}
enum Sink {
    Pipe(Fd),
    Nvim(crossbeam_channel::Sender<Value>),
}
enum Done {
    Files(u64, WinId, bool, io::Result<Vec<u8>>),
    Image(u64, io::Result<Vec<u8>>),
}

struct PrivatePaste {
    seq: u64,
    target: SurfaceRef,
    bytes: Bytes,
    expires: Instant,
}

pub(super) struct Transfer {
    pub(super) out: VecDeque<Data>,
    current: Option<Clipboard>,
    private: Option<PrivatePaste>,
    seq: u64,
    pub(super) drag: Option<WinId>,
    embedded: bool,
    motion: u64,
    files: Option<Bytes>,
    tx: crossbeam_channel::Sender<Done>,
    rx: crossbeam_channel::Receiver<Done>,
    wake: Waker,
}

impl Transfer {
    pub(super) fn new(wake: Waker) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self {
            out: Default::default(),
            current: None,
            private: None,
            seq: 0,
            drag: None,
            embedded: false,
            motion: 0,
            files: None,
            tx,
            rx,
            wake,
        }
    }
    fn complete(&self) -> impl FnOnce(Done) + Send + 'static {
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        move |event| {
            if tx.send(event).is_ok() {
                wake()
            }
        }
    }
}

fn texts() -> Vec<String> {
    TEXT.map(String::from).to_vec()
}

impl Session {
    pub fn take_data(&mut self) -> Option<Data> {
        self.transfer.out.pop_front()
    }
    pub fn reset_presenter(&mut self) {
        self.drag_leave();
        self.transfer.out.clear();
        let desktop = matches!(
            self.transfer.current.as_ref().map(|c| &c.source),
            Some(Source::Desktop(_))
        );
        if desktop {
            self.transfer.current = None;
        }
        if self.transfer.private.is_some() {
            self.clear_private();
        } else if desktop {
            self.wl(WaylandCmd::Data(Data::Offer(0, vec![])));
        }
    }
    pub(super) fn private_target(&self) -> Option<SurfaceRef> {
        self.transfer.private.as_ref().map(|p| p.target)
    }
    pub(super) fn private_deadline(&self) -> Option<Instant> {
        self.transfer.private.as_ref().map(|p| p.expires)
    }
    pub(super) fn clear_private(&mut self) {
        if self.transfer.private.take().is_none() {
            return;
        }
        let offer = match &self.transfer.current {
            Some(c) if !matches!(c.source, Source::Client(_)) => {
                Data::Offer(c.seq, c.mimes.clone())
            }
            _ => Data::Offer(0, vec![]),
        };
        self.wl(WaylandCmd::Data(offer));
    }
    fn wl(&mut self, cmd: WaylandCmd) {
        if let Some(wl) = &self.wayland {
            #[cfg(test)]
            self.wayland_cmds_for_test.push(cmd.clone());
            wl.send(cmd)
        }
    }
    fn offer(&mut self, mimes: Vec<String>, source: Source) {
        self.transfer.seq += 1;
        self.transfer.private = None;
        let seq = self.transfer.seq;
        let offer = Data::Offer(seq, mimes.clone());
        if !matches!(source, Source::Client(_)) {
            self.wl(WaylandCmd::Data(offer.clone()))
        }
        if !matches!(source, Source::Desktop(_)) {
            self.transfer.out.push_back(offer)
        }
        self.transfer.current = Some(Clipboard { seq, mimes, source });
    }
    fn read(&mut self, id: u64, mime: String, sink: Sink) {
        let Some(c) = self
            .transfer
            .current
            .as_ref()
            .filter(|c| c.seq == id && c.mimes.contains(&mime))
        else {
            return;
        };
        let reader = match &c.source {
            Source::Local(bytes) => {
                let bytes = bytes.clone();
                return worker(move |end| deliver(sink, &bytes, end));
            }
            source => {
                let (read, write) = match std::io::pipe() {
                    Ok(pair) => pair,
                    Err(e) => return tracing::warn!(%e,"pano borusu açılamadı"),
                };
                let pipe = OwnedFd::from(write).into();
                let target = match *source {
                    Source::Desktop(seq) => Some((true, seq)),
                    Source::Client(seq) => Some((false, seq)),
                    Source::Local(_) => None,
                };
                match target {
                    Some((true, seq)) => self.transfer.out.push_back(Data::Read(seq, mime, pipe)),
                    Some((false, seq)) => self.wl(WaylandCmd::Data(Data::Read(seq, mime, pipe))),
                    None => return,
                }
                OwnedFd::from(read)
            }
        };
        worker(move |end| {
            let data = read_pipe(reader, end)?;
            deliver(sink, &data, end)
        });
    }
    pub(super) fn nvim_read(&mut self, reply: crossbeam_channel::Sender<Value>) {
        if let Some(c) = &self.transfer.current
            && let Some(m) = TEXT
                .into_iter()
                .chain([URI])
                .find(|m| c.mimes.iter().any(|t| t == m))
        {
            self.read(c.seq, m.to_owned(), Sink::Nvim(reply));
        }
    }
    pub(super) fn transfer_command(&mut self, val: Value) {
        let Some(map) = val.as_map() else { return };
        let get = |k| map_get(map, k);
        // Uzak Neovim bu bilgisayarda dosya okutamaz; yalnızca panoya metin koyabilir
        // (izin yoksa pencere onu da uygulamaz).
        if self.ui_only && get("op").and_then(Value::as_str) != Some("copy") {
            return;
        }
        let text = get("text")
            .and_then(Value::as_slice)
            .filter(|t| t.len() <= LIMIT);
        let buf = get("buf").and_then(as_i64).map(BufId);
        let owner = buf.and_then(|b| self.table.surface_for_buf(b));
        match get("op").and_then(Value::as_str) {
            Some("copy") => {
                if let Some(t) = text {
                    self.offer(texts(), Source::Local(Arc::new(t.to_vec())))
                }
            }
            Some("paste") => {
                if let (Some(b), Some(sr), Some(t)) = (buf, owner, text)
                    && self.wayland_meta.contains_key(&sr)
                {
                    self.handle_lua_focus(b);
                    self.transfer.seq += 1;
                    let seq = self.transfer.seq;
                    self.transfer.private = Some(PrivatePaste {
                        seq,
                        target: sr,
                        bytes: Arc::new(t.to_vec()),
                        expires: Instant::now() + PRIVATE_TTL,
                    });
                    self.wl(WaylandCmd::Data(Data::Offer(seq, texts())));
                    self.wl(WaylandCmd::Paste(
                        sr,
                        get("shift").and_then(Value::as_bool) == Some(true),
                    ));
                }
            }
            Some("isolate") => {
                if let Some(sr) = owner {
                    self.wl(WaylandCmd::Isolate(sr));
                }
            }
            Some("zoom") => {
                if let Some(sr) = owner {
                    self.wl(WaylandCmd::Fullscreen(
                        sr,
                        get("on").and_then(Value::as_bool) == Some(true),
                    ));
                }
            }
            Some("image") => {
                if let Some(sr) = owner
                    && self.canvas_meta.contains_key(&sr)
                    && let Some(path) = get("path").and_then(Value::as_str)
                {
                    self.transfer.seq += 1;
                    let id = self.transfer.seq;
                    let done = self.transfer.complete();
                    let path = PathBuf::from(path);
                    worker(move |end| {
                        done(Done::Image(id, png(path, end)));
                        Ok(())
                    });
                }
            }
            _ => tracing::debug!("geçersiz aktarım isteği"),
        }
    }
    pub(super) fn embedded_data(&mut self, d: Data) {
        match d {
            Data::Offer(id, m) => self.offer(m, Source::Client(id)),
            Data::Read(id, m, Pipe(Some(fd))) => {
                let private = self
                    .transfer
                    .private
                    .as_ref()
                    .filter(|p| {
                        id == p.seq
                            && TEXT.contains(&m.as_str())
                            && self.router.keyboard_focus().map(|k| k.owner) == Some(p.target)
                    })
                    .map(|p| p.bytes.clone());
                if let Some(bytes) = private {
                    // Boru zaten açık; pano hemen eski haline dönerken yazım tamamlanır.
                    self.clear_private();
                    worker(move |end| write_pipe(&fd, &bytes, end));
                } else {
                    self.read(id, m, Sink::Pipe(fd))
                }
            }
            Data::Accept(id, _) if id == self.transfer.motion && self.transfer.embedded => {
                self.transfer.out.push_back(d)
            }
            _ => {}
        }
    }
    pub fn desktop_data(&mut self, data: Data) -> bool {
        match data {
            Data::Offer(id, m) => self.offer(m, Source::Desktop(id)),
            Data::Read(id, m, Pipe(Some(fd))) => self.read(id, m, Sink::Pipe(fd)),
            // Uzak Neovim'e dosya yolu gitmez.
            Data::Drag(id, _) if self.ui_only => {
                self.transfer.motion = id;
                self.transfer.out.push_back(Data::Accept(id, true));
            }
            Data::Drop(_) if self.ui_only => self.remote_drop(),
            Data::Drag(id, p) => self.drag_move(id, p),
            Data::Leave => self.drag_leave(),
            Data::RemoteDrop => self.remote_drop(),
            Data::Drop(Pipe(Some(fd))) => {
                if let Some(win) = self.transfer.drag.take() {
                    self.mark_scene_dirty_or_rebuild();
                    let id = self.transfer.motion;
                    let embedded = self.transfer.embedded;
                    let done = self.transfer.complete();
                    worker(move |end| {
                        done(Done::Files(
                            id,
                            win,
                            embedded,
                            fd.try_clone().and_then(|f| read_pipe(f, end)),
                        ));
                        Ok(())
                    });
                }
            }
            _ => {}
        }
        std::mem::take(&mut self.redraw_needed)
    }
    /// Sunucuda nvgui eklentisi olmayabilir; ileti Neovim'in kendisiyle verilir.
    fn remote_drop(&self) {
        let Some(nvim) = &self.nvim else { return };
        let code = "vim.notify('nvgui: dosya bu bilgisayarda; uzak sunucuya kopyalanmadı', vim.log.levels.WARN)";
        if let Err(e) = nvim.notify("nvim_exec_lua", vec![code.into(), Value::Array(vec![])]) {
            tracing::warn!(%e,"Neovim aktarım bildirimi gönderilemedi")
        }
    }
    pub(super) fn lua_data(&self, method: &str, mut args: Vec<Value>) {
        if let Some(nvim) = &self.nvim {
            args.insert(0, method.into());
            if let Err(e) = nvim.notify(
                "nvim_exec_lua",
                vec![
                    r#"local f=...; require('nvgui.transfer')[f](select(2,...))"#.into(),
                    Value::Array(args),
                ],
            ) {
                tracing::warn!(%e,"Neovim aktarım bildirimi gönderilemedi")
            }
        }
    }
    fn drag_move(&mut self, id: u64, p: Point) {
        let scale = self.output_scale as f32;
        let p = Point {
            x: p.x * scale,
            y: p.y * scale,
        };
        let win = self.grid_hit_at(p).and_then(|h| match h.target {
            InputTarget::Grid(g) => self.published_grids.placements.get(&g)?.win,
            _ => None,
        });
        if win != self.transfer.drag {
            self.drag_leave();
            self.transfer.drag = win;
            self.mark_scene_dirty_or_rebuild();
        }
        self.transfer.motion = id;
        if win.is_some()
            && let Some(Hit {
                target: InputTarget::Image(key),
                local,
            }) = hit_test(&self.scene, &self.published_grids, self.cell_size(), p)
            && self.wayland_meta.contains_key(&key.owner)
        {
            self.transfer.embedded = true;
            self.wl(WaylandCmd::Drag(id, key, local));
        } else {
            if self.transfer.embedded {
                self.wl(WaylandCmd::EndDrag(false));
                self.transfer.embedded = false
            }
            self.transfer.out.push_back(Data::Accept(id, win.is_some()));
        }
    }
    fn drag_leave(&mut self) {
        if self.transfer.embedded {
            self.wl(WaylandCmd::EndDrag(false))
        }
        self.transfer.embedded = false;
        self.transfer.motion = 0;
        if self.transfer.drag.take().is_some() {
            self.mark_scene_dirty_or_rebuild()
        }
    }
    pub(super) fn drop_read(&mut self, fd: Fd) {
        if let Some(bytes) = self.transfer.files.clone() {
            worker(move |end| write_pipe(&fd, &bytes, end));
        }
    }
    pub(super) fn poll_data(&mut self) {
        if self
            .transfer
            .private
            .as_ref()
            .is_some_and(|p| Instant::now() >= p.expires)
        {
            self.clear_private();
        }
        while let Ok(result) = self.transfer.rx.try_recv() {
            match result {
                Done::Files(id, win, embedded, result) if id == self.transfer.motion => {
                    let paths = result.and_then(|bytes| uri_list(&bytes));
                    match paths {
                        Ok(paths) if embedded => {
                            self.transfer.files = Some(Arc::new(encode_paths(&paths)));
                            self.transfer.embedded = false;
                            self.wl(WaylandCmd::EndDrag(true));
                        }
                        Ok(paths) => self.lua_data(
                            "files",
                            vec![
                                win.0.into(),
                                Value::Array(paths.into_iter().map(Value::from).collect()),
                            ],
                        ),
                        Err(e) => {
                            self.drag_leave();
                            tracing::warn!(%e,"dosya listesi okunamadı");
                            self.lua_data("error", vec!["geçersiz dosya listesi".into()])
                        }
                    }
                }
                Done::Image(seq, res) if self.transfer.seq == seq => match res {
                    Ok(bytes) => self.offer(vec![PNG.into()], Source::Local(Arc::new(bytes))),
                    Err(e) => {
                        tracing::warn!(%e,"PNG oluşturulamadı");
                        self.lua_data("error", vec!["resim kopyalanamadı".into()])
                    }
                },
                _ => {}
            }
        }
    }
    #[cfg(test)]
    pub(crate) fn transfer_command_for_test(&mut self, val: Value) {
        self.transfer_command(val);
    }
    #[cfg(test)]
    pub(crate) fn embedded_data_for_test(&mut self, data: Data) {
        self.embedded_data(data);
    }
    #[cfg(test)]
    pub(crate) fn expire_private_for_test(&mut self) {
        if let Some(p) = &mut self.transfer.private {
            p.expires = Instant::now();
        }
    }
}

fn deliver(sink: Sink, bytes: &[u8], end: Instant) -> io::Result<()> {
    match sink {
        Sink::Pipe(fd) => write_pipe(&fd, bytes, end),
        Sink::Nvim(tx) => {
            let text = std::str::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData)?;
            tx.try_send(Value::from(text))
                .map_err(|_| io::ErrorKind::TimedOut.into())
        }
    }
}

fn png(path: PathBuf, end: Instant) -> io::Result<Vec<u8>> {
    use std::process::{Command, Stdio};
    let bin = std::env::current_exe()?.with_file_name("nvgui-image");
    let mut child = Command::new(if bin.is_file() {
        bin
    } else {
        "nvgui-image".into()
    })
    .arg("--png")
    .arg(path)
    .stdout(Stdio::piped())
    .stdin(Stdio::null())
    .spawn()?;
    let bytes = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))
        .and_then(|f| read_pipe(f.into(), end));
    if bytes.is_err() || child.try_wait()?.is_none() {
        if bytes.is_ok() {
            std::thread::sleep(Duration::from_millis(10))
        }
        if child.try_wait()?.is_none() {
            child.kill()?;
        }
    }
    let status = child.wait()?;
    let data = bytes?;
    if !status.success() || !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data)
}

fn uri_list(bytes: &[u8]) -> io::Result<Vec<String>> {
    let bad = || io::Error::from(io::ErrorKind::InvalidData);
    let input = std::str::from_utf8(bytes).map_err(|_| bad())?;
    let mut paths = Vec::new();
    for line in input
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let Some((scheme, rest)) = line.split_once(':') else {
            continue;
        };
        if !scheme.eq_ignore_ascii_case("file") {
            continue;
        }
        let path = if let Some(authority) = rest.strip_prefix("//") {
            let i = authority.find('/').ok_or_else(bad)?;
            if authority[..i].contains(['@', '?', '#', '%', '\0']) {
                return Err(bad());
            }
            &authority[i..]
        } else {
            rest
        };
        if !path.starts_with('/') || path.contains(['?', '#']) {
            return Err(bad());
        }
        let mut iter = path.bytes();
        let mut decoded = Vec::with_capacity(path.len());
        while let Some(b) = iter.next() {
            let b = if b == b'%' {
                let mut hex = || {
                    iter.next()
                        .and_then(|b| char::from(b).to_digit(16))
                        .map(|n| n as u8)
                        .ok_or_else(bad)
                };
                hex()? * 16 + hex()?
            } else {
                b
            };
            if b == 0 {
                return Err(bad());
            }
            decoded.push(b);
        }
        paths.push(String::from_utf8(decoded).map_err(|_| bad())?);
    }
    if paths.is_empty() {
        return Err(bad());
    }
    Ok(paths)
}

fn encode_paths(paths: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for path in paths {
        out.extend_from_slice(b"file://");
        for b in path.bytes() {
            if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
                out.push(b)
            } else {
                out.extend_from_slice(format!("%{b:02X}").as_bytes())
            }
        }
        out.extend_from_slice(b"\r\n");
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_uris() {
        let paths=uri_list("# açıklama\r\nfile:///tmp/a%20b\r\nhttps://example.org\r\nFILE://host/-ğ%23%60\nfile:/%C3%BC".as_bytes()).unwrap();
        assert_eq!(paths, ["/tmp/a b", "/-ğ#`", "/ü"]);
        assert_eq!(uri_list(&encode_paths(&paths)).unwrap(), paths);
        for s in [
            "file:foo",
            "file:/a%00",
            "file:/%fg",
            "file:/%FF",
            "http://x",
            "file:/%",
            "file:/a\0b",
        ] {
            assert!(uri_list(s.as_bytes()).is_err())
        }
    }
    #[test]
    fn stalled_and_closed_pipes() {
        let (r, w) = std::io::pipe().unwrap();
        let fd = OwnedFd::from(w);
        let end = Instant::now() + Duration::from_millis(60);
        assert_eq!(
            write_pipe(&fd, &vec![42; 5_000_000], end)
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        drop(r);
        assert_eq!(
            write_pipe(&fd, b"a", Instant::now() + TIMEOUT)
                .unwrap_err()
                .kind(),
            io::ErrorKind::BrokenPipe
        );
        let (r, _w) = std::io::pipe().unwrap();
        assert_eq!(
            read_pipe(r.into(), Instant::now() + Duration::from_millis(50))
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
    }
}
