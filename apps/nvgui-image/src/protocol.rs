//! Lua <-> `nvgui-image` msgpack harita protokolü.
//!
//! Gelen (Lua -> üretici):
//! - `{type = "open", path = <mutlak yol>, id = <artan tamsayı>}`
//! - `{type = "view", mode = "fit" | "actual"}`
//!
//! Giden (üretici -> Lua):
//! - `{type = "loaded", id, path, width, height, format, frames, ms}`
//! - `{type = "error", id, path, message}`
//! - `{type = "view", zoom, fit, scale}`

use rmpv::{Value, decode, encode};
use std::io::Cursor;
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("msgpack çözümleme hatası: {0}")]
    Decode(String),
    #[error("msgpack kodlama hatası: {0}")]
    Encode(String),
    #[error("mesaj msgpack map olmalı")]
    ExpectedMap,
    #[error("eksik veya geçersiz 'type' alanı")]
    InvalidType,
    #[error("bilinmeyen mesaj türü: {0}")]
    UnknownType(String),
    #[error("eksik veya geçersiz alan: {0}")]
    InvalidField(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Fit,
    Actual,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboundMsg {
    Open {
        path: String,
        id: u64,
    },
    Source {
        id: u64,
        path: String,
        offset: u64,
        text: String,
        last: bool,
    },
    Prefetch {
        id: u64,
        paths: [String; 2],
    },
    View {
        mode: ViewMode,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum OutboundMsg {
    Loaded {
        id: u64,
        path: String,
        width: u32,
        height: u32,
        format: String,
        frames: usize,
        ms: u64,
    },
    Error {
        id: u64,
        path: String,
        message: String,
    },
    View {
        zoom: f32,
        fit: bool,
        scale: f32,
    },
}

fn find_field<'a>(entries: &'a [(Value, Value)], name: &str) -> Option<&'a Value> {
    entries
        .iter()
        .find_map(|(k, v)| (k.as_str() == Some(name)).then_some(v))
}

fn req_str<'a>(
    entries: &'a [(Value, Value)],
    name: &'static str,
) -> Result<&'a str, ProtocolError> {
    find_field(entries, name)
        .and_then(Value::as_str)
        .ok_or(ProtocolError::InvalidField(name))
}

fn req_u64(entries: &[(Value, Value)], name: &'static str) -> Result<u64, ProtocolError> {
    find_field(entries, name)
        .and_then(Value::as_u64)
        .ok_or(ProtocolError::InvalidField(name))
}

fn finite_or(value: f32, fallback: f32) -> f64 {
    if value.is_finite() {
        f64::from(value)
    } else {
        f64::from(fallback)
    }
}

pub fn decode_inbound(bytes: &[u8]) -> Result<InboundMsg, ProtocolError> {
    let mut cursor = Cursor::new(bytes);
    let value =
        decode::read_value(&mut cursor).map_err(|e| ProtocolError::Decode(e.to_string()))?;
    let Some(entries) = value.as_map() else {
        return Err(ProtocolError::ExpectedMap);
    };
    let msg_type = find_field(entries, "type")
        .and_then(Value::as_str)
        .ok_or(ProtocolError::InvalidType)?;

    match msg_type {
        "open" => {
            let path = req_str(entries, "path")?.to_owned();
            let id = req_u64(entries, "id")?;
            Ok(InboundMsg::Open { path, id })
        }
        "prefetch" => Ok(InboundMsg::Prefetch {
            id: req_u64(entries, "id")?,
            paths: [
                req_str(entries, "prev")?.into(),
                req_str(entries, "next")?.into(),
            ],
        }),
        "source" => Ok(InboundMsg::Source {
            id: req_u64(entries, "id")?,
            path: req_str(entries, "path")?.into(),
            offset: req_u64(entries, "offset")?,
            text: req_str(entries, "text")?.into(),
            last: find_field(entries, "final")
                .and_then(Value::as_bool)
                .ok_or(ProtocolError::InvalidField("final"))?,
        }),
        "view" => {
            let mode = match req_str(entries, "mode")? {
                "fit" => ViewMode::Fit,
                "actual" => ViewMode::Actual,
                _ => return Err(ProtocolError::InvalidField("mode")),
            };
            Ok(InboundMsg::View { mode })
        }
        other => Err(ProtocolError::UnknownType(other.to_owned())),
    }
}

pub fn encode_outbound(msg: &OutboundMsg) -> Result<Vec<u8>, ProtocolError> {
    let value = match msg {
        OutboundMsg::Loaded {
            id,
            path,
            width,
            height,
            format,
            frames,
            ms,
        } => Value::Map(vec![
            (Value::from("type"), Value::from("loaded")),
            (Value::from("id"), Value::from(*id)),
            (Value::from("path"), Value::from(path.as_str())),
            (Value::from("width"), Value::from(*width)),
            (Value::from("height"), Value::from(*height)),
            (Value::from("format"), Value::from(format.as_str())),
            (Value::from("frames"), Value::from(*frames as u64)),
            (Value::from("ms"), Value::from(*ms)),
        ]),
        OutboundMsg::Error { id, path, message } => Value::Map(vec![
            (Value::from("type"), Value::from("error")),
            (Value::from("id"), Value::from(*id)),
            (Value::from("path"), Value::from(path.as_str())),
            (Value::from("message"), Value::from(message.as_str())),
        ]),
        OutboundMsg::View { zoom, fit, scale } => Value::Map(vec![
            (Value::from("type"), Value::from("view")),
            (Value::from("zoom"), Value::F64(finite_or(*zoom, 1.0))),
            (Value::from("fit"), Value::Boolean(*fit)),
            (Value::from("scale"), Value::F64(finite_or(*scale, 1.0))),
        ]),
    };

    let mut out = Vec::new();
    encode::write_value(&mut out, &value).map_err(|e| ProtocolError::Encode(e.to_string()))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_map(entries: Vec<(&str, Value)>) -> Vec<u8> {
        let map = Value::Map(
            entries
                .into_iter()
                .map(|(k, v)| (Value::from(k), v))
                .collect(),
        );
        let mut out = Vec::new();
        encode::write_value(&mut out, &map).unwrap();
        out
    }

    #[test]
    fn decode_open_and_view_messages() {
        let raw_open = encode_map(vec![
            ("type", Value::from("open")),
            ("path", Value::from("/tmp/ornek.png")),
            ("id", Value::from(42u64)),
        ]);
        assert_eq!(
            decode_inbound(&raw_open).unwrap(),
            InboundMsg::Open {
                path: "/tmp/ornek.png".into(),
                id: 42,
            }
        );

        let raw_fit = encode_map(vec![
            ("type", Value::from("view")),
            ("mode", Value::from("fit")),
        ]);
        assert_eq!(
            decode_inbound(&raw_fit).unwrap(),
            InboundMsg::View {
                mode: ViewMode::Fit
            }
        );

        let raw_actual = encode_map(vec![
            ("type", Value::from("view")),
            ("mode", Value::from("actual")),
        ]);
        assert_eq!(
            decode_inbound(&raw_actual).unwrap(),
            InboundMsg::View {
                mode: ViewMode::Actual
            }
        );
    }

    #[test]
    fn decode_rejects_invalid_inputs() {
        assert!(decode_inbound(&[]).is_err());
        assert!(matches!(
            decode_inbound(&[0x81, 0xa4]),
            Err(ProtocolError::Decode(_))
        ));
        assert!(decode_inbound(&[0xc1]).is_err());
        let mut arr = Vec::new();
        encode::write_value(&mut arr, &Value::Array(vec![Value::from(1)])).unwrap();
        assert_eq!(decode_inbound(&arr), Err(ProtocolError::ExpectedMap));

        let bad_mode = encode_map(vec![
            ("type", Value::from("view")),
            ("mode", Value::from("stretch")),
        ]);
        assert_eq!(
            decode_inbound(&bad_mode),
            Err(ProtocolError::InvalidField("mode"))
        );

        let neg_id = encode_map(vec![
            ("type", Value::from("open")),
            ("path", Value::from("/a")),
            ("id", Value::from(-1i64)),
        ]);
        assert_eq!(
            decode_inbound(&neg_id),
            Err(ProtocolError::InvalidField("id"))
        );

        let unknown = encode_map(vec![("type", Value::from("zoom"))]);
        assert_eq!(
            decode_inbound(&unknown),
            Err(ProtocolError::UnknownType("zoom".into()))
        );
    }

    #[test]
    fn encode_outbound_roundtrip_fields() {
        let msgs = [
            OutboundMsg::Loaded {
                id: 7,
                path: "/tmp/a.png".into(),
                width: 64,
                height: 32,
                format: "png".into(),
                frames: 1,
                ms: 12,
            },
            OutboundMsg::Error {
                id: 8,
                path: "/tmp/b.png".into(),
                message: "dosya bozuk".into(),
            },
            OutboundMsg::View {
                zoom: 2.0,
                fit: false,
                scale: 1.0,
            },
        ];

        for msg in msgs {
            let bytes = encode_outbound(&msg).unwrap();
            let val = decode::read_value(&mut Cursor::new(&bytes)).unwrap();
            let map = val.as_map().unwrap();
            match msg {
                OutboundMsg::Loaded {
                    id, width, frames, ..
                } => {
                    assert_eq!(
                        find_field(map, "type").and_then(Value::as_str),
                        Some("loaded")
                    );
                    assert_eq!(find_field(map, "id").and_then(Value::as_u64), Some(id));
                    assert_eq!(
                        find_field(map, "width").and_then(Value::as_u64),
                        Some(u64::from(width))
                    );
                    assert_eq!(
                        find_field(map, "frames").and_then(Value::as_u64),
                        Some(frames as u64)
                    );
                    assert_eq!(
                        find_field(map, "format").and_then(Value::as_str),
                        Some("png")
                    );
                }
                OutboundMsg::Error { id, .. } => {
                    assert_eq!(
                        find_field(map, "type").and_then(Value::as_str),
                        Some("error")
                    );
                    assert_eq!(find_field(map, "id").and_then(Value::as_u64), Some(id));
                    assert_eq!(
                        find_field(map, "message").and_then(Value::as_str),
                        Some("dosya bozuk")
                    );
                }
                OutboundMsg::View { fit, .. } => {
                    assert_eq!(
                        find_field(map, "type").and_then(Value::as_str),
                        Some("view")
                    );
                    assert_eq!(find_field(map, "fit").and_then(Value::as_bool), Some(fit));
                    assert_eq!(find_field(map, "zoom").and_then(Value::as_f64), Some(2.0));
                    assert_eq!(find_field(map, "scale").and_then(Value::as_f64), Some(1.0));
                }
            }
        }
    }
}
