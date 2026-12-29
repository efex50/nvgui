//! Uzak pencere akışı: `present` iletileri ve sıkıştırılmış kare farkları tek bayt akışında
//! (ssh) taşınır. Paylaşılan bellek ağdan geçemediği için karelerin yalnızca değişen
//! dikdörtgenleri gönderilir; zstd penceresi önceki kareleri de kapsadığından kaydırılan
//! metin yeniden gönderilmez.

use crate::wire::WireError;
use nvgui_core::frame::{AlphaMode, PixelFormat, PixelLayout};
use nvgui_core::geometry::{PixelRect, Size};
use std::io::{self, Read, Write};
use zstd::stream::raw::{
    CParameter, DParameter, Decoder, Encoder, InBuffer, Operation as _, OutBuffer,
};

/// Akış biçiminin sürümü; `PRESENT_VERSION` ile birlikte uyuşmalıdır.
pub const STREAM_VERSION: u32 = 2;

const MAX_RECORD: usize = 256 << 20;
const MAX_RECTS: usize = 4096;
/// 16 MiB: 1080p'de iki, 720p'de dört kare.
const WINDOW_LOG: u32 = 24;
/// Bundan uzun iletiler (ör. 60 KiB keymap) sıkıştırılır.
const COMPRESS_MESSAGE: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    /// `present` modülünün kodladığı ileti.
    Message(Vec<u8>),
    Frame(FramePacket),
    /// İstemci bu numaralı kareyi işledi.
    Ack(u64),
    /// Sunucudaki sesin ham parçası (`AUDIO_*`); yalnızca sunucudan istemciye.
    Audio(Vec<u8>),
}

pub const AUDIO_RATE: u32 = 48_000;
/// s16le, iki kanal.
pub const AUDIO_BYTES_PER_SEC: usize = AUDIO_RATE as usize * 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FramePacket {
    pub seq: u64,
    pub size: Size,
    pub rects: Vec<PixelRect>,
    pub data: Vec<u8>,
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

pub fn write_record(out: &mut impl Write, record: &Record) -> io::Result<()> {
    let (kind, body) = match record {
        Record::Message(bytes) if bytes.len() > COMPRESS_MESSAGE => {
            (3, zstd::bulk::compress(bytes, 3)?)
        }
        Record::Message(bytes) => (0, bytes.clone()),
        Record::Frame(f) => {
            let mut b = Vec::with_capacity(20 + f.rects.len() * 16 + f.data.len());
            b.extend(f.seq.to_le_bytes());
            for v in [f.size.width, f.size.height, f.rects.len() as u32] {
                b.extend(v.to_le_bytes());
            }
            for r in &f.rects {
                for v in [r.x, r.y, r.width, r.height] {
                    b.extend(v.to_le_bytes());
                }
            }
            b.extend(&f.data);
            (1, b)
        }
        Record::Ack(seq) => (2, seq.to_le_bytes().to_vec()),
        Record::Audio(pcm) => (4, pcm.clone()),
    };
    let mut buf = Vec::with_capacity(5 + body.len());
    buf.push(kind);
    buf.extend((body.len() as u32).to_le_bytes());
    buf.extend(body);
    // Tek yazma: küçük parçalar ssh'te ayrı paket olmasın.
    out.write_all(&buf)?;
    out.flush()
}

pub fn read_record(input: &mut impl Read) -> io::Result<Record> {
    let mut head = [0u8; 5];
    input.read_exact(&mut head)?;
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    // Gövdeyi okumadan önce türe göre uzunluk sınırı uygula.
    let max_len = match head[0] {
        0 => crate::wire::MAX_FRAME_BYTES,
        1 => MAX_RECORD,
        2 => {
            if len == 8 {
                8
            } else {
                return Err(invalid("bozuk onay"));
            }
        }
        3 => 8 << 20,
        4 => AUDIO_BYTES_PER_SEC / 4,
        _ => return Err(invalid("bilinmeyen kayıt türü")),
    };
    if len > max_len {
        return Err(invalid("kayıt çok büyük"));
    }
    let mut body = Vec::new();
    input.by_ref().take(len as u64).read_to_end(&mut body)?;
    if body.len() != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    match head[0] {
        0 => Ok(Record::Message(body)),
        1 => read_frame(&body).map(Record::Frame),
        2 => Ok(Record::Ack(u64::from_le_bytes(
            body.try_into().map_err(|_| invalid("bozuk onay"))?,
        ))),
        3 => zstd::bulk::decompress(&body, 8 << 20).map(Record::Message),
        4 => Ok(Record::Audio(body)),
        _ => Err(invalid("bilinmeyen kayıt türü")),
    }
}

fn read_frame(body: &[u8]) -> io::Result<FramePacket> {
    let (head, rest) = body
        .split_at_checked(20)
        .ok_or_else(|| invalid("kısa kare"))?;
    let word = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let count = word(head, 16) as usize;
    if count > MAX_RECTS {
        return Err(invalid("çok fazla dikdörtgen"));
    }
    let (rects, data) = rest
        .split_at_checked(count * 16)
        .ok_or_else(|| invalid("kısa kare"))?;
    Ok(FramePacket {
        seq: u64::from(word(head, 0)) | u64::from(word(head, 4)) << 32,
        size: Size {
            width: word(head, 8),
            height: word(head, 12),
        },
        rects: rects
            .chunks_exact(16)
            .map(|r| PixelRect {
                x: word(r, 0),
                y: word(r, 4),
                width: word(r, 8),
                height: word(r, 12),
            })
            .collect(),
        data: data.to_vec(),
    })
}

/// Pencere tamponlarının düzeni; iki uç da aynı biçimi kullanır.
pub fn output_layout(size: Size) -> PixelLayout {
    PixelLayout {
        width: size.width,
        height: size.height,
        stride: size.width.saturating_mul(4),
        format: PixelFormat::Bgrx8,
        alpha: AlphaMode::Opaque,
    }
}

/// Değişen alanlar: yakın satırlar bantta, bant içinde yalnızca değişen sütun aralığı.
pub fn changed_rects(old: &[u8], new: &[u8], size: Size) -> Vec<PixelRect> {
    const GAP: u32 = 4;
    let row = size.width as usize * 4;
    if row == 0 || size.height == 0 {
        return Vec::new();
    }
    let full = PixelRect {
        x: 0,
        y: 0,
        width: size.width,
        height: size.height,
    };
    if old.len() != new.len() {
        return vec![full];
    }
    let mut out: Vec<PixelRect> = Vec::new();
    for (y, (a, b)) in old.chunks_exact(row).zip(new.chunks_exact(row)).enumerate() {
        if a == b {
            continue;
        }
        let differs = |(p, q): (&[u8], &[u8])| p != q;
        let mut pairs = a.chunks_exact(4).zip(b.chunks_exact(4));
        let first = pairs.position(differs).unwrap_or(0) as u32;
        let last = first + 1 + pairs.rposition(differs).map_or(0, |i| i as u32 + 1);
        let y = y as u32;
        match out.last_mut() {
            Some(r) if y - (r.y + r.height) < GAP => {
                let right = (r.x + r.width).max(last);
                r.x = r.x.min(first);
                r.width = right - r.x;
                r.height = y + 1 - r.y;
            }
            _ => out.push(PixelRect {
                x: first,
                y,
                width: last - first,
                height: 1,
            }),
        }
    }
    if out.len() > MAX_RECTS {
        return vec![full];
    }
    out
}

/// Bağlantı boyunca tek sıkıştırma akışı.
pub struct FrameEncoder {
    zstd: Encoder<'static>,
    raw: Vec<u8>,
}

impl FrameEncoder {
    pub fn new() -> io::Result<Self> {
        let mut zstd = Encoder::new(1)?;
        zstd.set_parameter(CParameter::WindowLog(WINDOW_LOG))?;
        zstd.set_parameter(CParameter::EnableLongDistanceMatching(true))?;
        Ok(Self {
            zstd,
            raw: Vec::new(),
        })
    }

    pub fn encode(
        &mut self,
        seq: u64,
        size: Size,
        pixels: &[u8],
        rects: Vec<PixelRect>,
    ) -> io::Result<FramePacket> {
        self.raw.clear();
        for r in &rects {
            for line in lines(*r, size) {
                self.raw.extend_from_slice(&pixels[line]);
            }
        }
        let mut data = vec![0u8; 64 << 10];
        let mut used = 0;
        let mut input = InBuffer::around(&self.raw);
        loop {
            if data.len() - used < 32 << 10 {
                data.resize(data.len() * 2, 0);
            }
            let mut out = OutBuffer::around(&mut data[used..]);
            let done = if input.pos() < self.raw.len() {
                self.zstd.run(&mut input, &mut out)?;
                false
            } else {
                self.zstd.flush(&mut out)? == 0
            };
            used += out.pos();
            if done {
                break;
            }
        }
        data.truncate(used);
        Ok(FramePacket {
            seq,
            size,
            rects,
            data,
        })
    }
}

pub struct FrameDecoder {
    zstd: Decoder<'static>,
    raw: Vec<u8>,
}

impl FrameDecoder {
    pub fn new() -> io::Result<Self> {
        let mut zstd = Decoder::new()?;
        zstd.set_parameter(DParameter::WindowLogMax(WINDOW_LOG))?;
        Ok(Self {
            zstd,
            raw: Vec::new(),
        })
    }

    /// Kareyi `pixels` üzerine uygular; boyut değiştiyse `pixels` yeniden kurulur.
    pub fn decode(&mut self, frame: &FramePacket, pixels: &mut Vec<u8>) -> Result<(), WireError> {
        let bad = |what: &str| WireError::Decode(what.to_owned());
        let size = frame.size;
        let len = crate::shm::validate_layout(&output_layout(size))
            .map_err(|e| WireError::Decode(e.to_string()))?;
        let mut total = 0usize;
        for r in &frame.rects {
            let inside = |start: u32, extent: u32, max: u32| {
                start.checked_add(extent).is_some_and(|end| end <= max)
            };
            if !inside(r.x, r.width, size.width) || !inside(r.y, r.height, size.height) {
                return Err(bad("dikdörtgen karenin dışında"));
            }
            total += r.width as usize * r.height as usize * 4;
        }
        // Çakışan dikdörtgenlerle bellek şişirilemesin.
        if total > len {
            return Err(bad("kare verisi boyutunu aşıyor"));
        }
        self.raw.resize(total, 0);
        let mut input = InBuffer::around(&frame.data);
        let mut used = 0;
        loop {
            let before = (input.pos(), used);
            let mut out = OutBuffer::around(&mut self.raw[used..]);
            self.zstd
                .run(&mut input, &mut out)
                .map_err(|e| WireError::Decode(e.to_string()))?;
            used += out.pos();
            if (input.pos(), used) == before {
                break;
            }
        }
        if used != total || input.pos() != frame.data.len() {
            return Err(bad("kare verisi eksik ya da fazla"));
        }
        if pixels.len() != len {
            pixels.clear();
            pixels.resize(len, 0);
        }
        let mut at = 0;
        for r in &frame.rects {
            for line in lines(*r, size) {
                let n = line.len();
                pixels[line].copy_from_slice(&self.raw[at..at + n]);
                at += n;
            }
        }
        // Küçük kareye geçildiyse önceki büyük ham tamponu tutma.
        if self.raw.capacity() > len.saturating_mul(2) {
            self.raw.shrink_to(len);
        }
        Ok(())
    }
}

fn lines(r: PixelRect, size: Size) -> impl Iterator<Item = std::ops::Range<usize>> {
    let row = size.width as usize * 4;
    (r.y..r.y + r.height).map(move |y| {
        let start = y as usize * row + r.x as usize * 4;
        start..start + r.width as usize * 4
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Size = Size {
        width: 640,
        height: 400,
    };

    /// Metne benzer, satır satır farklı içerik.
    fn page(first_line: usize) -> Vec<u8> {
        let mut px = vec![20u8; 640 * 400 * 4];
        for y in 0..400usize {
            let line = first_line + y / 16;
            for x in 0..600usize {
                let seed = (line * 7919 + x / 8 * 104_729 + (y % 16) * 31) ^ (line * x / 8);
                if seed.is_multiple_of(5) {
                    px[(y * 640 + x) * 4] = 220;
                }
            }
        }
        px
    }

    #[test]
    fn frames_round_trip_and_scrolling_is_cheap() {
        let (mut enc, mut dec) = (FrameEncoder::new().unwrap(), FrameDecoder::new().unwrap());
        let (mut sent, mut got) = (Vec::new(), Vec::new());
        let mut sizes = Vec::new();
        for (seq, line) in [0usize, 0, 3, 4].into_iter().enumerate() {
            let mut now = page(line);
            if seq == 1 {
                now[(100 * 640 + 50) * 4] = 99;
            }
            let rects = changed_rects(&sent, &now, SIZE);
            let packet = enc.encode(seq as u64, SIZE, &now, rects).unwrap();
            let mut wire = Vec::new();
            write_record(&mut wire, &Record::Frame(packet)).unwrap();
            sizes.push(wire.len());
            let Record::Frame(packet) = read_record(&mut wire.as_slice()).unwrap() else {
                panic!("kare bekleniyordu");
            };
            dec.decode(&packet, &mut got).unwrap();
            assert!(got == now, "kare {seq} farklı");
            sent = now;
        }
        assert!(sizes[1] < 200, "tek piksel: {sizes:?}");
        eprintln!("{sizes:?}");
        assert!(sizes[3] * 4 < sizes[0], "kaydırma: {sizes:?}");
    }

    #[test]
    fn changed_rects_are_tight() {
        let old = vec![0u8; SIZE.width as usize * SIZE.height as usize * 4];
        assert!(changed_rects(&old, &old, SIZE).is_empty());
        let mut new = old.clone();
        for (x, y) in [(10, 5), (30, 7), (639, 300)] {
            new[(y * 640 + x) * 4] = 1;
        }
        let r = |x, y, width, height| PixelRect {
            x,
            y,
            width,
            height,
        };
        assert_eq!(
            changed_rects(&old, &new, SIZE),
            [r(10, 5, 21, 3), r(639, 300, 1, 1)]
        );
    }

    #[test]
    fn hostile_records_are_rejected() {
        let mut enc = FrameEncoder::new().unwrap();
        let px = page(0);
        let good = enc
            .encode(1, SIZE, &px, changed_rects(&[], &px, SIZE))
            .unwrap();
        let mut out = Vec::new();
        let mut check = |f: FramePacket| {
            assert!(FrameDecoder::new().unwrap().decode(&f, &mut out).is_err());
        };
        let mut f = good.clone();
        f.rects[0].x = u32::MAX;
        check(f);
        let mut f = good.clone();
        f.rects = vec![f.rects[0]; 50];
        check(f);
        let mut f = good.clone();
        f.data.truncate(f.data.len() / 2);
        check(f);
        let mut f = good;
        f.size.width = 1 << 30;
        check(f);
        assert!(read_record(&mut [1u8, 255, 255, 255, 255].as_slice()).is_err());
        assert!(read_record(&mut [9u8, 0, 0, 0, 0].as_slice()).is_err());
        assert!(read_record(&mut [2u8, 1, 0, 0, 0, 7].as_slice()).is_err());
    }

    #[test]
    fn long_messages_are_compressed() {
        for bytes in [vec![1, 2, 3], b"xkb_keymap".repeat(6000)] {
            let mut wire = Vec::new();
            write_record(&mut wire, &Record::Message(bytes.clone())).unwrap();
            assert!(wire.len() < 2000);
            assert_eq!(
                read_record(&mut wire.as_slice()).unwrap(),
                Record::Message(bytes)
            );
        }
    }

    #[test]
    fn read_record_rejects_oversized_and_unknown_before_reading_body() {
        let cases: [(u8, usize); 5] = [
            (2, 100 << 20),
            (99, 100 << 20),
            (4, AUDIO_BYTES_PER_SEC / 4 + 1),
            (0, crate::wire::MAX_FRAME_BYTES + 1),
            (3, (8 << 20) + 1),
        ];
        for (kind, len) in cases {
            let mut head = [0u8; 5];
            head[0] = kind;
            head[1..].copy_from_slice(&u32::try_from(len).unwrap().to_le_bytes());
            let err = read_record(&mut head.as_slice()).unwrap_err();
            assert_eq!(
                err.kind(),
                io::ErrorKind::InvalidData,
                "kind={kind} len={len}"
            );
        }
    }

    #[test]
    fn decoder_shrinks_raw_buffer_when_frame_shrinks() {
        let (mut enc, mut dec) = (FrameEncoder::new().unwrap(), FrameDecoder::new().unwrap());
        let full = |s: Size| PixelRect {
            x: 0,
            y: 0,
            width: s.width,
            height: s.height,
        };
        let big_size = Size {
            width: 1280,
            height: 720,
        };
        let big_len = big_size.width as usize * big_size.height as usize * 4;
        let big_px = vec![1u8; big_len];
        let big_packet = enc
            .encode(0, big_size, &big_px, vec![full(big_size)])
            .unwrap();
        let mut got = Vec::new();
        dec.decode(&big_packet, &mut got).unwrap();
        let big_cap = dec.raw.capacity();
        assert!(big_cap >= big_len);

        let small_size = Size {
            width: 16,
            height: 16,
        };
        let small_len = small_size.width as usize * small_size.height as usize * 4;
        let small_px = vec![2u8; small_len];
        let small_packet = enc
            .encode(1, small_size, &small_px, vec![full(small_size)])
            .unwrap();
        dec.decode(&small_packet, &mut got).unwrap();
        assert_eq!(got, small_px);
        assert!(dec.raw.capacity() < big_cap);
        assert!(dec.raw.capacity() <= small_len * 2);
    }
}
