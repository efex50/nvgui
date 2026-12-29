local gui = require("nvgui")
local api = vim.api
local find = require("nvgui.color_format").find
local notes = {}
vim.notify = function(msg) table.insert(notes, msg) end
vim.cmd("Nvgui color")
assert(notes[1]:find("GUI bağlı değil"))
vim.rpcnotify = function() return 1 end
gui._attach(42, { canvas = true })
for _, case in ipairs({
  { "#F00", "#0F0" }, { "#Fa0d", "#0f0" .. "f" }, { "#AABBCC", "#00FF00" },
  { "#aabbccdd", "#00ff00ff" }, { "0xAB23AA", "0x00FF00" },
  { "rgb(1, 2, 3)", "rgb(0, 255, 0)" }, { "rgb(10% 20% 5%)", "rgb(0% 100% 0%)" },
  { "rgba(1,2,3,.7)", "rgba(0,255,0,1)" }, { "RGB(1 0 2 / 10%)", "RGB(0 255 0 / 100%)" },
  { "hsl(0 10% 0%)", "hsl(120 100% 50%)" }, { "hsla(0deg, 0%, 0%, 0)", "hsla(120deg, 100%, 50%, 1)" },
  { 'rgb("#FF0000")', 'rgb("#00FF00")' },
}) do
  for i = 0, #case[1] - 1 do
    local token = assert(find(case[1], i), case[1])
    assert(token.format(token.value) == case[1])
    local result = token.format({1/3, 1, 1, 1})
    assert(result == case[2], result)
  end
end
assert(find("#ABC", 0).format({0,1,1,0.5}) == "#FF000080")
assert(find("rgb(1,2,3)", 0).format({0,1,1,0.5}) == "rgba(255,0,0,0.5)")
for _, raw in ipairs({ "#abcd1", "rgb(1,)", "rgba(x)", "hsl(1 2 3)", "0xGG" }) do assert(not find(raw, 1)) end
local src = api.nvim_get_current_buf()
local line = "Türkçe çığ #F00 son"
local function keys(k) api.nvim_feedkeys(vim.keycode(k), "mx", false) end
local function pick()
  api.nvim_win_set_cursor(0, {1, #("Türkçe çığ #")})
  vim.cmd("Nvgui color")
  assert(api.nvim_get_current_buf() ~= src, vim.inspect(notes))
  return api.nvim_get_current_buf()
end
vim.cmd("Nvgui color")
assert(notes[#notes]:find("renk yok"))
api.nvim_set_current_line(line)
local tick = api.nvim_buf_get_changedtick(src)
for _, key in ipairs({"q", "<Esc>"}) do
  local buf = pick()
  gui._on_message(buf, "[1,0.1,0.4]")
  keys("hjklHJKLtTaA")
  assert(api.nvim_buf_get_changedtick(src) == tick)
  keys(key)
  assert(api.nvim_get_current_buf() == src and api.nvim_get_current_line() == line)
  assert(api.nvim_buf_get_changedtick(src) == tick and #gui.list() == 0)
end
local buf = pick()
api.nvim_buf_set_text(src, 0, 0, 0, 0, {"Ş "})
gui._on_message(buf, "[2,0.3333333333333333,0]")
keys("<CR>")
assert(api.nvim_get_current_line() == "Ş Türkçe çığ #0F0 son",api.nvim_get_current_line())
vim.cmd("silent undo")
assert(api.nvim_get_current_line() == "Ş " .. line)
api.nvim_set_current_line(line)
pick()
api.nvim_buf_set_lines(src, 0, -1, false, {"değişti"})
keys("h<CR>")
assert(api.nvim_get_current_line() == "değişti")
api.nvim_set_current_line(line)
gui._on_state(pick(), "Failed", {})
assert(vim.wait(500, function() return #gui.list() == 0 end))
pick()
vim.cmd("q")
assert(vim.wait(500, function() return #gui.list() == 0 end))
print("OK renk biçimleri, değişiklik sayacı, extmark, geri alma, kapanış")
