//! Neovim RPC taşıma katmanı: `--embed` alt süreci veya Unix soketi.

use crate::Endpoint;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

pub(crate) enum TransportReader {
    Embed(ChildStdout),
    Socket(UnixStream),
}

impl Read for TransportReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Embed(stdout) => stdout.read(buf),
            Self::Socket(stream) => stream.read(buf),
        }
    }
}

pub(crate) enum TransportWriter {
    Embed(ChildStdin),
    Socket(UnixStream),
}

impl Write for TransportWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Embed(stdin) => stdin.write(buf),
            Self::Socket(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Embed(stdin) => stdin.flush(),
            Self::Socket(stream) => stream.flush(),
        }
    }
}

/// Yazıcı hata aldığında okuyucuyu da uyandırmak için kullanılan hafif tutamaç.
pub(crate) struct TransportShutdown {
    socket: Option<UnixStream>,
}

impl TransportShutdown {
    pub(crate) fn shutdown(&self) {
        if let Some(stream) = &self.socket {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// `Drop` sırasında taşıma kaynağını kapatır. Embed'de alt süreci sonlandırıp bekler,
/// Socket'te yalnızca bağlantıyı kapatır.
pub(crate) enum TransportGuard {
    Embed(Child),
    Socket(UnixStream),
}

impl TransportGuard {
    /// Gömülü Neovim'in çıkış durumu; `wait` içinde bitmezse `Ok(None)`. Sokette süreç yoktur.
    pub(crate) fn exit_status(&mut self, wait: Duration) -> Option<io::Result<Option<ExitStatus>>> {
        let Self::Embed(child) = self else {
            return None;
        };
        let deadline = Instant::now() + wait;
        loop {
            match child.try_wait() {
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                other => return Some(other),
            }
        }
    }

    pub(crate) fn terminate(&mut self) {
        match self {
            Self::Embed(child) => {
                let _ = child.kill();
                let _ = child.wait();
            }
            Self::Socket(stream) => {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
    }
}

pub(crate) fn open(
    endpoint: &Endpoint,
) -> io::Result<(
    TransportReader,
    TransportWriter,
    TransportShutdown,
    TransportGuard,
)> {
    match endpoint {
        Endpoint::Embed { program, args } => {
            let mut child = nvgui_core::drivers::clean(&mut Command::new(program))
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;

            let stdin = child
                .stdin
                .take()
                .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "missing child stdin"))?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "missing child stdout"))?;

            Ok((
                TransportReader::Embed(stdout),
                TransportWriter::Embed(stdin),
                TransportShutdown { socket: None },
                TransportGuard::Embed(child),
            ))
        }
        Endpoint::Socket(path) => {
            let stream = UnixStream::connect(path)?;
            let reader_stream = stream.try_clone()?;
            let writer_stream = stream.try_clone()?;
            let shutdown_stream = stream.try_clone()?;

            Ok((
                TransportReader::Socket(reader_stream),
                TransportWriter::Socket(writer_stream),
                TransportShutdown {
                    socket: Some(shutdown_stream),
                },
                TransportGuard::Socket(stream),
            ))
        }
    }
}
