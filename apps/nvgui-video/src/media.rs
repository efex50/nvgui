use crate::{
    process::{self, Jobs},
    protocol::{MAX_TIME, remote},
};
use anyhow::{Context, Result, ensure};
use nvgui_core::geometry::Size;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read},
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{self, Receiver},
    },
    time::Instant,
};

pub struct Probe {
    pub rx: Receiver<Result<Info>>,
    pub jobs: Jobs,
}

#[derive(Default, Debug)]
pub struct Info {
    pub duration: f64,
    pub video: bool,
    pub cover: bool,
    pub hdr: bool,
    pub audio: u16,
    pub bitmap: Vec<bool>,
    pub tracks: Vec<Value>,
    pub chapters: Vec<Value>,
}

fn label(v: &Value) -> String {
    v.as_str()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(48)
        .collect()
}
fn seconds(v: &Value) -> f64 {
    v.as_str()
        .and_then(|s| s.parse().ok())
        .filter(|t| (0.0..=MAX_TIME).contains(t))
        .unwrap_or_default()
}

impl Info {
    pub fn parse(raw: &[u8]) -> Result<Self> {
        let root: Value = serde_json::from_slice(raw)?;
        let mut info = Info {
            duration: seconds(&root["format"]["duration"]),
            ..Self::default()
        };
        for s in root["streams"]
            .as_array()
            .context("iz yok")?
            .iter()
            .take(128)
        {
            let (kind, id) = match s["codec_type"].as_str() {
                Some("video") if !info.video => {
                    info.video = true;
                    info.cover = s["disposition"]["attached_pic"] == 1;
                    info.hdr = matches!(
                        s["color_transfer"].as_str(),
                        Some("smpte2084" | "arib-std-b67")
                    );
                    continue;
                }
                Some("audio") => {
                    info.audio += 1;
                    ("audio", info.audio)
                }
                Some("subtitle") => {
                    info.bitmap.push(matches!(
                        s["codec_name"].as_str(),
                        Some("dvd_subtitle" | "hdmv_pgs_subtitle" | "dvb_subtitle" | "xsub")
                    ));
                    ("sub", info.bitmap.len() as u16)
                }
                _ => continue,
            };
            info.tracks.push(json!({"type":kind,"id":id,"title":label(&s["tags"]["title"]),"lang":label(&s["tags"]["language"])}));
        }
        ensure!(info.video || info.audio > 0, "oynatılabilir iz yok");
        if let Some(chapters) = root["chapters"].as_array() {
            for ch in chapters.iter().take(512) {
                info.chapters.push(
                    json!({"title":label(&ch["tags"]["title"]),"time":seconds(&ch["start_time"])}),
                );
            }
        }
        Ok(info)
    }
    pub fn message(&self) -> Value {
        json!({"duration":self.duration,"tracks":self.tracks,"chapters":self.chapters})
    }
}

impl Probe {
    pub fn start(path: &str) -> Result<Self> {
        let mut jobs = Jobs::default();
        let mut cmd = process::command("ffprobe");
        cmd.args(["-v","error","-show_entries","format=duration:stream=codec_type,codec_name,color_transfer:stream_tags=language,title:stream_disposition=attached_pic:chapter=start_time:chapter_tags=title","-of","json"]);
        process::source(&mut cmd, path);
        let stdout = jobs
            .spawn(&mut cmd)?
            .stdout
            .take()
            .context("ffprobe çıktısı yok")?;
        let (tx, rx) = mpsc::channel();
        jobs.run(move || {
            let mut data = Vec::new();
            let result = stdout
                .take(2 * 1024 * 1024)
                .read_to_end(&mut data)
                .map_err(Into::into)
                .and_then(|_| Info::parse(&data));
            let _ = tx.send(result);
        })?;
        Ok(Self { rx, jobs })
    }
}

pub struct Picture {
    pub pts: f64,
    pub pixels: Vec<u8>,
    pub size: Size,
    pub recycle: Option<mpsc::SyncSender<Vec<u8>>>,
}

impl Drop for Picture {
    fn drop(&mut self) {
        if let Some(tx) = &self.recycle {
            // Çözücü değiştiyse veya iki yedek de hazırsa bellek serbest kalır.
            let _ = tx.try_send(std::mem::take(&mut self.pixels));
        }
    }
}

pub struct Decoder {
    // Gönderici dolu kuyrukta uyuyabilir. Join'den önce alıcı kapanmalı.
    pub rx: Receiver<Result<Picture>>,
    pub jobs: Jobs,
    pub started: Instant,
    no_video: Arc<AtomicBool>,
}
#[derive(Clone, Copy, Default)]
pub struct Options {
    pub hw: bool,
    pub hdr: bool,
    pub sub: Option<(usize, bool)>,
    pub yuv: bool,
}

fn escape(path: &str) -> String {
    fn layer(input: &str, special: &str) -> String {
        let mut s = String::new();
        for ch in input.chars() {
            if special.contains(ch) {
                s.push('\\');
            }
            s.push(ch);
        }
        s
    }
    layer(&layer(path, "\\': \t"), "\\'[],; \t")
}

fn filters(path: &str, pos: f64, size: Size, opt: Options) -> String {
    let mut vf = String::new();
    if opt.hdr {
        vf.push_str("zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable,zscale=t=bt709:m=bt709:r=tv,format=yuv420p,");
    }
    if let Some((n, false)) = opt.sub {
        let (file, index) = if remote(path) {
            ("pipe:0", 0)
        } else {
            (path, n)
        };
        vf.push_str(&format!(
            "setpts=PTS+{pos:.6}/TB,subtitles=filename={}:si={index},setpts=PTS-{pos:.6}/TB,",
            escape(file)
        ));
    }
    let Size {
        width: w,
        height: h,
    } = size;
    let fmt = if opt.yuv { "yuv420p" } else { "bgr0" };
    format!(
        "{vf}scale={w}:{h}:force_original_aspect_ratio=decrease:reset_sar=1:flags=bilinear,format={fmt},pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:black"
    )
}

type FrameResult = Result<Picture>;
fn frame_queue() -> (mpsc::SyncSender<FrameResult>, Receiver<FrameResult>) {
    mpsc::sync_channel(2)
}
impl Decoder {
    pub fn no_video(&self) -> bool {
        self.no_video.load(Relaxed)
    }
    pub fn start(path: &str, pos: f64, size: Size, opt: Options) -> Result<Self> {
        let started = Instant::now();
        let mut jobs = Jobs::default();
        let mut cmd = process::input(path, pos, opt.hw);
        let vf = filters(path, pos, size, opt);
        if let Some((n, true)) = opt.sub {
            cmd.args([
                "-filter_complex_threads",
                "3",
                "-filter_complex",
                &format!("[0:v:0][0:s:{n}]overlay=eof_action=pass,{vf}[v]"),
                "-map",
                "[v]",
            ]);
        } else {
            if let Some((n, false)) = opt.sub
                && remote(path)
            {
                // subtitles kendi girdisini açar. Ağ kaynağını sadece izin listeli süreç okusun.
                let mut extract = process::input(path, 0., false);
                extract.args(["-map", &format!("0:s:{n}"), "-f", "ass", "pipe:1"]);
                cmd.stdin(
                    jobs.spawn(&mut extract)?
                        .stdout
                        .take()
                        .context("altyazı okunamadı")?,
                );
            }
            cmd.args(["-map", "0:v:0", "-vf", &vf]);
        }
        // Çoklamadan hemen önceki gerçek PTS, değişken hızda da ham kareyle bire bir eşleşir.
        cmd.args([
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "1:1000000",
            "-stats_mux_pre",
            "pipe:2",
            "-stats_mux_pre_fmt",
            "nvgui={pts}",
            "-threads:v",
            "1",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stderr(Stdio::piped());
        // Küçük sistem borularında 4K kare başına binlerce uyanmayı önle.
        let (mut out, writer) = UnixStream::pair()?;
        rustix::net::sockopt::set_socket_send_buffer_size(&writer, 1024 * 1024)?;
        cmd.stdout(OwnedFd::from(writer));
        let c = jobs.spawn(&mut cmd)?;
        drop(cmd);
        let err = c.stderr.take().context("zaman kanalı yok")?;
        let (stamps, pts) = mpsc::sync_channel(8);
        let no_video = Arc::new(AtomicBool::new(false));
        let missing = no_video.clone();
        jobs.run(move || {
            let mut log = BufReader::new(err);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match log.by_ref().take(4096).read_until(b'\n', &mut buf) {
                    Ok(0) => break,
                    Err(e) => {
                        eprintln!("Zaman damgası okunamadı: {e}");
                        break;
                    }
                    Ok(_) => {}
                }
                let text = String::from_utf8_lossy(&buf);
                if let Some(t) = text
                    .strip_prefix("nvgui=")
                    .and_then(|s| s.trim().parse::<i64>().ok())
                {
                    if stamps.send(t).is_err() {
                        break;
                    }
                } else {
                    if !text.starts_with("nvgui=")
                        && (text.contains("matches no streams")
                            || text.contains("does not contain any stream"))
                    {
                        missing.store(true, Relaxed);
                    }
                    eprint!("{text}");
                }
            }
        })?;
        let (tx, rx) = frame_queue();
        let (recycle, spare) = mpsc::sync_channel(2);
        jobs.run(move || {
            let count = size.width as usize * size.height as usize;
            let bytes = if opt.yuv { count * 3 / 2 } else { count * 4 };
            while let Ok(micros) = pts.recv() {
                let mut pixels = spare.try_recv().unwrap_or_else(|_| vec![0; bytes]);
                if let Err(e) = out.read_exact(&mut pixels) {
                    let _ = tx.send(Err(e.into()));
                    break;
                }
                if opt.yuv {
                    pixels = convert(&pixels, size);
                }
                let picture = Picture {
                    pts: pos + micros.max(0) as f64 / 1e6,
                    pixels,
                    size,
                    recycle: (!opt.yuv).then(|| recycle.clone()),
                };
                if tx.send(Ok(picture)).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self {
            rx,
            jobs,
            started,
            no_video,
        })
    }
}

fn convert(src: &[u8], size: Size) -> Vec<u8> {
    let w = size.width as usize;
    let n = w * size.height as usize;
    let (y, uv) = src.split_at(n);
    let (u, v) = uv.split_at(n / 4);
    let mut out = vec![255; n * 4];
    for (j, (line, row)) in y
        .chunks_exact(w)
        .zip(out.chunks_exact_mut(w * 4))
        .enumerate()
    {
        for (i, (l, p)) in line.iter().zip(row.chunks_exact_mut(4)).enumerate() {
            let idx = (j / 2) * (w / 2) + i / 2;
            let u = u[idx] as i32 - 128;
            let v = v[idx] as i32 - 128;
            let l = 298 * (*l as i32 - 16) + 128;
            p[0] = ((l + 516 * u) >> 8).clamp(0, 255) as u8;
            p[1] = ((l - 100 * u - 208 * v) >> 8).clamp(0, 255) as u8;
            p[2] = ((l + 409 * v) >> 8).clamp(0, 255) as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escape_layers() {
        assert_eq!(escape("a:b[c],;"), r"a\\:b\[c\]\,\;");
        assert_eq!(escape(r"'\\"), r"\\\'\\\\\\\\");
        assert_eq!(escape("a\tb\t"), "a\\\\\\\tb\\\\\\\t");
    }
    #[test]
    fn bounded_frames() {
        let (tx, _rx) = frame_queue();
        let frame = || {
            Ok(Picture {
                pts: 1.,
                size: Size {
                    width: 1,
                    height: 1,
                },
                pixels: vec![0; 4],
                recycle: None,
            })
        };
        assert!(tx.try_send(frame()).is_ok() && tx.try_send(frame()).is_ok());
        assert!(matches!(
            tx.try_send(frame()),
            Err(mpsc::TrySendError::Full(_))
        ));
    }
}
