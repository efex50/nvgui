//! Neovim msgpack-RPC istemcisi. Tokio yok: bir okuyucu, bir yazıcı std thread.
//!
//! Lua bildirimleri ve redraw AYNI sıralı kanaldan geçer. nvim, autocmd'den gelen
//! rpcnotify'ı ilgili `flush`'tan önce yollar; sıra bozulursa win->buf eşlemesi kayar.

use nvgui_core::ui::{LuaEvent, UiOp};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId(pub u32);

#[derive(Debug, Clone)]
pub enum Endpoint {
    /// `nvim --embed` alt süreci.
    Embed { program: String, args: Vec<String> },
    /// Var olan `--listen` soketi. Çıkışta bu nvim sonlandırılmaz.
    Socket(std::path::PathBuf),
}

#[derive(Debug)]
pub enum NvimEvent {
    Clipboard(crossbeam_channel::Sender<rmpv::Value>),
    Transfer(rmpv::Value),
    Redraw(Vec<UiOp>),
    Lua(LuaEvent),
    Reply(RequestId, Result<rmpv::Value, rmpv::Value>),
    Closed,
}

pub mod key;
pub mod lua;
pub mod redraw;
pub mod rpc;
mod transport;

pub use key::{MouseAction, MouseButton, nvim_key, nvim_mouse};
pub use lua::{parse_input_config, parse_lua_notification};
pub use redraw::{RedrawParser, parse_redraw};
pub use rpc::{NvimClient, NvimError};
