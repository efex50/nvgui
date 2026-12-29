//! Lua <-> `nvgui-pdf` msgpack harita protokolü (dondurulmuş E3 sözleşmesi).
//!
//! Sayfa numaraları 1 tabanlıdır. `outline` içindeki `level` 0 tabanlıdır.
//! `matches.current` 1 tabanlıdır (0 = yok).
//! `page.scale`: gerçek ölçek (`1.0 = 96 dpi`).

use nvgui_ipc::canvas::MAX_MESSAGE_BYTES;
use rmpv::{Value, decode, encode};
use std::io::Cursor;
use thiserror::Error;

/// IPC mesaj sınırından güvenlik payı.
const MSG_SAFE_LIMIT: usize = MAX_MESSAGE_BYTES - 4096;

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

#[derive(Debug, Clone, PartialEq)]
pub enum InboundMsg {
    Tool(Value),
    Open {
        id: u64,
        path: String,
        password: Option<String>,
    },
    Goto {
        page: usize,
        frac: Option<f32>,
    },
    Search {
        id: u64,
        query: String,
    },
    SearchStep {
        dir: i32,
    },
    Outline,
    Text {
        page: usize,
    },
    Links {
        page: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Password,
    Open,
}

impl ErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Open => "open",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineItem {
    pub title: String,
    pub level: u32,
    pub page: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkItem {
    Internal { label: String, page: usize },
    External { label: String, url: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum OutboundMsg {
    Tool(Value),
    Loaded {
        id: u64,
        path: String,
        pages: usize,
        title: String,
        fingerprint: String,
        ms: u64,
    },
    Error {
        id: u64,
        path: String,
        kind: ErrorKind,
        message: String,
    },
    Page {
        page: usize,
        frac: f32,
        scale: f32,
    },
    Matches {
        id: u64,
        query: String,
        count: usize,
        current: usize,
        done: bool,
    },
    Outline {
        items: Vec<OutlineItem>,
    },
    Text {
        page: usize,
        text: String,
    },
    Links {
        page: usize,
        items: Vec<LinkItem>,
    },
    OpenUrl {
        url: String,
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

fn opt_str<'a>(
    entries: &'a [(Value, Value)],
    name: &'static str,
) -> Result<Option<&'a str>, ProtocolError> {
    match find_field(entries, name) {
        None | Some(Value::Nil) => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or(ProtocolError::InvalidField(name)),
    }
}

fn req_u64(entries: &[(Value, Value)], name: &'static str) -> Result<u64, ProtocolError> {
    find_field(entries, name)
        .and_then(Value::as_u64)
        .ok_or(ProtocolError::InvalidField(name))
}

fn req_page(entries: &[(Value, Value)], name: &'static str) -> Result<usize, ProtocolError> {
    let raw = req_u64(entries, name)?;
    let page = usize::try_from(raw).map_err(|_| ProtocolError::InvalidField(name))?;
    if page == 0 {
        return Err(ProtocolError::InvalidField(name));
    }
    Ok(page)
}

fn opt_f32(entries: &[(Value, Value)], name: &'static str) -> Result<Option<f32>, ProtocolError> {
    match find_field(entries, name) {
        None | Some(Value::Nil) => Ok(None),
        Some(v) => {
            let f = v.as_f64().ok_or(ProtocolError::InvalidField(name))?;
            if !f.is_finite() {
                return Err(ProtocolError::InvalidField(name));
            }
            Ok(Some(f as f32))
        }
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
        "pointer" | "forward" | "tool" | "notes" | "citation" => Ok(InboundMsg::Tool(value)),
        "open" => {
            let id = req_u64(entries, "id")?;
            let path = req_str(entries, "path")?.to_owned();
            let password = opt_str(entries, "password")?.map(str::to_owned);
            Ok(InboundMsg::Open { id, path, password })
        }
        "goto" => {
            let page = req_page(entries, "page")?;
            let frac = opt_f32(entries, "frac")?.map(|f| f.clamp(0.0, 1.0));
            Ok(InboundMsg::Goto { page, frac })
        }
        "search" => {
            let id = req_u64(entries, "id")?;
            let query = req_str(entries, "query")?.to_owned();
            Ok(InboundMsg::Search { id, query })
        }
        "search_step" => {
            let dir = find_field(entries, "dir")
                .and_then(Value::as_i64)
                .ok_or(ProtocolError::InvalidField("dir"))?;
            if dir != 1 && dir != -1 {
                return Err(ProtocolError::InvalidField("dir"));
            }
            Ok(InboundMsg::SearchStep { dir: dir as i32 })
        }
        "outline" => Ok(InboundMsg::Outline),
        "text" => {
            let page = req_page(entries, "page")?;
            Ok(InboundMsg::Text { page })
        }
        "links" => {
            let page = req_page(entries, "page")?;
            Ok(InboundMsg::Links { page })
        }
        other => Err(ProtocolError::UnknownType(other.to_owned())),
    }
}

fn clean_f64(v: f32) -> f64 {
    if v.is_finite() { f64::from(v) } else { 0.0 }
}

fn encode_value(value: &Value) -> Result<Vec<u8>, ProtocolError> {
    let mut out = Vec::new();
    encode::write_value(&mut out, value).map_err(|e| ProtocolError::Encode(e.to_string()))?;
    Ok(out)
}

fn encode_outline_value(items: &[OutlineItem]) -> Value {
    let encoded = items
        .iter()
        .map(|it| {
            Value::Map(vec![
                (Value::from("title"), Value::from(it.title.as_str())),
                (Value::from("level"), Value::from(u64::from(it.level))),
                (Value::from("page"), Value::from(it.page as u64)),
            ])
        })
        .collect();
    Value::Map(vec![
        (Value::from("type"), Value::from("outline")),
        (Value::from("items"), Value::Array(encoded)),
    ])
}

fn encode_links_value(page: usize, items: &[LinkItem]) -> Value {
    let encoded = items
        .iter()
        .map(|it| match it {
            LinkItem::Internal { label, page } => Value::Map(vec![
                (Value::from("label"), Value::from(label.as_str())),
                (Value::from("page"), Value::from(*page as u64)),
            ]),
            LinkItem::External { label, url } => Value::Map(vec![
                (Value::from("label"), Value::from(label.as_str())),
                (Value::from("url"), Value::from(url.as_str())),
            ]),
        })
        .collect();
    Value::Map(vec![
        (Value::from("type"), Value::from("links")),
        (Value::from("page"), Value::from(page as u64)),
        (Value::from("items"), Value::Array(encoded)),
    ])
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn encode_truncated_text(
    page: usize,
    text: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, ProtocolError> {
    let mut slice = truncate_utf8(text, text.len().min(max_bytes));
    loop {
        let val = Value::Map(vec![
            (Value::from("type"), Value::from("text")),
            (Value::from("page"), Value::from(page as u64)),
            (Value::from("text"), Value::from(slice)),
        ]);
        let bytes = encode_value(&val)?;
        if bytes.len() <= max_bytes || slice.is_empty() {
            return Ok(bytes);
        }
        let excess = bytes.len().saturating_sub(max_bytes);
        let new_len = slice.len().saturating_sub(excess.max(1));
        slice = truncate_utf8(slice, new_len);
    }
}

pub fn encode_outbound(msg: &OutboundMsg) -> Result<Vec<u8>, ProtocolError> {
    encode_outbound_with_limit(msg, MSG_SAFE_LIMIT)
}

/// IPC mesaj sınırını aşan `text`/`outline`/`links` gövdelerini UTF-8 / öğe sınırında kırpar.
pub fn encode_outbound_with_limit(
    msg: &OutboundMsg,
    max_bytes: usize,
) -> Result<Vec<u8>, ProtocolError> {
    match msg {
        OutboundMsg::Tool(v) => encode_value(v),
        OutboundMsg::Loaded {
            fingerprint,
            id,
            path,
            pages,
            title,
            ms,
        } => encode_value(&Value::Map(vec![
            (Value::from("type"), Value::from("loaded")),
            ("fingerprint".into(), fingerprint.as_str().into()),
            (Value::from("id"), Value::from(*id)),
            (Value::from("path"), Value::from(path.as_str())),
            (Value::from("pages"), Value::from(*pages as u64)),
            (
                Value::from("title"),
                Value::from(truncate_utf8(title, 4096)),
            ),
            (Value::from("ms"), Value::from(*ms)),
        ])),
        OutboundMsg::Error {
            id,
            path,
            kind,
            message,
        } => encode_value(&Value::Map(vec![
            (Value::from("type"), Value::from("error")),
            (Value::from("id"), Value::from(*id)),
            (Value::from("path"), Value::from(path.as_str())),
            (Value::from("kind"), Value::from(kind.as_str())),
            (
                Value::from("message"),
                Value::from(truncate_utf8(message, 4096)),
            ),
        ])),
        OutboundMsg::Page { page, frac, scale } => encode_value(&Value::Map(vec![
            (Value::from("type"), Value::from("page")),
            (Value::from("page"), Value::from(*page as u64)),
            (Value::from("frac"), Value::F64(clean_f64(*frac))),
            (Value::from("scale"), Value::F64(clean_f64(*scale))),
        ])),
        OutboundMsg::Matches {
            id,
            query,
            count,
            current,
            done,
        } => encode_value(&Value::Map(vec![
            (Value::from("type"), Value::from("matches")),
            (Value::from("id"), Value::from(*id)),
            (
                Value::from("query"),
                Value::from(truncate_utf8(query, 4096)),
            ),
            (Value::from("count"), Value::from(*count as u64)),
            (Value::from("current"), Value::from(*current as u64)),
            (Value::from("done"), Value::Boolean(*done)),
        ])),
        OutboundMsg::Outline { items } => {
            let mut end = items.len();
            loop {
                let bytes = encode_value(&encode_outline_value(&items[..end]))?;
                if bytes.len() <= max_bytes || end == 0 {
                    return Ok(bytes);
                }
                end = end * 3 / 4;
            }
        }
        OutboundMsg::Text { page, text } => encode_truncated_text(*page, text, max_bytes),
        OutboundMsg::Links { page, items } => {
            let mut end = items.len();
            loop {
                let bytes = encode_value(&encode_links_value(*page, &items[..end]))?;
                if bytes.len() <= max_bytes || end == 0 {
                    return Ok(bytes);
                }
                end = end * 3 / 4;
            }
        }
        OutboundMsg::OpenUrl { url } => encode_value(&Value::Map(vec![
            (Value::from("type"), Value::from("open_url")),
            (Value::from("url"), Value::from(truncate_utf8(url, 8192))),
        ])),
        OutboundMsg::Scroll { y } => encode_value(&Value::Map(vec![
            (Value::from("type"), Value::from("scroll")),
            (Value::from("y"), Value::F64(clean_f64(*y))),
        ])),
        OutboundMsg::Pan { dx, dy } => encode_value(&Value::Map(vec![
            (Value::from("type"), Value::from("pan")),
            (Value::from("dx"), Value::F64(clean_f64(*dx))),
            (Value::from("dy"), Value::F64(clean_f64(*dy))),
        ])),
        OutboundMsg::Zoom { factor } => encode_value(&Value::Map(vec![
            (Value::from("type"), Value::from("zoom")),
            (Value::from("factor"), Value::F64(clean_f64(*factor))),
        ])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(v: Value) -> Vec<u8> {
        encode_value(&v).expect("encode")
    }

    #[test]
    fn roundtrip_inbound_messages() {
        let open = enc(Value::Map(vec![
            (Value::from("type"), Value::from("open")),
            (Value::from("id"), Value::from(7u64)),
            (Value::from("path"), Value::from("/tmp/a.pdf")),
            (Value::from("password"), Value::from("gizli")),
        ]));
        assert_eq!(
            decode_inbound(&open),
            Ok(InboundMsg::Open {
                id: 7,
                path: "/tmp/a.pdf".into(),
                password: Some("gizli".into()),
            })
        );

        let goto = enc(Value::Map(vec![
            (Value::from("type"), Value::from("goto")),
            (Value::from("page"), Value::from(3u64)),
            (Value::from("frac"), Value::from(1u64)),
        ]));
        assert_eq!(
            decode_inbound(&goto),
            Ok(InboundMsg::Goto {
                page: 3,
                frac: Some(1.0),
            })
        );

        let step = enc(Value::Map(vec![
            (Value::from("type"), Value::from("search_step")),
            (Value::from("dir"), Value::from(-1i64)),
        ]));
        assert_eq!(
            decode_inbound(&step),
            Ok(InboundMsg::SearchStep { dir: -1 })
        );

        let outline = enc(Value::Map(vec![(
            Value::from("type"),
            Value::from("outline"),
        )]));
        assert_eq!(decode_inbound(&outline), Ok(InboundMsg::Outline));

        let text = enc(Value::Map(vec![
            (Value::from("type"), Value::from("text")),
            (Value::from("page"), Value::from(2u64)),
        ]));
        assert_eq!(decode_inbound(&text), Ok(InboundMsg::Text { page: 2 }));

        let links = enc(Value::Map(vec![
            (Value::from("type"), Value::from("links")),
            (Value::from("page"), Value::from(1u64)),
        ]));
        assert_eq!(decode_inbound(&links), Ok(InboundMsg::Links { page: 1 }));
    }

    #[test]
    fn invalid_inbound_never_panics() {
        assert!(decode_inbound(&[]).is_err());
        assert!(decode_inbound(&[0xff, 0x01]).is_err());
        assert!(decode_inbound(&enc(Value::from("nope"))).is_err());
        let zero_page = enc(Value::Map(vec![
            (Value::from("type"), Value::from("goto")),
            (Value::from("page"), Value::from(0u64)),
        ]));
        assert!(decode_inbound(&zero_page).is_err());
        let bad_dir = enc(Value::Map(vec![
            (Value::from("type"), Value::from("search_step")),
            (Value::from("dir"), Value::from(2i64)),
        ]));
        assert!(decode_inbound(&bad_dir).is_err());
    }

    #[test]
    fn truncates_oversized_text_and_outline_cleanly() {
        let big_text = "ğüşiöçİı".repeat(500);
        let bytes = encode_outbound_with_limit(
            &OutboundMsg::Text {
                page: 1,
                text: big_text,
            },
            256,
        )
        .expect("truncate text");
        assert!(bytes.len() <= 256);
        let decoded = decode::read_value(&mut Cursor::new(&bytes)).expect("valid msgpack");
        assert!(decoded.as_map().is_some());

        let items: Vec<OutlineItem> = (0..100)
            .map(|i| OutlineItem {
                title: format!("Bölüm {i}"),
                level: 0,
                page: i + 1,
            })
            .collect();
        let bytes = encode_outbound_with_limit(&OutboundMsg::Outline { items }, 256)
            .expect("truncate outline");
        assert!(bytes.len() <= 256);
        let decoded = decode::read_value(&mut Cursor::new(&bytes)).expect("valid msgpack");
        assert!(decoded.as_map().is_some());
    }
}
