//! Yalnızca girdi veya boyut değiştiğinde çizilen canvas'lar için ortak döngü.
use crate::client::{CanvasClient, ClientError, Event};
use nvgui_core::{
    frame::{AlphaMode, PixelFormat},
    geometry::{PixelRect, Size},
};
use std::time::Duration;

pub trait Panel {
    fn input(&mut self, event: Event, client: &mut CanvasClient) -> Result<bool, ClientError>;
    fn prepare(&mut self, size: Size, client: &mut CanvasClient) -> Result<(), ClientError>;
    fn draw(&self, size: Size, stride: u32, pixels: &mut [u8]);
}

pub fn run(panel: impl Panel) -> Result<(), ClientError> {
    let client = CanvasClient::connect_from_env()?;
    run_with_client(client, panel)
}

fn run_with_client(client: CanvasClient, panel: impl Panel) -> Result<(), ClientError> {
    run_loop(client, panel, Duration::from_secs(1))
}

fn run_loop(
    client: CanvasClient,
    panel: impl Panel,
    acquire_timeout: Duration,
) -> Result<(), ClientError> {
    match run_loop_inner(client, panel, acquire_timeout) {
        Ok(()) | Err(ClientError::Closed) => Ok(()),
        Err(e) => Err(e),
    }
}

fn run_loop_inner(
    mut client: CanvasClient,
    mut panel: impl Panel,
    acquire_timeout: Duration,
) -> Result<(), ClientError> {
    let mut visible = true;
    let mut size = None;
    let mut configured = None;
    let mut dirty = false;
    let mut prepared_for: Option<Size> = None;
    loop {
        let mut event =
            client.poll_event((dirty && visible && size.is_some()).then_some(Duration::ZERO))?;
        // Fare hareketleri çizimi geride bırakmasın.
        for index in 0..128 {
            match event {
                Some(Event::Closed) => return Ok(()),
                Some(Event::Visible(v)) => {
                    visible = v;
                    if v {
                        dirty = true;
                        prepared_for = None;
                    }
                }
                Some(Event::Resized { size: s, .. }) => {
                    size = Some(Size {
                        width: s.width.clamp(1, crate::shm::MAX_DIM),
                        height: s.height.clamp(1, crate::shm::MAX_DIM),
                    });
                    dirty = true;
                    prepared_for = None;
                }
                Some(e) => {
                    if panel.input(e, &mut client)? {
                        dirty = true;
                        prepared_for = None;
                    }
                }
                None => break,
            }
            if index == 127 {
                break;
            }
            event = client.poll_event(Some(Duration::ZERO))?;
        }
        if let Some(s) = size
            && dirty
            && visible
        {
            if configured != size {
                client.configure(s.width, s.height, PixelFormat::Rgba8, AlphaMode::Opaque, 2)?;
                configured = size;
                prepared_for = None;
            }
            if prepared_for != Some(s) {
                panel.prepare(s, &mut client)?;
                prepared_for = Some(s);
            }
            let Some(mut frame) = client.acquire(Some(acquire_timeout))? else {
                continue;
            };
            let stride = frame.stride();
            panel.draw(s, stride, frame.pixels_mut());
            frame.present(vec![PixelRect {
                x: 0,
                y: 0,
                width: s.width,
                height: s.height,
            }])?;
            dirty = false;
            prepared_for = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PROTOCOL_VERSION;
    use crate::canvas::{ToProducer, ToServer};
    use crate::shm::{self, ShmRegion};
    use crate::wire;
    use nvgui_core::id::{SurfaceId, SurfaceRef};
    use rustix::fd::AsFd;
    use std::ffi::CString;
    use std::fs;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};
    use std::thread;

    static NEXT_SOCK_ID: AtomicUsize = AtomicUsize::new(0);

    struct TempSock(PathBuf);

    impl TempSock {
        fn new() -> Self {
            let n = NEXT_SOCK_ID.fetch_add(1, Ordering::Relaxed);
            let id = std::process::id();
            let path = std::env::temp_dir().join(format!("nvgui-panel-{id}-{n}.sock"));
            let _ = fs::remove_file(&path);
            Self(path)
        }
    }

    impl Drop for TempSock {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    struct CountingPanel {
        prepare_calls: Arc<AtomicUsize>,
        prepared_tx: Option<mpsc::Sender<()>>,
    }

    impl Panel for CountingPanel {
        fn input(&mut self, event: Event, _client: &mut CanvasClient) -> Result<bool, ClientError> {
            Ok(matches!(event, Event::Message(_)))
        }

        fn prepare(&mut self, _size: Size, _client: &mut CanvasClient) -> Result<(), ClientError> {
            self.prepare_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(tx) = &self.prepared_tx {
                let _ = tx.send(());
            }
            Ok(())
        }

        fn draw(&self, _size: Size, _stride: u32, _pixels: &mut [u8]) {}
    }

    fn sref(id: u64, generation: u64) -> SurfaceRef {
        SurfaceRef {
            id: SurfaceId(id),
            generation,
        }
    }

    fn send_msg(stream: &UnixStream, msg: &ToProducer) {
        let bytes = wire::encode_to_producer(msg).unwrap();
        wire::send_frame(stream, &bytes, &[]).unwrap();
    }

    fn accept_and_welcome(listener: &UnixListener, surface: SurfaceRef) -> UnixStream {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let _ = wire::recv_frame(&stream).unwrap();
        send_msg(
            &stream,
            &ToProducer::Welcome {
                version: PROTOCOL_VERSION,
                surface,
            },
        );
        stream
    }

    fn send_buffers_without_release(stream: &UnixStream) {
        let req = wire::recv_frame(stream).unwrap();
        let ToServer::Configure { layout, slots } = wire::decode_to_server(&req.payload).unwrap()
        else {
            panic!("beklenen Configure");
        };
        let total = shm::validate_layout(&layout).unwrap();
        let regions: Vec<_> = (0..slots)
            .map(|i| {
                let name = CString::new(format!("nvgui-panel-test-{i}")).unwrap();
                ShmRegion::create_readonly(&name, total).unwrap()
            })
            .collect();
        let fds: Vec<_> = regions.iter().map(|r| r.as_fd()).collect();
        let buffers = wire::encode_to_producer(&ToProducer::Buffers { layout, slots }).unwrap();
        wire::send_frame(stream, &buffers, &fds).unwrap();
    }

    #[test]
    fn closed_during_configure_returns_ok() {
        let sock = TempSock::new();
        let listener = UnixListener::bind(&sock.0).unwrap();
        let srv = thread::spawn(move || {
            let stream = accept_and_welcome(&listener, sref(1, 1));
            send_msg(
                &stream,
                &ToProducer::Resized {
                    size: Size {
                        width: 8,
                        height: 8,
                    },
                    scale: 1.0,
                },
            );
            let _ = wire::recv_frame(&stream).unwrap();
            drop(stream);
        });

        let client = CanvasClient::connect(&sock.0).unwrap();
        let prepare_calls = Arc::new(AtomicUsize::new(0));
        let panel = CountingPanel {
            prepare_calls: Arc::clone(&prepare_calls),
            prepared_tx: None,
        };
        let res = run_with_client(client, panel);
        srv.join().unwrap();
        assert!(res.is_ok(), "beklenmeyen hata: {res:?}");
        assert_eq!(prepare_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn closed_during_acquire_returns_ok() {
        let sock = TempSock::new();
        let listener = UnixListener::bind(&sock.0).unwrap();
        let srv = thread::spawn(move || {
            let stream = accept_and_welcome(&listener, sref(2, 1));
            send_msg(
                &stream,
                &ToProducer::Resized {
                    size: Size {
                        width: 8,
                        height: 8,
                    },
                    scale: 1.0,
                },
            );
            send_buffers_without_release(&stream);
            send_msg(&stream, &ToProducer::Closed);
        });

        let client = CanvasClient::connect(&sock.0).unwrap();
        let prepare_calls = Arc::new(AtomicUsize::new(0));
        let panel = CountingPanel {
            prepare_calls: Arc::clone(&prepare_calls),
            prepared_tx: None,
        };
        let res = run_with_client(client, panel);
        srv.join().unwrap();
        assert!(res.is_ok(), "beklenmeyen hata: {res:?}");
        assert_eq!(prepare_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn prepare_not_repeated_when_acquire_times_out() {
        let sock = TempSock::new();
        let listener = UnixListener::bind(&sock.0).unwrap();
        let prepare_calls = Arc::new(AtomicUsize::new(0));
        let server_calls = Arc::clone(&prepare_calls);
        let (prepared_tx, prepared_rx) = mpsc::channel();

        let srv = thread::spawn(move || {
            let stream = accept_and_welcome(&listener, sref(3, 1));
            send_msg(
                &stream,
                &ToProducer::Resized {
                    size: Size {
                        width: 8,
                        height: 8,
                    },
                    scale: 1.0,
                },
            );
            send_buffers_without_release(&stream);
            prepared_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            // Birkaç `acquire` zaman aşımına rağmen `prepare` tekrarlanmamalı.
            thread::sleep(Duration::from_millis(60));
            assert_eq!(server_calls.load(Ordering::SeqCst), 1);

            // Yeni girdi `dirty` zaten true olsa bile yeniden `prepare` tetiklemeli.
            send_msg(&stream, &ToProducer::Message(vec![1]));
            prepared_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            thread::sleep(Duration::from_millis(60));
            assert_eq!(server_calls.load(Ordering::SeqCst), 2);
            send_msg(&stream, &ToProducer::Closed);
        });

        let client = CanvasClient::connect(&sock.0).unwrap();
        let panel = CountingPanel {
            prepare_calls: Arc::clone(&prepare_calls),
            prepared_tx: Some(prepared_tx),
        };
        let res = run_loop(client, panel, Duration::from_millis(10));
        srv.join().unwrap();
        assert!(res.is_ok(), "beklenmeyen hata: {res:?}");
        assert_eq!(prepare_calls.load(Ordering::SeqCst), 2);
    }
}
