//! Bir Wayland uygulamasını çalıştırıp ilk karelerini PPM (`P6`) olarak yazar.
//!
//! Kullanım:
//!   scripts/host cargo run -p nvgui-wayland --example dump -- [çıktı_dizini] [kare_sayısı] -- <komut...>

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use nvgui_core::{
    frame::{CpuFrame, PixelFormat},
    geometry::Size,
    id::{SurfaceId, SurfaceRef},
};
use nvgui_wayland::{Config, SpawnSpec, WaylandCmd, WaylandEvent, start};

fn write_ppm(path: &Path, frame: &CpuFrame) -> io::Result<()> {
    let mut file = File::create(path)?;
    writeln!(
        file,
        "P6\n{} {}\n255",
        frame.layout.width, frame.layout.height
    )?;
    let w = frame.layout.width as usize;
    let h = frame.layout.height as usize;
    let stride = frame.layout.stride as usize;
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        let row = &frame.pixels[y * stride..y * stride + w * 4];
        for px in row.chunks_exact(4) {
            match frame.layout.format {
                PixelFormat::Bgra8 | PixelFormat::Bgrx8 => {
                    rgb.push(px[2]);
                    rgb.push(px[1]);
                    rgb.push(px[0]);
                }
                PixelFormat::Rgba8 | PixelFormat::Rgbx8 => {
                    rgb.push(px[0]);
                    rgb.push(px[1]);
                    rgb.push(px[2]);
                }
            }
        }
    }
    file.write_all(&rgb)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let (meta, argv) = match raw_args.iter().position(|a| a == "--") {
        Some(idx) => (&raw_args[..idx], raw_args[idx + 1..].to_vec()),
        None => (
            &raw_args[..],
            vec!["foot".to_owned(), "--config=/dev/null".to_owned()],
        ),
    };

    let out_dir = meta
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/wl-dump"));
    let max_frames: usize = meta.get(1).and_then(|s| s.parse().ok()).unwrap_or(3);
    fs::create_dir_all(&out_dir)?;

    let runtime_dir = std::env::temp_dir().join(format!("nvgui-dump-{}", std::process::id()));
    let handle = start(Config {
        runtime_dir: runtime_dir.clone(),
        waker: Arc::new(|| {}),
        output_size: Size {
            width: 800,
            height: 600,
        },
        keymap: None,
        dmabuf: None,
    })?;

    let sref = SurfaceRef {
        id: SurfaceId(1),
        generation: 0,
    };
    handle.send(WaylandCmd::Spawn(
        sref,
        SpawnSpec {
            argv,
            cwd: String::new(),
            env: Vec::new(),
            size: Size {
                width: 800,
                height: 600,
            },
        },
    ));

    let mut saved = 0usize;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && saved < max_frames {
        handle.send(WaylandCmd::FrameTick);
        while let Some(ev) = handle.try_recv() {
            match ev {
                WaylandEvent::Frame(frame) => {
                    let path = out_dir.join(format!("frame-{saved:02}-p{}.ppm", frame.key.part.0));
                    write_ppm(&path, &frame)?;
                    println!(
                        "yazıldı: {} ({}x{}, {:?})",
                        path.display(),
                        frame.layout.width,
                        frame.layout.height,
                        frame.layout.format
                    );
                    saved += 1;
                    if saved >= max_frames {
                        break;
                    }
                }
                WaylandEvent::Failed(_, msg) => {
                    eprintln!("hata: {msg}");
                    return Ok(());
                }
                WaylandEvent::Exited { code, .. } => {
                    println!("istemci çıktı: {code:?}");
                    return Ok(());
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }

    handle.send(WaylandCmd::Close(sref));
    drop(handle);
    let _ = fs::remove_dir_all(&runtime_dir);
    Ok(())
}
