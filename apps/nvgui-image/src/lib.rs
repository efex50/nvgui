//! `nvgui-image`: `nvgui` için resim görüntüleyici canvas üreticisi.

pub mod cache;
pub mod decode;
pub mod keys;
pub mod protocol;
pub mod render;
pub mod view;
pub mod worker;

pub use cache::{CACHE_MAX_BYTES, FileStamp, ImageCache};
pub use decode::{
    ANIM_CACHE_BUDGET_BYTES, AnimFrame, DecodedAsset, ImageFormatKind, LoadedImage,
    MAX_DECODED_BYTES, MAX_FILE_BYTES, MAX_PIXELS, RasterImage, SvgDoc, detect_format,
    load_image_from_path,
};
pub use keys::{KeyAction, KeyTranslator};
pub use protocol::{
    InboundMsg, OutboundMsg, ProtocolError, ViewMode, decode_inbound, encode_outbound,
};
pub use render::{
    BG_COLOR, CHECKER_DARK, CHECKER_LIGHT, CHECKER_SIZE, Renderer, set_background, write_ppm,
};
pub use view::{ImageRect, ViewMetrics, ViewState};
pub use worker::{DecodeOutcome, DecodeWorker};
