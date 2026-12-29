//! Lua <-> `nvgui-typst` msgpack harita protokolü.
//!
//! Gelen (Lua -> üretici):
//! - `{type = "source", path = <mutlak>, text = <utf8>}`
//! - `{type = "cursor", path = <mutlak>, byte = <u64>}`
//!
//! Giden (üretici -> Lua):
//! - `{type = "diagnostics", items = [{path, line, col, end_line, end_col, severity, message}]}`
//! - `{type = "jump", path, line, col}`
//! - `{type = "status", pages, ms}`
//! - `{type = "scroll", y}`
//! - `{type = "pan", dx, dy}`: göreli kaydırma
//! - `{type = "zoom", factor}`: göreli yakınlaştırma; 0 sıfırlar
//! - `{type = "view", first, last}`: ekrandaki Markdown satır aralığı
//!
//! Tüm satır ve sütun değerleri 0 tabanlıdır; `col` bayt cinsindendir.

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboundMsg {
    Source { path: String, text: String },
    Cursor { path: String, byte: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagSeverity {
    Error,
    Warning,
}

impl DiagSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticItem {
    pub path: String,
    pub line: usize,
    pub col: usize,
    pub end_line: usize,
    pub end_col: usize,
    pub severity: DiagSeverity,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum OutboundMsg {
    Diagnostics {
        items: Vec<DiagnosticItem>,
    },
    Jump {
        path: String,
        line: usize,
        col: usize,
    },
    Status {
        pages: usize,
        ms: u64,
    },
    Scroll {
        y: f32,
    },
    Pan {
        dx: f32,
        dy: f32,
    },
    Zoom {
        factor: f32,
    },
    View {
        first: usize,
        last: usize,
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

fn req_usize(entries: &[(Value, Value)], name: &'static str) -> Result<usize, ProtocolError> {
    let raw = find_field(entries, name)
        .and_then(Value::as_u64)
        .ok_or(ProtocolError::InvalidField(name))?;
    usize::try_from(raw).map_err(|_| ProtocolError::InvalidField(name))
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
        "source" => {
            let path = req_str(entries, "path")?.to_owned();
            let text = req_str(entries, "text")?.to_owned();
            Ok(InboundMsg::Source { path, text })
        }
        "cursor" => {
            let path = req_str(entries, "path")?.to_owned();
            let byte = req_usize(entries, "byte")?;
            Ok(InboundMsg::Cursor { path, byte })
        }
        other => Err(ProtocolError::UnknownType(other.to_owned())),
    }
}

pub fn encode_outbound(msg: &OutboundMsg) -> Result<Vec<u8>, ProtocolError> {
    let value = match msg {
        OutboundMsg::Diagnostics { items } => {
            let encoded_items = items
                .iter()
                .map(|item| {
                    Value::Map(vec![
                        (Value::from("path"), Value::from(item.path.as_str())),
                        (Value::from("line"), Value::from(item.line as u64)),
                        (Value::from("col"), Value::from(item.col as u64)),
                        (Value::from("end_line"), Value::from(item.end_line as u64)),
                        (Value::from("end_col"), Value::from(item.end_col as u64)),
                        (Value::from("severity"), Value::from(item.severity.as_str())),
                        (Value::from("message"), Value::from(item.message.as_str())),
                    ])
                })
                .collect();
            Value::Map(vec![
                (Value::from("type"), Value::from("diagnostics")),
                (Value::from("items"), Value::Array(encoded_items)),
            ])
        }
        OutboundMsg::Jump { path, line, col } => Value::Map(vec![
            (Value::from("type"), Value::from("jump")),
            (Value::from("path"), Value::from(path.as_str())),
            (Value::from("line"), Value::from(*line as u64)),
            (Value::from("col"), Value::from(*col as u64)),
        ]),
        OutboundMsg::Status { pages, ms } => Value::Map(vec![
            (Value::from("type"), Value::from("status")),
            (Value::from("pages"), Value::from(*pages as u64)),
            (Value::from("ms"), Value::from(*ms)),
        ]),
        OutboundMsg::Scroll { y } => {
            let clean_y = if y.is_finite() { *y } else { 0.0 };
            Value::Map(vec![
                (Value::from("type"), Value::from("scroll")),
                (Value::from("y"), Value::F64(f64::from(clean_y))),
            ])
        }
        OutboundMsg::Pan { dx, dy } => Value::Map(vec![
            (Value::from("type"), Value::from("pan")),
            (Value::from("dx"), Value::F64(f64::from(*dx))),
            (Value::from("dy"), Value::F64(f64::from(*dy))),
        ]),
        OutboundMsg::View { first, last } => Value::Map(vec![
            (Value::from("type"), Value::from("view")),
            (Value::from("first"), Value::from(*first as u64)),
            (Value::from("last"), Value::from(*last as u64)),
        ]),
        OutboundMsg::Zoom { factor } => Value::Map(vec![
            (Value::from("type"), Value::from("zoom")),
            (Value::from("factor"), Value::F64(f64::from(*factor))),
        ]),
    };

    let mut out = Vec::new();
    encode::write_value(&mut out, &value).map_err(|e| ProtocolError::Encode(e.to_string()))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_val(v: Value) -> Vec<u8> {
        let mut buf = Vec::new();
        encode::write_value(&mut buf, &v).expect("encode");
        buf
    }

    #[test]
    fn roundtrip_inbound_messages() {
        let src = encode_val(Value::Map(vec![
            (Value::from("type"), Value::from("source")),
            (Value::from("path"), Value::from("/tmp/doc.typ")),
            (Value::from("text"), Value::from("Merhaba şğüöçİı")),
        ]));
        assert_eq!(
            decode_inbound(&src),
            Ok(InboundMsg::Source {
                path: "/tmp/doc.typ".into(),
                text: "Merhaba şğüöçİı".into(),
            })
        );

        let cur = encode_val(Value::Map(vec![
            (Value::from("type"), Value::from("cursor")),
            (Value::from("path"), Value::from("/tmp/doc.typ")),
            (Value::from("byte"), Value::from(42u64)),
        ]));
        assert_eq!(
            decode_inbound(&cur),
            Ok(InboundMsg::Cursor {
                path: "/tmp/doc.typ".into(),
                byte: 42,
            })
        );
    }

    #[test]
    fn invalid_inbound_never_panics() {
        assert!(decode_inbound(&[]).is_err());
        assert!(decode_inbound(&[0xff, 0x01]).is_err());
        assert!(decode_inbound(&encode_val(Value::from("not a map"))).is_err());
        let unknown = encode_val(Value::Map(vec![(
            Value::from("type"),
            Value::from("bogus"),
        )]));
        assert!(matches!(
            decode_inbound(&unknown),
            Err(ProtocolError::UnknownType(_))
        ));
        let neg_byte = encode_val(Value::Map(vec![
            (Value::from("type"), Value::from("cursor")),
            (Value::from("path"), Value::from("/tmp/a.typ")),
            (Value::from("byte"), Value::from(-1i64)),
        ]));
        assert!(matches!(
            decode_inbound(&neg_byte),
            Err(ProtocolError::InvalidField("byte"))
        ));
    }

    #[test]
    fn encode_outbound_shapes() {
        let msgs = [
            OutboundMsg::Diagnostics {
                items: vec![DiagnosticItem {
                    path: "/tmp/a.typ".into(),
                    line: 2,
                    col: 5,
                    end_line: 2,
                    end_col: 9,
                    severity: DiagSeverity::Error,
                    message: "hata".into(),
                }],
            },
            OutboundMsg::Jump {
                path: "/tmp/a.typ".into(),
                line: 4,
                col: 7,
            },
            OutboundMsg::Status { pages: 3, ms: 12 },
            OutboundMsg::Scroll { y: 128.5 },
        ];
        for msg in msgs {
            let bytes = encode_outbound(&msg).expect("encode");
            let val = decode::read_value(&mut Cursor::new(&bytes)).expect("decode");
            assert!(val.as_map().is_some());
        }
    }
}
