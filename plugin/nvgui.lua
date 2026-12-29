if vim.g.loaded_nvgui then
  return
end
vim.g.loaded_nvgui = true

require("nvgui")

-- Defterler açılışta da hücreli metne çevrilsin; modül ilk kullanımda yüklenir.
local ipynb = vim.api.nvim_create_augroup("nvgui_ipynb", { clear = true })
vim.api.nvim_create_autocmd("BufReadCmd", {
  group = ipynb,
  pattern = "*.ipynb",
  callback = function(ev)
    require("nvgui.jupyter").read(ev)
  end,
})
vim.api.nvim_create_autocmd("BufWriteCmd", {
  group = ipynb,
  pattern = "*.ipynb",
  callback = function(ev)
    require("nvgui.jupyter").write(ev)
  end,
})
