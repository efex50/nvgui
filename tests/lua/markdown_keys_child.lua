-- test_markdown.lua'nın alt Neovim'i: gerçek yazılmış girdi (SafeState, on_key) için.
_G.notices = {}
vim.rpcnotify = function()
  return 1
end
vim.notify = function(msg)
  notices[#notices + 1] = tostring(msg)
end
vim.g.mapleader = "s"
_G.user = 0
vim.keymap.set("n", "<leader>f", function()
  -- LSP biçimlendirme gibi: komut satırı olmadan API ile düzenleme.
  vim.api.nvim_buf_set_lines(0, -1, -1, false, { "leader" })
  user = user + 1
end)
vim.keymap.set("n", "<ScrollWheelDown>", function()
  user = user + 100
end)
require("nvgui.markdown").setup({ cmd = "true", debounce_ms = 10 })
require("nvgui")._attach(42, {})
