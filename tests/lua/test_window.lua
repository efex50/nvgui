-- Bölme büyütme, guifont çözümleme ve pencere tuşları.
local api = vim.api
local zoom = require("nvgui.zoom")
local gui = require("nvgui.gui")

local function eq(a, b, msg)
  assert(vim.deep_equal(a, b), (msg or "") .. " beklenen " .. vim.inspect(b) .. ", gelen " .. vim.inspect(a))
end

local function layout()
  local out = {}
  for _, w in ipairs(api.nvim_tabpage_list_wins(0)) do
    out[#out + 1] = { w, api.nvim_win_get_buf(w), api.nvim_win_get_width(w), api.nvim_win_get_height(w) }
  end
  return { out, api.nvim_get_current_win(), vim.o.laststatus, vim.o.showtabline, vim.o.cmdheight }
end

vim.o.laststatus, vim.o.showtabline, vim.o.cmdheight = 2, 1, 2
api.nvim_buf_set_lines(0, 0, -1, false, { "a", "b", "c" })
vim.cmd("split | vsplit | vertical resize 30")
vim.wo.winbar = "başlık"
local before = layout()

zoom.toggle()
eq(#api.nvim_list_tabpages(), 2)
eq({ vim.o.laststatus, vim.o.showtabline, vim.o.cmdheight, vim.wo.winbar }, { 0, 0, 0, "" })
api.nvim_win_set_cursor(0, { 3, 0 })
zoom.toggle()
eq(layout(), before, "yerleşim")
eq(vim.wo.winbar, "başlık")
eq(api.nvim_win_get_cursor(0)[1], 3, "imleç")

-- Başka sekmeye geçince ayarlar görünür, dönünce gizlenir.
zoom.toggle()
vim.cmd("tabprevious")
eq(vim.o.laststatus, 2)
vim.cmd("tabnext")
eq(vim.o.laststatus, 0)
zoom.close()

-- Büyütülmüşken buffer silinirse ayarlar geri gelir.
local buf = api.nvim_create_buf(true, true)
api.nvim_win_set_buf(0, buf)
zoom.toggle()
api.nvim_buf_delete(buf, { force = true })
vim.wait(100, function()
  return zoom.tab() == nil
end)
if zoom.tab() then
  zoom.close()
end
eq({ vim.o.laststatus, vim.o.showtabline, vim.o.cmdheight }, { 2, 1, 2 })
eq(#api.nvim_list_tabpages(), 1)

eq({ gui.parse_guifont("Fira\\ Code:h13.5:b,Mono:h9") }, { "Fira Code", 13.5 })
eq({ gui.parse_guifont("JetBrains_Mono") }, { "JetBrains Mono", 0 })
eq({ gui.parse_guifont("") }, { "", 0 })

-- Kullanıcının eşlemesi korunur, false kapatır.
vim.keymap.set("n", "<F11>", "<Nop>")
gui.setup_keys({ zoom = false })
gui.install_keys()
eq(vim.fn.maparg("<F11>", "n"), "<Nop>")
eq(vim.fn.maparg("<S-F11>", "n"), "")
assert(vim.fn.maparg("<C-0>", "n", false, true).callback)
eq(gui.global_keys(), { "<F11>" })
assert(not pcall(gui.setup_keys, { yok = "x" }))
print("OK: büyütme, guifont ve pencere tuşları")
