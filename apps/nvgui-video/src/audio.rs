use crate::process::{self, Jobs};
use anyhow::Context;
use std::{
    io::{Read, Write},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

const RATE: f64 = 192000.;
const LATENCY: f64 = 0.020;
const SINKS: [(&str, &[&str]); 3] = [
    (
        "pw-cat",
        &[
            "--playback",
            "--raw",
            "--format=s16",
            "--rate=48000",
            "--channels=2",
            "--latency=20ms",
            "-",
        ],
    ),
    (
        "aplay",
        &[
            "-q", "-t", "raw", "-f", "S16_LE", "-r", "48000", "-c", "2", "-B", "20000",
        ],
    ),
    (
        "paplay",
        &[
            "--raw",
            "--format=s16le",
            "--rate=48000",
            "--channels=2",
            "--latency-msec=20",
        ],
    ),
];

fn tempo(mut speed: f64) -> String {
    let mut parts = vec!["aresample=async=1:first_pts=0".to_string()];
    while !(0.5..=2.).contains(&speed) {
        let step = speed.clamp(0.5, 2.);
        parts.push(format!("atempo={step}"));
        speed /= step;
    }
    if speed != 1. {
        parts.push(format!("atempo={speed}"));
    }
    parts.join(",")
}

fn scale(samples: &mut [u8], gain: f64) {
    if gain == 100. {
        return;
    }
    for pair in samples.chunks_exact_mut(2) {
        let v = i16::from_le_bytes([pair[0], pair[1]]);
        pair.copy_from_slice(&((v as f64 * gain / 100.) as i16).to_le_bytes());
    }
}

pub enum AudioError {
    Output(anyhow::Error),
    Media(anyhow::Error),
}

impl std::fmt::Display for AudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Output(e) | Self::Media(e) => write!(f, "{e}"),
        }
    }
}

pub struct Audio {
    bytes: Arc<AtomicU64>,
    gain: Arc<AtomicU64>,
    done: Receiver<std::result::Result<(), AudioError>>,
    jobs: Jobs,
    last: (u64, Instant),
}

impl Audio {
    pub fn start(
        path: &str,
        pos: f64,
        speed: f64,
        track: u16,
        gain: f64,
        sink: &mut usize,
    ) -> std::result::Result<Self, AudioError> {
        let (mut jobs, mut output) = loop {
            let Some((prog, args)) = SINKS.get(*sink) else {
                return Err(AudioError::Output(anyhow::anyhow!("ses çıkışı bulunamadı")));
            };
            if std::env::var_os("PATH")
                .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(prog).is_file()))
            {
                let mut jobs = Jobs::default();
                let opened = jobs
                    .spawn(
                        process::command(prog)
                            .args(*args)
                            .stdin(Stdio::piped())
                            .stdout(Stdio::null()),
                    )
                    .and_then(|child| child.stdin.take().context("ses çıkışı açılamadı"))
                    .and_then(|output| {
                        rustix::pipe::fcntl_setpipe_size(&output, 4096)?;
                        Ok(output)
                    });
                match opened {
                    Ok(output) => break (jobs, output),
                    Err(e) => {
                        eprintln!("Ses çıkışı denenemedi ({prog}): {e}");
                    }
                }
            }
            *sink += 1;
        };
        let mut cmd = process::input(path, pos, false);
        cmd.args([
            "-map",
            &format!("0:a:{}", track - 1),
            "-af",
            &tempo(speed),
            "-f",
            "s16le",
            "-ac",
            "2",
            "-ar",
            "48000",
            "pipe:1",
        ]);
        let mut input = jobs
            .spawn(&mut cmd)
            .and_then(|child| child.stdout.take().context("ses kanalı yok"))
            .map_err(AudioError::Media)?;
        let bytes = Arc::new(AtomicU64::new(0));
        let gain = Arc::new(AtomicU64::new(gain.to_bits()));
        let (progress, volume) = (bytes.clone(), gain.clone());
        let (tx, done) = mpsc::channel();
        jobs.run(move || {
            let result = (|| -> std::result::Result<(), AudioError> {
                let mut data = [0u8; 960];
                let mut written = 0;
                let mut origin = None;
                loop {
                    let mut n = 0;
                    while n < data.len() {
                        let len = input
                            .read(&mut data[n..])
                            .map_err(|e| AudioError::Media(e.into()))?;
                        if len == 0 {
                            break;
                        }
                        n += len;
                    }
                    if n == 0 {
                        break;
                    }
                    let start = *origin.get_or_insert_with(Instant::now);
                    scale(&mut data[..n], f64::from_bits(volume.load(Relaxed)));
                    output
                        .write_all(&data[..n])
                        .map_err(|e| AudioError::Output(e.into()))?;
                    written += n as u64;
                    let queued = rustix::io::ioctl_fionread(&output)
                        .map_err(|e| AudioError::Output(e.into()))?;
                    progress.store(written.saturating_sub(queued), Relaxed);
                    // Büyük kullanıcı tamponuna bir anda çok fazla ses teslim etme.
                    let ahead = written as f64 / RATE - start.elapsed().as_secs_f64();
                    if ahead > LATENCY {
                        thread::sleep(Duration::from_secs_f64((ahead - LATENCY).min(0.005)));
                    }
                }
                if written == 0 {
                    return Err(AudioError::Media(anyhow::anyhow!("ses çözülemedi")));
                }
                drop(output);
                thread::sleep(Duration::from_millis(45));
                Ok(())
            })();
            let _ = tx.send(result);
        })
        .map_err(AudioError::Media)?;
        Ok(Self {
            bytes,
            gain,
            done,
            jobs,
            last: (0, Instant::now()),
        })
    }
    pub fn volume(&self, gain: f64) {
        self.gain.store(gain.to_bits(), Relaxed);
    }
    pub fn time(&mut self) -> std::result::Result<Option<f64>, AudioError> {
        if self.jobs.failed_at(0).map_err(AudioError::Output)? {
            return Err(AudioError::Output(anyhow::anyhow!("ses çıkışı durdu")));
        }
        if self.jobs.failed_at(1).map_err(AudioError::Media)? {
            return Err(AudioError::Media(anyhow::anyhow!("ses süreci durdu")));
        }
        match self.done.try_recv() {
            Ok(Ok(())) => Ok(None),
            Ok(Err(e)) => Err(e),
            Err(TryRecvError::Disconnected) => {
                Err(AudioError::Media(anyhow::anyhow!("ses kanalı kapandı")))
            }
            Err(TryRecvError::Empty) => {
                let n = self.bytes.load(Relaxed);
                if self.last.0 != n {
                    self.last = (n, Instant::now());
                }
                if self.last.1.elapsed() >= Duration::from_secs(5) {
                    return Err(AudioError::Media(anyhow::anyhow!(
                        "ses bekleme süresi doldu"
                    )));
                }
                Ok(Some(played(n)))
            }
        }
    }
}

fn played(n: u64) -> f64 {
    (n as f64 / RATE - LATENCY).max(0.)
}

pub struct Clock {
    pub pos: f64,
    pub speed: f64,
    pub paused: bool,
    origin: f64,
    since: Instant,
}
impl Clock {
    pub fn new(pos: f64, speed: f64, paused: bool) -> Self {
        Self {
            pos,
            speed,
            paused,
            origin: pos,
            since: Instant::now(),
        }
    }
    pub fn reset(&mut self, pos: f64) {
        self.pos = pos;
        self.origin = pos;
        self.since = Instant::now();
    }
    pub fn tick(&mut self, audio: Option<f64>) {
        if !self.paused {
            self.pos = self.origin
                + audio.unwrap_or_else(|| self.since.elapsed().as_secs_f64()) * self.speed;
        }
    }
    pub fn delay(&self, pts: f64) -> f64 {
        (pts - self.pos) / self.speed
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn atempo_and_gain() {
        assert!(tempo(4.).ends_with(",atempo=2,atempo=2"));
        assert!(tempo(0.25).ends_with(",atempo=0.5,atempo=0.5"));
        let mut buf = 30000i16.to_le_bytes();
        scale(&mut buf, 130.);
        assert_eq!(buf, i16::MAX.to_le_bytes());
        scale(&mut buf, 0.);
        assert_eq!(buf, [0, 0]);
    }
    #[test]
    fn clocks_and_drift() {
        let mut c = Clock::new(1., 1., false);
        c.since -= Duration::from_secs(2);
        c.tick(None);
        assert!((c.pos - 3.).abs() < 0.02);
        c.paused = true;
        c.tick(Some(5.));
        assert!((c.pos - 3.).abs() < 0.02);
        c.paused = false;
        c.reset(3.);
        c.speed = 4.;
        for i in 0..=12000 {
            c.tick(Some(played(i * 960 + 3840)));
            assert!(c.delay(3. + i as f64 * 0.020).abs() < 1e-9);
        }
        assert_eq!(c.pos, 243.);
    }
}
