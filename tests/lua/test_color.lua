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
-- Color 5: sınır kontrolleri ve Rust sonekleri
local rust_tok = assert(find("0xFF0000u32", 0))
assert(rust_tok.raw == "0xFF0000" and rust_tok.start == 0 and rust_tok.finish == 8)
assert(find("0xFF0000u32", 7) and find("0xFF0000u32", 7).raw == "0xFF0000")
assert(not find("0xFF0000u32", 8))
for _, raw in ipairs({ "foo0xFF0000", "10xFF0000", "_0xFF0000", "#FF0000z", "#FF0000_" }) do
  for i = 0, #raw - 1 do
    assert(not find(raw, i), raw .. "@" .. i)
  end
end
assert(find("let c = 0xFF0000u32;", 8).raw == "0xFF0000")
assert(find("#FF0000;", 0).raw == "#FF0000")
-- Color 8: 0x 6 hane alfa kilidi
local hex6 = assert(find("0xFF0000", 0))
assert(hex6.alpha_locked == true)
assert(hex6.format({ 0, 1, 1, 0.5 }) == "0xFF0000")
assert(hex6.format({ 1 / 3, 1, 1, 0.5 }) == "0x00FF00")
local hex8 = assert(find("0xFF0000FF", 0))
assert(hex8.alpha_locked == false)
assert(hex8.format({ 0, 1, 1, 0.5 }) == "0xFF000080")
local hash6 = assert(find("#FF0000", 0))
assert(hash6.alpha_locked == false)
assert(hash6.format({ 0, 1, 1, 0.5 }) == "#FF000080")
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
-- Color 3: passthrough ve pan/zoom/kaydırma tuşları color buffer'ında no-op olmalı
local function find_payload_data(v)
  if type(v) ~= "table" then return nil end
  if type(v.data) == "string" then return v.data end
  for _, item in pairs(v) do
    local found = find_payload_data(item)
    if found then return found end
  end
end
local function last_sent_color(calls)
  for i = #calls, 1, -1 do
    local call = calls[i]
    for j = 1, call.n do
      local data = find_payload_data(call[j])
      if data then
        local ok, val = pcall(vim.json.decode, data)
        if ok and type(val) == "table" and #val == 4 then return val end
      end
    end
  end
end
local rpc_calls = {}
vim.rpcnotify = function(...)
  table.insert(rpc_calls, { n = select("#", ...), ... })
  return 1
end
api.nvim_set_current_line(line)
tick = api.nvim_buf_get_changedtick(src)
local disabled_buf = pick()
rpc_calls = {}
local disabled_keys = {
  "i", "gg", "G", "<Home>", "<End>", "<Left>", "<Right>", "<Up>", "<Down>",
  "<C-d>", "<C-u>", "<C-f>", "<C-b>", "<PageUp>", "<PageDown>",
  "+", "-", "=", "0",
  "<ScrollWheelUp>", "<ScrollWheelDown>", "<ScrollWheelLeft>", "<ScrollWheelRight>",
}
for _, key in ipairs(disabled_keys) do
  local m = vim.fn.maparg(key, "n", false, true)
  assert(m.buffer == 1 and type(m.callback) == "function", key)
  assert(not (m.desc or ""):find("^nvgui canvas:"), key)
  keys(key)
end
assert(#rpc_calls == 0, vim.inspect(rpc_calls))
assert(api.nvim_get_current_buf() == disabled_buf)
assert(api.nvim_buf_get_changedtick(src) == tick)
keys("q")
assert(api.nvim_get_current_buf() == src and #gui.list() == 0)

-- Color 8: 0xRRGGBB biçiminde alfa tuşu ve alfa çubuğu etkisiz olmalı
local function pick_at(text, col)
  api.nvim_set_current_line(text)
  api.nvim_win_set_cursor(0, { 1, col })
  vim.cmd("Nvgui color")
  assert(api.nvim_get_current_buf() ~= src, vim.inspect(notes))
  return api.nvim_get_current_buf()
end

-- Klavye ile alfa tuşları (a/A)
local note_count = #notes
rpc_calls = {}
pick_at("0xFF0000", 0)
keys("A")
keys("a")
assert(#notes == note_count + 1, vim.inspect(notes))
assert(notes[#notes]:find("alfa"), notes[#notes])
assert(vim.wo[api.nvim_get_current_win()][0].winbar == " 0xFF0000")
local sent_key = last_sent_color(rpc_calls)
assert(sent_key and sent_key[4] == 1, vim.inspect(sent_key))
keys("<CR>")
assert(api.nvim_get_current_line() == "0xFF0000")
assert(api.nvim_get_current_buf() == src and #gui.list() == 0)

-- Panel alfa çubuğundan gelen mesaj (sürüklemede bildirim yağmuru olmadan)
note_count = #notes
local locked_buf = pick_at("0xFF0000", 0)
rpc_calls = {}
gui._on_message(locked_buf, "[3,0.4,0]")
gui._on_message(locked_buf, "[3,0.2,0]")
assert(#notes == note_count + 1, vim.inspect(notes))
assert(notes[#notes]:find("alfa"), notes[#notes])
local sent_msg = last_sent_color(rpc_calls)
assert(sent_msg and sent_msg[4] == 1, vim.inspect(sent_msg))
assert(vim.wo[api.nvim_get_current_win()][0].winbar == " 0xFF0000")
keys("<CR>")
assert(api.nvim_get_current_line() == "0xFF0000")
assert(api.nvim_get_current_buf() == src and #gui.list() == 0)

-- 8 haneli 0xRRGGBBAA biçiminde alfa normal çalışmalı
rpc_calls = {}
local alpha8_buf = pick_at("0xFF0000FF", 0)
gui._on_message(alpha8_buf, "[3,0.5,0]")
local sent_alpha8 = last_sent_color(rpc_calls)
assert(sent_alpha8 and math.abs(sent_alpha8[4] - 0.5) < 1e-4, vim.inspect(sent_alpha8))
keys("<CR>")
assert(api.nvim_get_current_line() == "0xFF000080", api.nvim_get_current_line())
assert(api.nvim_get_current_buf() == src and #gui.list() == 0)
print("OK renk biçimleri, değişiklik sayacı, extmark, geri alma, kapanış")
