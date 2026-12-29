use crate::media::{Decoder, Options, Probe};
use anyhow::{Context, Result, ensure};
use nvgui_core::geometry::Size;
use std::{
    fs,
    sync::mpsc::RecvTimeoutError,
    time::{Duration, Instant},
};

fn cpu() -> Result<f64> {
    let line = fs::read_to_string("/proc/self/stat")?;
    let ticks = line
        .rsplit_once(')')
        .context("stat okunamadı")?
        .1
        .split_whitespace()
        .skip(11)
        .take(4)
        .map(str::parse::<u64>)
        .sum::<Result<u64, _>>()?;
    Ok(ticks as f64 / rustix::param::clock_ticks_per_second() as f64)
}
fn rss(pid: u32) -> u64 {
    fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|s| {
            s.lines().find_map(|l| {
                l.strip_prefix("VmRSS:")?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()
            })
        })
        .unwrap_or_default()
}
pub fn run(path: &str, size: Size, opt: Options) -> Result<()> {
    let start = Instant::now();
    let probe = Probe::start(path)?;
    let mut decoder = Decoder::start(path, 0., size, opt)?;
    let mut first = 0.;
    let mut frames = 0;
    let mut late = 0;
    let mut peak = 0;
    let mut last = 0.;
    while start.elapsed() < Duration::from_secs(45) {
        peak = peak.max(
            rss(std::process::id())
                + decoder
                    .jobs
                    .pids()
                    .chain(probe.jobs.pids())
                    .map(rss)
                    .sum::<u64>(),
        );
        match decoder.rx.recv_timeout(Duration::from_secs(10)) {
            Ok(frame) => {
                let frame = frame?;
                let now = start.elapsed().as_secs_f64();
                if frames == 0 {
                    first = now;
                }
                if now - first > frame.pts + 0.040 {
                    late += 1;
                }
                last = now;
                frames += 1;
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(e) => return Err(e.into()),
        }
    }
    ensure!(frames > 0 && !decoder.jobs.failed()?, "video çözülemedi");
    drop(decoder);
    drop(probe);
    println!(
        "{}x{} ilk_kare_ms={:.2} çözme_fps={:.2} kare={} atılan={} CPU={:.1}% tepe_RSS_MiB={:.1}",
        size.width,
        size.height,
        first * 1000.,
        if frames > 1 {
            (frames - 1) as f64 / (last - first)
        } else {
            1. / first
        },
        frames,
        late,
        100. * cpu()? / start.elapsed().as_secs_f64(),
        peak as f64 / 1024.
    );
    Ok(())
}
