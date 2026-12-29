use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

const LIMIT: usize = 256 * 1024;
const MAX_ID: u64 = (1 << 53) - 1;
pub const MAX_TIME: f64 = 1e9;

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Request {
    v: u8,
    pub id: u64,
    pub seq: u64,
    pub cmd: Command,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Open {
        path: String,
        pos: f64,
        speed: f64,
        gain: f64,
        pause: bool,
    },
    Seek {
        pos: f64,
        relative: bool,
    },
    Pause(bool),
    Speed(f64),
    Gain(f64),
    Audio(u16),
    Subtitle(u16),
    Step(i8),
}

pub fn remote(path: &str) -> bool {
    path.starts_with("http://") || path.starts_with("https://")
}

pub fn decode(bytes: &[u8]) -> Result<Request> {
    ensure!(bytes.len() <= LIMIT, "ileti çok uzun");
    let r: Request = serde_json::from_slice(bytes)?;
    ensure!(
        r.v == 1 && (1..=MAX_ID).contains(&r.id) && (1..=MAX_ID).contains(&r.seq),
        "sürüm veya sıra geçersiz"
    );
    use Command::*;
    let valid = match &r.cmd {
        Open {
            path,
            pos,
            speed,
            gain,
            ..
        } => {
            (path.starts_with('/') || remote(path))
                && path.len() <= 16384
                && !path.contains(['\0', '\r', '\n'])
                && (0.0..=MAX_TIME).contains(pos)
                && (0.25..=4.).contains(speed)
                && (0.0..=130.).contains(gain)
        }
        Seek { pos, relative } => pos.abs() <= MAX_TIME && (*relative || *pos >= 0.),
        Speed(s) => (0.25..=4.).contains(s),
        Gain(g) => (0.0..=130.).contains(g),
        Audio(n) | Subtitle(n) => *n <= 128,
        Step(n) => matches!(n, -1 | 1),
        Pause(_) => true,
    };
    ensure!(valid, "geçersiz video komutu");
    Ok(r)
}

pub fn encode(id: u64, seq: u64, kind: &str, value: Value) -> Result<Vec<u8>> {
    let raw = serde_json::to_vec(&json!({"v":1,"id":id,"seq":seq,"kind":kind,"value":value}))?;
    ensure!(raw.len() <= LIMIT, "yanıt çok uzun");
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_messages() {
        for cmd in [
            json!({"speed":0.25}),
            json!({"step":-1}),
            json!({"pause":true}),
            json!({"open":{"path":"https://örnek/a","pos":0,"speed":1,"gain":0,"pause":false}}),
        ] {
            assert!(
                decode(
                    json!({"v":1,"id":8,"seq":1,"cmd":cmd})
                        .to_string()
                        .as_bytes()
                )
                .is_ok()
            );
        }
        for cmd in [
            json!({"speed":0.1}),
            json!({"gain":131}),
            json!({"step":0}),
            json!({"pause":1}),
            json!({"bilinmeyen":0}),
            json!({"seek":{"pos":1,"relative":true,"extra":1}}),
            json!({"open":{"path":"file:///a","pos":0,"speed":1,"gain":0,"pause":false}}),
        ] {
            assert!(
                decode(
                    json!({"v":1,"id":1,"seq":1,"cmd":cmd})
                        .to_string()
                        .as_bytes()
                )
                .is_err()
            );
        }
        for bad in [
            b"".as_slice(),
            b"\xff",
            br#"{"v":2,"id":1,"seq":1,"cmd":{"step":1}}"#,
            br#"{"v":1,"id":1,"seq":1,"cmd":{"step":1},"x":4}"#,
            &[0; LIMIT + 1],
        ] {
            assert!(decode(bad).is_err());
        }
        assert!(encode(1, 1, "info", Value::String("x".repeat(LIMIT))).is_err());
    }
}
