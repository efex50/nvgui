-- Pano sağlayıcısı, yapıştırma, dosya bırakma, uygulama büyütme ve yüzen pencere.
local root = vim.fn.getcwd()
local nvgui = require("nvgui")
local lifecycle = require("nvgui.lifecycle")
local transfer = require("nvgui.transfer")
local wayland = require("nvgui.wayland")

vim.o.columns, vim.o.lines = 120, 40

-- GUI'ye giden bildirimler yakalanır; kanal gerçek değildir.
local sent, reply = {}, nil
local real_notify = vim.rpcnotify
vim.rpcnotify = function(chan, name, kind, payload)
  if name == "nvgui" then
    sent[#sent + 1] = { kind = kind, payload = payload }
    return 1
  end
  return real_notify(chan, name, kind, payload)
end
vim.rpcrequest = function(_, method)
  assert(method == "nvgui_clipboard")
  if reply == "error" then
    error("kanal kapandı")
  end
  return reply or vim.NIL
end
local warnings = {}
vim.notify = function(msg)
  warnings[#warnings + 1] = msg
end

local function transfers(op)
  return vim.tbl_filter(function(m)
    return m.kind == "transfer" and m.payload.op == op
  end, sent)
end

local function step(name)
  print("OK: " .. name)
end

-- Pano sağlayıcısı ------------------------------------------------------------
local clipboard = require("nvgui.clipboard")
local chan = function()
  return 7
end

vim.g.clipboard = { name = "kullanıcı", copy = {}, paste = {} }
assert(clipboard.install(chan, true) == false, "kullanıcı ayarı ezildi")
assert(vim.g.clipboard.name == "kullanıcı")
vim.g.clipboard = nil

assert(clipboard.install(chan, true) == true)
assert(vim.g.clipboard.name == "nvgui")
local text = "Türkçe ğüşİ 🙂\nikinci 'tırnak' `ters`"
vim.fn.setreg("+", text .. "\n", "V")
local copy = transfers("copy")
assert(copy[#copy].payload.text == text .. "\n", "kopyalanan metin farklı: " .. vim.inspect(copy[#copy]))
reply = nil
assert(vim.fn.getreg("+") == text .. "\n" and vim.fn.getregtype("+") == "V", "yanıt yoksa son değer ve türü")
reply = "masaüstünden\ngelen\n"
assert(vim.fn.getreg("+") == "masaüstünden\ngelen\n" and vim.fn.getregtype("+") == "V")
reply = "tek satır"
assert(vim.fn.getreg("*") == "tek satır" and vim.fn.getregtype("*") == "v")
reply = "error"
assert(vim.fn.getreg("+") == text .. "\n", "kanal hatasında son değer")
assert(clipboard.install(chan, true) == true, "yeniden bağlanınca yenilenebilmeli")
step("pano sağlayıcısı: kullanıcı ayarı korunur, gidiş dönüş, hata ve zaman aşımı")

-- Yapıştırma -------------------------------------------------------------------
require("nvgui.sync")._attach(7, {})
sent = {}
vim.cmd("enew!")
local source = vim.api.nvim_get_current_buf()
vim.api.nvim_buf_set_lines(source, 0, -1, false, { "çay şişe", "ığüöç", "son" })

local app = wayland.spawn({ argv = { "foot" }, placement = "vsplit" })
assert(vim.api.nvim_get_current_buf() == app.buf)
local function keys(k)
  vim.api.nvim_feedkeys(vim.keycode(k), "xt", false)
end

vim.fn.setreg("a", "a yazmacı")
vim.fn.setreg('"', "adsız")
keys('"ap')
local pasted = transfers("paste")
assert(#pasted == 1 and pasted[1].payload.text == "a yazmacı" and pasted[1].payload.shift == true and pasted[1].payload.buf == app.buf)
keys("P")
keys("<C-v>")
pasted = transfers("paste")
assert(#pasted == 3 and pasted[2].payload.text == "adsız" and pasted[3].payload.text == "adsız")
reply = "panodan"
keys('"+p')
assert(transfers("paste")[4].payload.text == "panodan")
vim.fn.setreg("b", "")
keys('"bp')
assert(#transfers("paste") == 4, "boş yazmaç tuş göndermemeli")

assert(transfer.wants_shift(app.buf) == true)
transfer.app_id(app.buf, "org.kde.kwrite")
assert(transfer.wants_shift(app.buf) == false, "app_id komut adından önce gelir")
nvgui.setup({ wayland = { paste_keys = { ["org.kde.kwrite"] = "<C-S-v>", ["foot"] = "<C-v>" } } })
assert(transfer.wants_shift(app.buf) == true)
transfer.app_id(app.buf, "foot")
assert(transfer.wants_shift(app.buf) == false)
assert(not pcall(nvgui.setup, { wayland = { paste_keys = { x = "<C-x>" } } }))
assert(not pcall(nvgui.setup, { clipboard = { remote = "evet" } }))
assert(nvgui.get_config().clipboard.remote == false, "uzak pano varsayılan kapalı")
nvgui.setup({ clipboard = { remote = true } })
assert(nvgui.get_config().clipboard.remote == true)
step("yapıştırma: yazmaç, uçbirim tuşu, ayar")

-- Uzak uygulama izin yoksa yalıtılır.
nvgui.setup({ clipboard = { remote = false } })
sent = {}
local far = wayland.spawn({ argv = { "far" }, placement = "current", deferred = true, remote = true })
far:start({ "far" })
assert(#transfers("isolate") == 1 and transfers("isolate")[1].payload.buf == far.buf)
transfer.paste(far.buf, '"')
assert(#transfers("paste") == 0 and warnings[#warnings]:find("kapalı"), "uzak uygulamaya yapıştırıldı")
nvgui.setup({ clipboard = { remote = true } })
far:start({ "far" })
assert(#transfers("isolate") == 1)
far:close()
vim.api.nvim_set_current_buf(app.buf)
sent = {}
step("uzak uygulama: izinsiz pano yok, izinle var")

-- Düzenleme tuşları sessiz --------------------------------------------------------
vim.api.nvim_set_current_buf(app.buf)
local before = vim.api.nvim_buf_get_lines(app.buf, 0, -1, false)
for _, k in ipairs({
  "x", "X", "d", "D", "c", "C", "s", "S", "o", "O", "r", "R", "u", "<C-r>", "J", "gJ", "gi", "gI",
  "gp", "gP", ".", "~", "g~", "gu", "gU", "gq", "<", ">", "=", "!", "&", "<C-a>", "<C-x>", "<Del>",
  "Vd", "Vc", "Vx", "Vp", "VJ", "V>", "i", "a", "I", "A",
}) do
  vim.v.errmsg = ""
  keys(k)
  keys("<Esc>")
  assert(vim.v.errmsg == "", k .. " hata verdi: " .. vim.v.errmsg)
end
assert(vim.deep_equal(before, vim.api.nvim_buf_get_lines(app.buf, 0, -1, false)))
assert(vim.bo[app.buf].modifiable == false)
assert(#vim.tbl_filter(function(m)
  return m.kind == "focus"
end, sent) == 4, "i a I A odaklar")
vim.api.nvim_set_current_buf(source)
vim.api.nvim_win_set_cursor(0, { 3, 0 })
vim.fn.setreg('"', "yeni", "V")
keys("p")
assert(vim.api.nvim_buf_get_lines(source, 3, -1, false)[1] == "yeni", "sıradan buffer'da p aynı")
step("proxy buffer: E21 yok, sıradan buffer değişmez")

-- Dosya bırakma -----------------------------------------------------------------
vim.cmd("silent! only!")
vim.cmd("enew!")
local dir = vim.fn.tempname()
vim.fn.mkdir(dir, "p")
local names = { "boş luk.txt", "tır'nak\".txt", "ters`touch X`.txt", "-çizgi.txt", "yüzde %20 #.txt" }
local paths = {}
for i, name in ipairs(names) do
  paths[i] = dir .. "/" .. name
  vim.fn.writefile({ "içerik " .. i }, paths[i])
end
local function shown()
  local out = {}
  for _, win in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
    out[#out + 1] = vim.api.nvim_buf_get_name(vim.api.nvim_win_get_buf(win))
  end
  return out
end

local target = vim.api.nvim_get_current_win()
vim.cmd("vnew")
local other = vim.api.nvim_get_current_win()
transfer.files(target, { paths[1] })
assert(vim.api.nvim_buf_get_name(vim.api.nvim_win_get_buf(target)) == paths[1], "hedef pencere")
assert(vim.api.nvim_get_current_win() == target and #vim.api.nvim_tabpage_list_wins(0) == 2)
assert(vim.api.nvim_buf_get_name(vim.api.nvim_win_get_buf(other)) == "")

-- Kaydedilmemiş buffer kaybolmaz.
vim.o.hidden = false
vim.api.nvim_buf_set_lines(0, 0, -1, false, { "kaydedilmedi" })
local dirty = vim.api.nvim_get_current_buf()
transfer.files(target, { paths[2] })
assert(vim.bo[dirty].modified and #vim.fn.win_findbuf(dirty) == 1, "kaydedilmemiş buffer görünmeli")
assert(vim.tbl_contains(shown(), paths[2]))
vim.bo[dirty].modified = false
vim.o.hidden = true

vim.cmd("silent! only!")
transfer.files(-1, paths)
assert(#vim.api.nvim_tabpage_list_wins(0) == #paths, vim.inspect(shown()))
for _, path in ipairs(paths) do
  assert(vim.tbl_contains(shown(), path), "açılmadı: " .. path)
end
assert(vim.uv.fs_stat("X") == nil, "dosya adı kabukta çalıştı")

local many, asked = {}, nil
for i = 1, 13 do
  many[i] = string.format("%s/çok%02d.txt", dir, i)
  vim.fn.writefile({}, many[i])
end
vim.ui.select = function(items, opts, cb)
  asked = opts.prompt
  cb(items[1], 1)
end
vim.cmd("silent! only!")
vim.o.lines = 80
transfer.files(vim.api.nvim_get_current_win(), many)
assert(#vim.api.nvim_tabpage_list_wins(0) == 10, "en çok 10: " .. #vim.api.nvim_tabpage_list_wins(0))
assert(asked and asked:find("3 dosya daha") and asked:find("çok13.txt", 1, true), asked)
vim.ui.select = function(items, _, cb)
  cb(items[2], 2)
end
vim.cmd("silent! only!")
transfer.files(vim.api.nvim_get_current_win(), many)
assert(#vim.api.nvim_tabpage_list_wins(0) == 13, "onayla hepsi: " .. #vim.api.nvim_tabpage_list_wins(0))
vim.o.lines = 40
step("dosya bırakma: hedef pencere, tuhaf adlar, kaydedilmemiş buffer, 10 sınırı")

-- Uygulamanın tam ekran isteği ----------------------------------------------------
vim.cmd("silent! only!")
vim.cmd("enew!")
local left = vim.api.nvim_get_current_win()
local zapp = wayland.spawn({ argv = { "foot" }, placement = "vsplit" })
local zwin = vim.api.nvim_get_current_win()
local layout = vim.inspect(vim.fn.winlayout())
sent = {}
local zoom = require("nvgui.zoom")
transfer.zoom(zapp.buf, true)
assert(zoom.tab() and vim.api.nvim_get_current_buf() == zapp.buf and #vim.api.nvim_list_tabpages() == 2)
transfer.zoom(zapp.buf, false)
assert(not zoom.tab() and vim.api.nvim_get_current_win() == zwin and vim.inspect(vim.fn.winlayout()) == layout)
assert(#transfers("zoom") == 0, "uygulamanın kendi isteği geri yollanmaz")
vim.wait(200, function()
  return false
end)
assert(#vim.tbl_filter(function(m)
  return m.kind == "focus"
end, sent) >= 1, "odak uygulamaya döner")
transfer.zoom(zapp.buf, true)
vim.cmd("tabclose")
assert(not zoom.tab() and vim.inspect(vim.fn.winlayout()) == layout)
local off = transfers("zoom")
assert(#off == 1 and off[1].payload.on == false and off[1].payload.buf == zapp.buf, "kullanıcı kapatınca uygulama çıkar")
step("uygulama büyütme: düzen ve odak geri gelir, kapatma uygulamaya bildirilir")

-- Yüzen pencere -------------------------------------------------------------------
local float = require("nvgui.float")
local function floating()
  return vim.tbl_filter(function(w)
    return vim.api.nvim_win_get_config(w).relative ~= ""
  end, vim.api.nvim_tabpage_list_wins(0))
end
vim.api.nvim_set_current_win(zwin)
vim.cmd("Nvgui float")
assert(float.is_floating(zapp.buf) and #floating() == 1)
local fwin = floating()[1]
local cfg = vim.api.nvim_win_get_config(fwin)
assert(cfg.width == 42 and cfg.col == 120 - 42 - 2 and cfg.row + cfg.height + 2 == 40 - 1 - 1, vim.inspect(cfg))
assert(vim.api.nvim_get_current_win() == fwin and vim.api.nvim_win_get_buf(zwin) ~= zapp.buf)
keys("<C-w><C-Left>")
assert(vim.api.nvim_win_get_config(fwin).col == cfg.col - 4)
keys("<C-w><C-Up>")
assert(vim.api.nvim_win_get_config(fwin).row == cfg.row - 2)
keys("<C-w><S-Left>")
keys("<C-w><S-Down>")
local sized = vim.api.nvim_win_get_config(fwin)
assert(sized.width == cfg.width - 4 and sized.height >= cfg.height)
assert(float._border_hit(fwin, sized.row + 1, sized.col + 5) == "move")
assert(float._border_hit(fwin, sized.row + sized.height + 2, sized.col + sized.width + 2) == "resize")
assert(float._border_hit(fwin, sized.row + 3, sized.col + 3) == nil)
vim.cmd("Nvgui float " .. zapp.buf)
assert(not float.is_floating(zapp.buf) and #floating() == 0)
assert(vim.api.nvim_win_get_buf(zwin) == zapp.buf and vim.inspect(vim.fn.winlayout()) == layout, "eski yerine")
assert(vim.fn.maparg("<C-w><C-Left>", "n") == "")

for _, close in ipairs({ "q", "bd", "bwipeout!" }) do
  local f = wayland.spawn({ argv = { "foot" }, placement = "vsplit" })
  float.toggle(f.buf)
  assert(float.is_floating(f.buf))
  vim.cmd(close)
  assert(
    vim.wait(1000, function()
      return not vim.api.nvim_buf_is_valid(f.buf)
    end),
    close .. " sonrası süreç buffer'ı kaldı"
  )
  assert(not float.is_floating(f.buf) and #floating() == 0)
  vim.wait(20, function()
    return lifecycle.get(f.buf) == nil
  end)
  assert(lifecycle.get(f.buf) == nil)
end
-- Gösterilmeyen uygulama da yüzdürülebilir; tekrarında yalnızca kapanır.
local hidden_app = wayland.spawn({ argv = { "foot" }, placement = "current" })
vim.cmd("enew!")
float.toggle(hidden_app.buf)
assert(#floating() == 1)
float.toggle(hidden_app.buf)
assert(#floating() == 0 and vim.api.nvim_buf_is_valid(hidden_app.buf))
assert(not pcall(nvgui.setup, { float = { width = 2 } }))
assert(not pcall(nvgui.setup, { float = { corner = "orta" } }))
nvgui.setup({ float = { width = 0.5, height = 0.5, corner = "top_left" } })
float.toggle(hidden_app.buf)
local tl = vim.api.nvim_win_get_config(floating()[1])
assert(tl.col == 0 and tl.row == 0 and tl.width == 60, vim.inspect(tl))
float.toggle(hidden_app.buf)
step("yüzen pencere: köşe, tuşlarla taşıma/boyut, eski yerine dönme, kapatınca süreç kalmaz")

-- Fareyle taşıma ve boyutlama gerçek bir arayüz bağlı Neovim'de sınanır.
local child = vim.fn.jobstart({ vim.v.progpath, "--clean", "-n", "--embed" }, { rpc = true })
local function rpc(method, ...)
  return vim.fn.rpcrequest(child, method, ...)
end
rpc("nvim_ui_attach", 120, 40, {})
rpc("nvim_exec_lua", "vim.opt.rtp:prepend(...)", { root })
rpc("nvim_exec_lua", [[
  local buf = vim.api.nvim_create_buf(true, true)
  require("nvgui.float").toggle(buf)
]], {})
local function config()
  return rpc("nvim_exec_lua", [[
    for _, w in ipairs(vim.api.nvim_list_wins()) do
      local c = vim.api.nvim_win_get_config(w)
      if c.relative ~= "" then return c end
    end]], {})
end
local function mouse(action, row, col)
  rpc("nvim_input_mouse", "left", action, "", 0, row, col)
  vim.wait(80, function()
    return false
  end)
  rpc("nvim_get_mode")
end
rpc("nvim_command", "redraw")
local c = config()
mouse("press", c.row, c.col + 3)
mouse("drag", c.row - 6, c.col - 20 + 3)
mouse("release", c.row - 6, c.col - 20 + 3)
local moved = config()
assert(moved.row == c.row - 6 and moved.col == c.col - 20, "taşınmadı: " .. vim.inspect({ c, moved }))
local br_row, br_col = moved.row + moved.height + 1, moved.col + moved.width + 1
mouse("press", br_row, br_col)
mouse("drag", br_row + 3, br_col + 5)
mouse("release", br_row + 3, br_col + 5)
local grown = config()
assert(grown.width == moved.width + 5 and grown.height == moved.height + 3, "boyutlanmadı: " .. vim.inspect(grown))
vim.fn.jobstop(child)
step("yüzen pencere: fareyle taşıma ve sağ alttan boyutlama")

vim.fn.delete(dir, "rf")
print("test_transfer: tamam")
vim.cmd("qa!")
