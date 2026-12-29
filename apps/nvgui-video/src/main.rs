mod audio;
mod bench;
mod media;
mod player;
mod process;
mod protocol;
use anyhow::{Context, bail, ensure};
use nvgui_core::geometry::Size;
fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let mut size = Size {
        width: 1280,
        height: 720,
    };
    let mut opt = media::Options::default();
    let mut path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--child" => return process::exec(args),
            "--bench" => path = Some(args.next().context("dosya gerekli")?),
            "--yuv" => opt.yuv = true,
            "--size" => {
                let value = args.next().context("boyut eksik")?;
                let (w, h) = value.split_once('x').context("boyut WxH olmalı")?;
                size = Size {
                    width: w.parse()?,
                    height: h.parse()?,
                };
                ensure!(
                    [size.width, size.height]
                        .into_iter()
                        .all(|n| (2..=4096).contains(&n) && n % 2 == 0),
                    "geçersiz boyut"
                );
            }
            "--hwaccel" => {
                opt.hw = match args.next().as_deref() {
                    Some("auto") => true,
                    Some("none") => false,
                    _ => bail!("hwaccel auto veya none olmalı"),
                }
            }
            _ => bail!("kullanım: nvgui-video [--hwaccel auto|none] [--size WxH] [--bench dosya]"),
        }
    }
    if let Some(path) = path {
        let path = if protocol::remote(&path) {
            path
        } else {
            std::fs::canonicalize(path)?.to_string_lossy().into_owned()
        };
        return bench::run(&path, size, opt);
    }
    player::run(opt.hw)
}
