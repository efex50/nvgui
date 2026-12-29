//! Süreçler arası protokol. `SOCK_STREAM` Unix soketi: u32 LE uzunluk + msgpack gövde.
//! Bellek SCM_RIGHTS ile memfd olarak taşınır; yol adı veya pointer taşınmaz.
//! (SEQPACKET değil: 16 MiB'lik `Message` tek pakete sığmaz.)

pub mod canvas;
pub mod client;
pub mod panel;
pub mod present;
pub mod server;
pub mod shm;
pub mod stream;
pub mod transfer;
pub mod wire;

pub const PROTOCOL_VERSION: u32 = 1;
/// İşaretçi, tekerlek ve odak olaylarını da alan canvas üreticilerinin sürümü.
/// Sürüm 1 üreticileri aynen çalışır; sunucu ikisini de kabul eder.
pub const CANVAS_INPUT_VERSION: u32 = 2;
