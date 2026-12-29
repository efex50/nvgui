//! Veri aygıtının kontrol iletileri. İçerik yalnızca istek üzerine borudan geçer.
use crate::geometry::Point;
use std::{os::fd::OwnedFd, sync::Arc};

pub const LIMIT: usize = 64 * 1024 * 1024;
pub const TEXT: [&str; 5] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
    "TEXT",
];
pub const URI: &str = "text/uri-list";
pub const PNG: &str = "image/png";

pub fn supported(mime: &str) -> bool {
    TEXT.contains(&mime) || matches!(mime, URI | PNG)
}

#[derive(Debug, Clone, PartialEq)]
pub enum Data {
    Offer(u64, Vec<String>),
    Read(u64, String, Pipe),
    Drag(u64, Point),
    Accept(u64, bool),
    Leave,
    Drop(Pipe),
    RemoteDrop,
}

#[derive(Debug, Clone, Default)]
pub struct Pipe(pub Option<Arc<OwnedFd>>);
impl From<OwnedFd> for Pipe {
    fn from(fd: OwnedFd) -> Self {
        Self(Some(Arc::new(fd)))
    }
}
impl PartialEq for Pipe {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}
impl Data {
    pub fn pipe(&self) -> Option<&Pipe> {
        match self {
            Self::Read(_, _, p) | Self::Drop(p) => Some(p),
            _ => None,
        }
    }
}
