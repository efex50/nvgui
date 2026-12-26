//! Süreçler arası protokol. `SOCK_STREAM` Unix soketi: u32 LE uzunluk + msgpack gövde.
//! Bellek SCM_RIGHTS ile memfd olarak taşınır; yol adı veya pointer taşınmaz.
//! (SEQPACKET değil: 16 MiB'lik `Message` tek pakete sığmaz.)

pub mod canvas;
pub mod present;

pub const PROTOCOL_VERSION: u32 = 1;
