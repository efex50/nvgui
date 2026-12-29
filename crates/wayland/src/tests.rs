//! `nvgui-wayland` birim ve gerçek `foot` entegrasyon testleri.

mod data;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use nvgui_core::{
    frame::{AlphaMode, PixelFormat, PixelLayout},
    geometry::{PixelRect, Size},
    id::{ImageKey, PartId, SurfaceId, SurfaceRef},
    input::KeyEvent,
};

use crate::{
    Config, SpawnSpec, WaylandCmd, WaylandEvent, WaylandHandle,
    runtime::{EventQueue, ensure_runtime_dir, start_with_panic_trigger},
    shm, start,
};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("nvgui-wl-{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("geçici dizin oluşturulamadı");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sref(id: u64, generation: u64) -> SurfaceRef {
    SurfaceRef {
        id: SurfaceId(id),
        generation,
    }
}

fn make_frame(
    key: ImageKey,
    seq: u64,
    w: u32,
    h: u32,
    fmt: PixelFormat,
    damage: Vec<PixelRect>,
) -> nvgui_core::frame::CpuFrame {
    let alpha = if fmt == PixelFormat::Bgra8 {
        AlphaMode::Premultiplied
    } else {
        AlphaMode::Opaque
    };
    nvgui_core::frame::CpuFrame {
        key,
        seq,
        layout: PixelLayout {
            width: w,
            height: h,
            stride: w * 4,
            format: fmt,
            alpha,
        },
        pixels: Arc::from(vec![0u8; (w * h * 4) as usize]),
        damage,
    }
}

fn recv_until<F>(handle: &WaylandHandle, timeout: Duration, mut pred: F) -> Option<WaylandEvent>
where
    F: FnMut(&WaylandEvent) -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        handle.send(WaylandCmd::FrameTick);
        while let Some(ev) = handle.try_recv() {
            if pred(&ev) {
                return Some(ev);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

fn has_foot() -> bool {
    std::process::Command::new("foot")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn event_queue_coalesces_frames_and_orders_events() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    let q = EventQueue::new(Arc::new(move || {
        wakes_cb.fetch_add(1, Ordering::Relaxed);
    }));

    let key = ImageKey {
        owner: sref(1, 0),
        part: PartId(0),
    };
    q.push(WaylandEvent::Frame(make_frame(
        key,
        1,
        10,
        10,
        PixelFormat::Bgra8,
        vec![PixelRect {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        }],
    )));
    q.push(WaylandEvent::Frame(make_frame(
        key,
        2,
        10,
        10,
        PixelFormat::Bgra8,
        vec![PixelRect {
            x: 3,
            y: 4,
            width: 5,
            height: 5,
        }],
    )));
    q.push(WaylandEvent::Mapped(sref(1, 0)));

    // Olay (Mapped) kareden önce gelir ve kaybolmaz.
    assert!(matches!(q.pop(), Some(WaylandEvent::Mapped(_))));
    let Some(WaylandEvent::Frame(f)) = q.pop() else {
        panic!("birleştirilmiş kare bekleniyordu");
    };
    assert_eq!(f.seq, 2);
    assert_eq!(f.damage.len(), 2);
    assert!(q.pop().is_none());

    // Boyut veya format değişince tam damage üretir.
    q.push(WaylandEvent::Frame(make_frame(
        key,
        3,
        10,
        10,
        PixelFormat::Bgra8,
        vec![PixelRect {
            x: 1,
            y: 1,
            width: 1,
            height: 1,
        }],
    )));
    q.push(WaylandEvent::Frame(make_frame(
        key,
        4,
        20,
        12,
        PixelFormat::Bgrx8,
        vec![PixelRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }],
    )));
    let Some(WaylandEvent::Frame(f2)) = q.pop() else {
        panic!("ikinci kare bekleniyordu");
    };
    assert_eq!(f2.seq, 4);
    assert_eq!(
        f2.damage,
        vec![PixelRect {
            x: 0,
            y: 0,
            width: 20,
            height: 12,
        }]
    );
    assert!(wakes.load(Ordering::Relaxed) >= 5);
}

#[test]
fn damage_clamp_and_overflow_safe() {
    let dmg = shm::convert_damage(
        &[smithay::wayland::compositor::Damage::Buffer(
            smithay::utils::Rectangle::new((0, 0).into(), (i32::MAX, i32::MAX).into()),
        )],
        320,
        240,
        1,
    );
    assert_eq!(
        dmg,
        vec![PixelRect {
            x: 0,
            y: 0,
            width: 320,
            height: 240,
        }]
    );
}

#[test]
fn runtime_dir_created_0700_and_rejects_symlink() {
    let tmp = TempDir::new("rt");
    let rt = tmp.path().join("run");
    let validated = ensure_runtime_dir(&rt).expect("runtime_dir oluşturulamadı");
    let mode = fs::symlink_metadata(&validated)
        .expect("metadata okunamadı")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);

    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&rt, &link).expect("sembolik bağ oluşturulamadı");
    assert!(ensure_runtime_dir(&link).is_err());
}

#[test]
fn spawn_exec_failure_emits_failed_and_cleans_socket() {
    let tmp = TempDir::new("execfail");
    let rt = tmp.path().join("run");
    let handle = start(Config {
        runtime_dir: rt.clone(),
        waker: Arc::new(|| {}),
        output_size: Size {
            width: 800,
            height: 600,
        },
        keymap: None,
        dmabuf: None,
    })
    .expect("compositor başlatılamadı");

    let sr = sref(9, 1);
    handle.send(WaylandCmd::Spawn(
        sr,
        SpawnSpec {
            argv: vec!["/nonexistent/nvgui-does-not-exist".to_owned()],
            cwd: String::new(),
            env: Vec::new(),
            size: Size {
                width: 400,
                height: 300,
            },
        },
    ));

    let ev = recv_until(
        &handle,
        Duration::from_secs(5),
        |e| matches!(e, WaylandEvent::Failed(s, _) if *s == sr),
    );
    assert!(ev.is_some(), "Failed olayı gelmedi");
    assert!(!rt.join("s9-1.sock").exists(), "soket silinmemiş");
}

#[test]
fn foot_map_configure_hide_and_close() {
    if !has_foot() {
        eprintln!("foot bulunamadı, test atlandı");
        return;
    }
    let tmp = TempDir::new("foot");
    let rt = tmp.path().join("run");
    let handle = start(Config {
        runtime_dir: rt.clone(),
        waker: Arc::new(|| {}),
        output_size: Size {
            width: 1280,
            height: 720,
        },
        keymap: None,
        dmabuf: None,
    })
    .expect("compositor başlatılamadı");

    let sr = sref(1, 0);
    handle.send(WaylandCmd::Spawn(
        sr,
        SpawnSpec {
            argv: vec![
                "foot".to_owned(),
                "--config=/dev/null".to_owned(),
                "sh".to_owned(),
                "-c".to_owned(),
                "sleep 30".to_owned(),
            ],
            cwd: String::new(),
            env: Vec::new(),
            size: Size {
                width: 640,
                height: 400,
            },
        },
    ));

    let mut mapped = false;
    let mut got_layout = false;
    let mut initial_size = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && (!mapped || !got_layout || initial_size.is_none()) {
        handle.send(WaylandCmd::FrameTick);
        while let Some(ev) = handle.try_recv() {
            match ev {
                WaylandEvent::Mapped(s) if s == sr => mapped = true,
                WaylandEvent::Layout(s, parts) if s == sr && !parts.is_empty() => {
                    assert_eq!(parts.len(), 1, "CSD başlık alt yüzeyi olmamalı: {parts:?}");
                    assert_eq!(parts[0].0, PartId(0));
                    got_layout = true;
                }
                WaylandEvent::Frame(f) if f.key.owner == sr && f.key.part == PartId(0) => {
                    assert_eq!(f.layout.stride, f.layout.width * 4);
                    assert_eq!(f.pixels.len(), (f.layout.stride * f.layout.height) as usize);
                    initial_size = Some(Size {
                        width: f.layout.width,
                        height: f.layout.height,
                    });
                }
                WaylandEvent::Failed(s, msg) if s == sr => panic!("foot başarısız: {msg}"),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(mapped, "foot Mapped olmadı");
    assert!(got_layout, "foot Layout gelmedi");
    let init = initial_size.expect("foot ilk kare gelmedi");
    assert_eq!(
        init,
        Size {
            width: 640,
            height: 400,
        },
        "ServerSide decoration ile ilk foot kök görüntüsü tam 640x400 olmalı"
    );

    // ServerSide decoration ile Configure sonrası kök görüntü tam istenen boyutta olmalı.
    let target = Size {
        width: 800,
        height: 500,
    };
    handle.send(WaylandCmd::Configure(sr, target));
    let mut saw_exact_layout = false;
    let resized = recv_until(&handle, Duration::from_secs(5), |ev| match ev {
        WaylandEvent::Layout(s, parts) if *s == sr && !parts.is_empty() => {
            assert_eq!(parts.len(), 1, "CSD alt yüzeyi olmamalı: {parts:?}");
            let r = parts[0].1;
            if parts[0].0 == PartId(0)
                && r.x == 0.0
                && r.y == 0.0
                && r.width == target.width as f32
                && r.height == target.height as f32
            {
                saw_exact_layout = true;
            }
            false
        }
        WaylandEvent::Frame(f) => {
            f.key.owner == sr
                && f.key.part == PartId(0)
                && f.layout.width == target.width
                && f.layout.height == target.height
        }
        _ => false,
    });
    assert!(
        resized.is_some(),
        "Configure sonrası tam 800x500 p0 karesi gelmedi (init={init:?})"
    );
    assert!(
        saw_exact_layout,
        "Configure sonrası 800x500 kök Layout gelmedi"
    );

    // Gizliyken FrameTick yeni callback göndermemeli; resize sonrası bile yeni kare gelmemeli.
    handle.send(WaylandCmd::Visible(sr, false));
    // Önce kuyruktaki olası son kareyi boşalt.
    std::thread::sleep(Duration::from_millis(100));
    while handle.try_recv().is_some() {}

    // Görünür değilken klavye + FrameTick gönder, sonra bir önceki frame callback'in tutulmasını doğrula:
    // foot sürekli animasyon/cursor blink yaparsa bile callback almadığı için yeni kare basmaz.
    for _ in 0..5 {
        handle.send(WaylandCmd::FrameTick);
        std::thread::sleep(Duration::from_millis(30));
    }
    let mut frames_while_hidden = 0usize;
    while let Some(ev) = handle.try_recv() {
        if matches!(ev, WaylandEvent::Frame(f) if f.key.owner == sr) {
            frames_while_hidden += 1;
        }
    }
    // En fazla gizlemeden önce zaten yolda olan 1 kare gelebilir; 2+ gelirse callback sızıyordur.
    assert!(
        frames_while_hidden <= 1,
        "gizliyken birden fazla kare geldi: {frames_while_hidden}"
    );

    // Kapatma -> Exited ve soket temizliği.
    handle.send(WaylandCmd::Visible(sr, true));
    handle.send(WaylandCmd::Close(sr));
    let exited = recv_until(
        &handle,
        Duration::from_secs(8),
        |ev| matches!(ev, WaylandEvent::Exited { surface, .. } if *surface == sr),
    );
    assert!(exited.is_some(), "Close sonrası Exited gelmedi");
    assert!(
        !rt.join("s1-0.sock").exists(),
        "çıkış sonrası soket silinmemiş"
    );
}

#[test]
fn foot_keyboard_input_and_repeat_ignored() {
    if !has_foot() {
        eprintln!("foot bulunamadı, test atlandı");
        return;
    }
    let tmp = TempDir::new("kbd");
    let rt = tmp.path().join("run");
    let out_file = tmp.path().join("typed.txt");
    let out_path_str = out_file.to_str().expect("utf8 tmp yolu").to_owned();

    let handle = start(Config {
        runtime_dir: rt,
        waker: Arc::new(|| {}),
        output_size: Size {
            width: 800,
            height: 600,
        },
        keymap: None,
        dmabuf: None,
    })
    .expect("compositor başlatılamadı");

    let sr = sref(2, 0);
    let shell_cmd = format!("read x; printf '%s' \"$x\" > '{out_path_str}'");
    handle.send(WaylandCmd::Spawn(
        sr,
        SpawnSpec {
            argv: vec![
                "foot".to_owned(),
                "--config=/dev/null".to_owned(),
                "sh".to_owned(),
                "-c".to_owned(),
                shell_cmd,
            ],
            cwd: String::new(),
            env: Vec::new(),
            size: Size {
                width: 640,
                height: 400,
            },
        },
    ));

    let got_frame = recv_until(
        &handle,
        Duration::from_secs(10),
        |ev| matches!(ev, WaylandEvent::Frame(f) if f.key.owner == sr),
    );
    assert!(got_frame.is_some(), "foot ilk karesi gelmedi");

    // sh'nin read'e ulaşması için kısa bekleme.
    std::thread::sleep(Duration::from_millis(250));

    let focus_key = ImageKey {
        owner: sr,
        part: PartId(0),
    };
    handle.send(WaylandCmd::KeyboardFocus(Some(focus_key)));

    // KeyboardFocus(None) basılı tuşu bırakmalı: 'a' basılıyken odağı kaldırıp
    // foot'un tekrar gecikmesini (400ms) aşarak bekle; release gönderildiyse tek 'a' yazılır.
    handle.send(WaylandCmd::Key(KeyEvent {
        evdev: 30, // a
        keysym: String::new(),
        text: None,
        modifiers: Default::default(),
        pressed: true,
        repeat: false,
    }));
    handle.send(WaylandCmd::KeyboardFocus(None));
    let wait_until = Instant::now() + Duration::from_millis(550);
    while Instant::now() < wait_until {
        handle.send(WaylandCmd::FrameTick);
        while handle.try_recv().is_some() {}
        std::thread::sleep(Duration::from_millis(25));
    }
    handle.send(WaylandCmd::KeyboardFocus(Some(focus_key)));

    // Hem US hem Türkçe Q düzeninde aynı olan evdev kodları: h(35), e(18), l(38), o(24), Enter(28).
    let tap = |evdev: u32| {
        handle.send(WaylandCmd::Key(KeyEvent {
            evdev,
            keysym: String::new(),
            text: None,
            modifiers: Default::default(),
            pressed: true,
            repeat: false,
        }));
        handle.send(WaylandCmd::Key(KeyEvent {
            evdev,
            keysym: String::new(),
            text: None,
            modifiers: Default::default(),
            pressed: false,
            repeat: false,
        }));
    };

    tap(35); // h
    // repeat=true olan olay YOK SAYILMALI.
    handle.send(WaylandCmd::Key(KeyEvent {
        evdev: 35,
        keysym: String::new(),
        text: None,
        modifiers: Default::default(),
        pressed: true,
        repeat: true,
    }));
    tap(18); // e
    tap(38); // l
    tap(38); // l
    tap(24); // o
    tap(28); // Enter

    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline && !out_file.exists() {
        handle.send(WaylandCmd::FrameTick);
        while handle.try_recv().is_some() {}
        std::thread::sleep(Duration::from_millis(25));
    }

    let content = fs::read_to_string(&out_file).expect("foot klavye çıktısı yazılmadı");
    assert_eq!(content, "ahello");
}

#[test]
fn two_surfaces_are_isolated() {
    if !has_foot() {
        eprintln!("foot bulunamadı, test atlandı");
        return;
    }
    let tmp = TempDir::new("iso");
    let rt = tmp.path().join("run");
    let handle = start(Config {
        runtime_dir: rt.clone(),
        waker: Arc::new(|| {}),
        output_size: Size {
            width: 1280,
            height: 720,
        },
        keymap: None,
        dmabuf: None,
    })
    .expect("compositor başlatılamadı");

    let s1 = sref(10, 0);
    let s2 = sref(20, 0);
    for sr in [s1, s2] {
        handle.send(WaylandCmd::Spawn(
            sr,
            SpawnSpec {
                argv: vec![
                    "foot".to_owned(),
                    "--config=/dev/null".to_owned(),
                    "sh".to_owned(),
                    "-c".to_owned(),
                    "sleep 30".to_owned(),
                ],
                cwd: String::new(),
                env: Vec::new(),
                size: Size {
                    width: 480,
                    height: 320,
                },
            },
        ));
    }

    let mut mapped1 = false;
    let mut mapped2 = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !(mapped1 && mapped2) {
        handle.send(WaylandCmd::FrameTick);
        while let Some(ev) = handle.try_recv() {
            match ev {
                WaylandEvent::Mapped(s) if s == s1 => mapped1 = true,
                WaylandEvent::Mapped(s) if s == s2 => mapped2 = true,
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(mapped1 && mapped2, "iki foot yüzeyi de map olmadı");
    assert!(rt.join("s10-0.sock").exists());
    assert!(rt.join("s20-0.sock").exists());

    // Birini kapatmak diğerini etkilememeli.
    handle.send(WaylandCmd::Close(s1));
    let exited1 = recv_until(
        &handle,
        Duration::from_secs(8),
        |ev| matches!(ev, WaylandEvent::Exited { surface, .. } if *surface == s1),
    );
    assert!(exited1.is_some(), "birinci surface kapanmadı");
    assert!(!rt.join("s10-0.sock").exists());
    assert!(rt.join("s20-0.sock").exists());

    handle.send(WaylandCmd::Configure(
        s2,
        Size {
            width: 520,
            height: 360,
        },
    ));
    let s2_resized = recv_until(&handle, Duration::from_secs(5), |ev| {
        matches!(
            ev,
            WaylandEvent::Frame(f)
                if f.key.owner == s2
                    && f.key.part == PartId(0)
                    && f.layout.width == 520
                    && f.layout.height == 360
        )
    });
    assert!(
        s2_resized.is_some(),
        "ikinci surface çalışmaya devam etmedi"
    );

    handle.send(WaylandCmd::Close(s2));
    let exited2 = recv_until(
        &handle,
        Duration::from_secs(8),
        |ev| matches!(ev, WaylandEvent::Exited { surface, .. } if *surface == s2),
    );
    assert!(exited2.is_some(), "ikinci surface kapanmadı");
}

#[test]
fn close_escalates_to_sigterm_for_non_wayland_child() {
    let tmp = TempDir::new("sigterm");
    let rt = tmp.path().join("run");
    let handle = start(Config {
        runtime_dir: rt.clone(),
        waker: Arc::new(|| {}),
        output_size: Size {
            width: 640,
            height: 480,
        },
        keymap: None,
        dmabuf: None,
    })
    .expect("compositor başlatılamadı");

    let sr = sref(30, 0);
    handle.send(WaylandCmd::Spawn(
        sr,
        SpawnSpec {
            argv: vec!["sh".to_owned(), "-c".to_owned(), "sleep 30".to_owned()],
            cwd: String::new(),
            env: Vec::new(),
            size: Size {
                width: 320,
                height: 240,
            },
        },
    ));
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    handle.send(WaylandCmd::Close(sr));

    let exited = recv_until(
        &handle,
        Duration::from_secs(7),
        |ev| matches!(ev, WaylandEvent::Exited { surface, .. } if *surface == sr),
    );
    let elapsed = started.elapsed();
    assert!(exited.is_some(), "SIGTERM sonrası Exited gelmedi");
    assert!(
        elapsed >= Duration::from_millis(2800),
        "SIGTERM çok erken gönderildi: {elapsed:?}"
    );
    assert!(!rt.join("s30-0.sock").exists());
}

fn process_is_dead_or_zombie(pid: i32) -> bool {
    let raw = rustix::process::Pid::from_raw(pid).expect("geçerli pid");
    if rustix::process::test_kill_process(raw) == Err(rustix::io::Errno::SRCH) {
        return true;
    }
    let stat_path = format!("/proc/{pid}/stat");
    fs::read_to_string(stat_path)
        .map(|s| {
            s.rsplit_once(')')
                .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'))
        })
        .unwrap_or(true)
}

#[test]
fn compositor_panic_emits_failed_kills_children_and_marks_not_alive() {
    let tmp = TempDir::new("panic");
    let rt = tmp.path().join("run");
    let pid1_file = tmp.path().join("p1.pid");
    let pid2_file = tmp.path().join("p2.pid");
    let trigger = Arc::new(AtomicBool::new(false));
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);

    let handle = start_with_panic_trigger(
        Config {
            runtime_dir: rt.clone(),
            waker: Arc::new(move || {
                wakes_cb.fetch_add(1, Ordering::Relaxed);
            }),
            output_size: Size {
                width: 800,
                height: 600,
            },
            keymap: None,
            dmabuf: None,
        },
        Arc::clone(&trigger),
    )
    .expect("compositor başlatılamadı");
    assert!(handle.is_alive());

    let s1 = sref(40, 0);
    let s2 = sref(41, 1);
    for (sr, pf) in [(s1, &pid1_file), (s2, &pid2_file)] {
        let cmd = format!("echo $$ > '{}'; exec sleep 30", pf.display());
        handle.send(WaylandCmd::Spawn(
            sr,
            SpawnSpec {
                argv: vec!["sh".to_owned(), "-c".to_owned(), cmd],
                cwd: String::new(),
                env: Vec::new(),
                size: Size {
                    width: 320,
                    height: 240,
                },
            },
        ));
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && (!pid1_file.exists() || !pid2_file.exists()) {
        std::thread::sleep(Duration::from_millis(15));
    }
    let pid1: i32 = fs::read_to_string(&pid1_file)
        .expect("p1.pid yazılmadı")
        .trim()
        .parse()
        .expect("p1.pid sayı olmalı");
    let pid2: i32 = fs::read_to_string(&pid2_file)
        .expect("p2.pid yazılmadı")
        .trim()
        .parse()
        .expect("p2.pid sayı olmalı");
    assert!(rt.join("s40-0.sock").exists());
    assert!(rt.join("s41-1.sock").exists());

    // Panik tetikle.
    trigger.store(true, Ordering::Release);
    handle.send(WaylandCmd::FrameTick);

    let mut failed = std::collections::HashSet::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && (handle.is_alive() || failed.len() < 2) {
        while let Some(ev) = handle.try_recv() {
            if let WaylandEvent::Failed(sr, msg) = ev {
                assert!(
                    msg.contains("test compositor paniği"),
                    "beklenmeyen hata mesajı: {msg}"
                );
                failed.insert(sr);
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }

    assert!(!handle.is_alive(), "panik sonrası is_alive() false olmalı");
    assert!(failed.contains(&s1), "s1 için Failed gelmedi");
    assert!(failed.contains(&s2), "s2 için Failed gelmedi");
    assert!(wakes.load(Ordering::Relaxed) >= 2, "waker tetiklenmeli");
    assert!(!rt.join("s40-0.sock").exists(), "s40 soketi silinmemiş");
    assert!(!rt.join("s41-1.sock").exists(), "s41 soketi silinmemiş");
    assert!(
        process_is_dead_or_zombie(pid1),
        "çocuk süreç {pid1} hâlâ canlı"
    );
    assert!(
        process_is_dead_or_zombie(pid2),
        "çocuk süreç {pid2} hâlâ canlı"
    );

    // Panik sonrası gönderim ve Drop ana süreci düşürmemeli.
    handle.send(WaylandCmd::FrameTick);
    drop(handle);
}

#[test]
fn compositor_panic_without_surfaces_wakes_and_marks_not_alive() {
    let tmp = TempDir::new("panic-empty");
    let trigger = Arc::new(AtomicBool::new(false));
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);

    let handle = start_with_panic_trigger(
        Config {
            runtime_dir: tmp.path().join("run"),
            waker: Arc::new(move || {
                wakes_cb.fetch_add(1, Ordering::Relaxed);
            }),
            output_size: Size {
                width: 640,
                height: 480,
            },
            keymap: None,
            dmabuf: None,
        },
        Arc::clone(&trigger),
    )
    .expect("compositor başlatılamadı");
    assert!(handle.is_alive());

    trigger.store(true, Ordering::Release);
    handle.send(WaylandCmd::FrameTick);

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && handle.is_alive() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!handle.is_alive());
    assert!(wakes.load(Ordering::Relaxed) >= 1);
    drop(handle);
}

#[test]
fn terminate_skips_grace_and_escalates_to_sigkill() {
    let tmp = TempDir::new("terminate");
    let rt = tmp.path().join("run");
    let ready = tmp.path().join("ignore.ready");
    let handle = start(Config {
        runtime_dir: rt.clone(),
        waker: Arc::new(|| {}),
        output_size: Size {
            width: 640,
            height: 480,
        },
        keymap: None,
        dmabuf: None,
    })
    .expect("compositor başlatılamadı");

    // 1) Normal süreç 3 sn grace beklemeden hemen SIGTERM ile kapanmalı.
    let s1 = sref(50, 0);
    handle.send(WaylandCmd::Spawn(
        s1,
        SpawnSpec {
            argv: vec!["sh".to_owned(), "-c".to_owned(), "sleep 30".to_owned()],
            cwd: String::new(),
            env: Vec::new(),
            size: Size {
                width: 320,
                height: 240,
            },
        },
    ));
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !rt.join("s50-0.sock").exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let started = Instant::now();
    handle.send(WaylandCmd::Terminate(s1));
    let exited1 = recv_until(
        &handle,
        Duration::from_secs(5),
        |ev| matches!(ev, WaylandEvent::Exited { surface, .. } if *surface == s1),
    );
    let elapsed1 = started.elapsed();
    assert!(exited1.is_some(), "Terminate sonrası Exited gelmedi");
    assert!(
        elapsed1 < Duration::from_millis(1500),
        "Terminate 3 sn grace bekledi: {elapsed1:?}"
    );
    assert!(!rt.join("s50-0.sock").exists());

    // 2) SIGTERM yok sayan süreç CLOSE_KILL_DELAY (2 sn) sonunda SIGKILL ile ölmeli.
    let s2 = sref(51, 0);
    handle.send(WaylandCmd::Spawn(
        s2,
        SpawnSpec {
            argv: vec![
                "sh".to_owned(),
                "-c".to_owned(),
                "trap '' TERM; echo ready > \"$READY_FILE.tmp\" && mv \"$READY_FILE.tmp\" \"$READY_FILE\"; exec sleep 30"
                    .to_owned(),
            ],
            cwd: String::new(),
            env: vec![("READY_FILE".to_owned(), Some(ready.display().to_string()))],
            size: Size {
                width: 320,
                height: 240,
            },
        },
    ));
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !ready.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ready.exists(), "trap hazırlık dosyası oluşmadı");

    let started = Instant::now();
    handle.send(WaylandCmd::Terminate(s2));
    let exited2 = recv_until(
        &handle,
        Duration::from_secs(5),
        |ev| matches!(ev, WaylandEvent::Exited { surface, .. } if *surface == s2),
    );
    let elapsed2 = started.elapsed();
    assert!(exited2.is_some(), "SIGKILL sonrası Exited gelmedi");
    assert!(
        elapsed2 >= Duration::from_millis(1800) && elapsed2 < Duration::from_millis(4500),
        "Terminate SIGKILL süresi beklenmedik: {elapsed2:?}"
    );
    assert!(!rt.join("s51-0.sock").exists());
}

#[test]
fn shm_alloc_rejects_over_limit_and_overflow() {
    let ok = shm::alloc_shm_dst(16, 4, 64).expect("sınır içi tahsis başarısız");
    assert_eq!(ok.len(), 64);
    assert!(matches!(
        shm::alloc_shm_dst(16, 5, 64),
        Err(shm::CopyError::InvalidGeometry)
    ));
    assert!(matches!(
        shm::alloc_shm_dst(shm::MAX_SHM_BYTES / 4, 5, shm::MAX_SHM_BYTES),
        Err(shm::CopyError::InvalidGeometry)
    ));
    assert!(matches!(
        shm::alloc_shm_dst(1, usize::MAX, usize::MAX),
        Err(shm::CopyError::InvalidGeometry)
    ));
    assert!(matches!(
        shm::alloc_shm_dst(usize::MAX, 2, usize::MAX),
        Err(shm::CopyError::InvalidGeometry)
    ));
}
