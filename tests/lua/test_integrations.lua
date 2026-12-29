-- snacks, fzf-lua ve oil bağlayıcıları: eklenti API'si sahte, nvgui önizlemesi gerçek.
local api = vim.api
local gui = require("nvgui")
vim.notify = function(msg) io.stderr:write(msg .. "\n") end
local dir = vim.fn.tempname() .. " önizleme"
vim.fn.mkdir(dir, "p")
local function write(name, data)
  local f = assert(io.open(dir .. "/" .. name, "wb"))
  f:write(data or "x")
  f:close()
  return dir .. "/" .. name
end
local files = {
  image = write("resim 'x' `y`.png"),
  pdf = write("-belge.pdf", "%PDF-1.7"),
  video = write("film.mkv"),
  music = write("şarkı.flac"),
  text = write("not.txt"),
}
local KINDS = { "image", "pdf", "video", "music" }

-- Eklenti yokken kurulum sessizdir.
for _, name in ipairs({ "snacks", "fzf_lua", "oil" }) do
  require("nvgui.integrations." .. name).setup(true)
end

-- Sahte snacks.
local snacks_calls = 0
local snacks_file = function() snacks_calls = snacks_calls + 1 end
package.loaded["snacks.picker.preview"] = { file = snacks_file }
package.loaded["snacks.picker.util"] = { path = function(item) return item and item.file end }

-- Sahte fzf-lua.
local fzf_calls, fzf_clears = 0, 0
local class = {
  populate_preview_buf = function() fzf_calls = fzf_calls + 1 end,
  clear_preview_buf = function() fzf_clears = fzf_clears + 1 end,
}
package.loaded["fzf-lua.previewer.builtin"] = { buffer_or_file = class }

-- Sahte oil: kendi önizleme penceresini `previewwindow` + `oil_preview` ile işaretler.
local oil_calls, oil_entry, oil_hold = 0, nil, nil
local oil = {
  get_cursor_entry = function() return oil_entry end,
  get_current_dir = function() return dir .. "/" end,
}
local function oil_window()
  for _, w in ipairs(api.nvim_tabpage_list_wins(0)) do
    if vim.wo[w].previewwindow and vim.w[w].oil_preview then
      return w
    end
  end
end
oil.open_preview = function(_, cb)
  oil_calls = oil_calls + 1
  local source = api.nvim_get_current_win()
  local function finish()
    local win = oil_window()
    if not win then
      vim.cmd("rightbelow vsplit")
      win = api.nvim_get_current_win()
      vim.wo[win].previewwindow = true
      vim.w[win].oil_preview = true
      api.nvim_set_current_win(source)
    end
    local buf = api.nvim_create_buf(false, true)
    vim.bo[buf].bufhidden = "wipe"
    api.nvim_win_set_buf(win, buf)
    vim.w[win].oil_source_win = source
    if cb then cb() end
  end
  if oil_hold then oil_hold[#oil_hold + 1] = finish else finish() end
end
local oil_original = oil.open_preview
package.loaded["oil"] = oil
package.loaded["oil.util"] = { get_preview_win = oil_window }

require("nvgui.image").setup({ cmd = "true" })
require("nvgui.pdf").setup({ cmd = "true" })
gui.setup({ preview = { snacks = true, fzf_lua = true, oil = true } })
-- İkinci kurulum sarmalayıcıyı üst üste bindirmez.
local wrapped = { package.loaded["snacks.picker.preview"].file, class.populate_preview_buf, oil.open_preview }
for _, name in ipairs({ "snacks", "fzf_lua", "oil" }) do
  require("nvgui.integrations." .. name).setup(true)
end
assert(wrapped[1] ~= snacks_file and wrapped[1] == package.loaded["snacks.picker.preview"].file)
assert(wrapped[2] == class.populate_preview_buf and wrapped[3] == oil.open_preview and wrapped[3] ~= oil_original)

local function scratch_win()
  vim.cmd("botright vsplit")
  local win = api.nvim_get_current_win()
  local buf = api.nvim_create_buf(false, true)
  api.nvim_win_set_buf(win, buf)
  vim.cmd("wincmd p")
  return win, buf
end

local win = scratch_win()
local resets = 0
local preview = {
  win = { win = win, buf = api.nvim_win_get_buf(win), opts = { fixbuf = true } },
  set_title = function() end,
  reset = function() resets = resets + 1 end,
}
local function snacks(path)
  wrapped[1]({ win = win, preview = preview, item = { file = path } })
end
local fzf = {
  win = { preview_winid = win, validate_preview = function() return true end },
  entry_to_file = function(_, entry) return { path = entry } end,
  _stop_preview_job = function() end,
  update_title = function() end,
}

-- GUI yokken standart önizleme aynen çalışır.
for _, kind in ipairs(KINDS) do
  snacks(files[kind])
  wrapped[2](fzf, files[kind])
  oil_entry = { id = 1, name = vim.fs.basename(files[kind]), type = "file" }
  wrapped[3]()
  assert(#gui.list() == 0 and vim.wo[oil_window()].winbar == "", kind)
end
assert(snacks_calls == 4 and fzf_calls == 4 and oil_calls == 4)
api.nvim_win_close(oil_window(), true)

vim.rpcnotify = function() return 1 end
gui._attach(42, { canvas = true })

local function shown(w)
  local buf = api.nvim_win_get_buf(w)
  local meta = vim.b[buf].nvgui
  if meta then
    return meta.argv[1]
  end
  return table.concat(api.nvim_buf_get_lines(buf, 0, -1, false), "\n")
end
local function idle(msg)
  assert(vim.wait(2000, function()
    for _, b in ipairs(api.nvim_list_bufs()) do
      local m = vim.b[b].nvgui
      if m then return false end
    end
    return #gui.list() == 0
  end), msg .. ": " .. vim.inspect(gui.list()))
end
local function expect(kind, w)
  local text = shown(w)
  if kind == "image" then
    assert(text == "true", kind .. ": " .. text)
  elseif kind == "pdf" then
    assert(text == "true", kind .. ": " .. text)
  else
    -- Araç varsa "Yükleniyor", yoksa eksik araç iletisi: ikisi de nvgui önizlemesidir.
    assert(text:find(vim.fs.basename(files[kind]), 1, true), kind .. ": " .. text)
  end
  assert(#gui.list() <= 1, "tek süreç: " .. vim.inspect(gui.list()))
end

-- snacks
snacks_calls = 0
for _, kind in ipairs(KINDS) do
  snacks(files[kind])
  expect(kind, win)
  assert(preview.win.buf == api.nvim_win_get_buf(win), "snacks buffer izlenmiyor")
  assert(preview.win.opts.fixbuf == false, "fixbuf tuvali ana pencereye taşır")
end
assert(snacks_calls == 0)
for _ = 1, 5 do
  for _, kind in ipairs(KINDS) do snacks(files[kind]) end
end
expect("music", win)
snacks(files.image)
expect("image", win)
snacks(files.text)
assert(snacks_calls == 1 and preview.win.buf == api.nvim_win_get_buf(win))
assert(preview.win.opts.fixbuf == true, "fixbuf geri gelmedi")
idle("metne geçiş")
snacks(files.pdf)
preview:reset()
assert(preview.win.opts.fixbuf == true)
assert(resets == 1 and preview.win.buf == api.nvim_win_get_buf(win))
idle("reset")
snacks(files.image)
api.nvim_win_close(win, true)
idle("snacks penceresi kapandı")

-- fzf-lua
win = scratch_win()
fzf.win.preview_winid = win
fzf_calls, fzf_clears = 0, 0
for _, kind in ipairs(KINDS) do
  assert(wrapped[2](fzf, files[kind]) == false, kind)
  expect(kind, win)
end
for _ = 1, 5 do
  for _, kind in ipairs(KINDS) do wrapped[2](fzf, files[kind]) end
end
expect("music", win)
assert(fzf_calls == 0)
wrapped[2](fzf, files.text)
assert(fzf_calls == 1)
idle("fzf metin")
wrapped[2](fzf, files.image)
class.clear_preview_buf(fzf)
class.clear_preview_buf(fzf)
assert(fzf_clears == 2)
idle("fzf temizleme")
wrapped[2](fzf, files.video)
api.nvim_win_close(win, true)
idle("fzf penceresi kapandı")

-- oil
oil_calls = 0
local source = api.nvim_get_current_win()
for i, kind in ipairs(KINDS) do
  oil_entry = { id = i, name = vim.fs.basename(files[kind]), type = "file" }
  local done = false
  wrapped[3]({}, function() done = true end)
  assert(done and api.nvim_get_current_win() == source)
  expect(kind, oil_window())
  assert(vim.w[oil_window()].oil_entry_id == i)
end
assert(oil_calls == 1, "yalnız ilk bölme Oil'den: " .. oil_calls)
oil_entry = { id = 9, name = "not.txt", type = "file" }
wrapped[3]()
assert(oil_calls == 2)
idle("oil metin")
api.nvim_win_close(oil_window(), true)
-- İlk pencere gelmeden hızlı gezinme: son seçim kazanır.
oil_hold = {}
for i, kind in ipairs(KINDS) do
  oil_entry = { id = i, name = vim.fs.basename(files[kind]), type = "file" }
  wrapped[3]()
end
assert(#oil_hold == 1, "tek istek uçuşta")
while #oil_hold > 0 do table.remove(oil_hold, 1)() end
oil_hold = nil
expect("music", oil_window())
api.nvim_win_close(oil_window(), true)
idle("oil penceresi kapandı")

-- Kapatılan bağlayıcı standart önizlemeye döner.
gui.setup({ preview = { snacks = false, fzf_lua = false, oil = false } })
snacks_calls, fzf_calls, oil_calls = 0, 0, 0
wrapped[1]({ win = source, preview = preview, item = { file = files.image } })
wrapped[2](fzf, files.image)
oil_entry = { id = 1, name = vim.fs.basename(files.image), type = "file" }
wrapped[3]()
assert(snacks_calls == 1 and fzf_calls == 1 and oil_calls == 1 and #gui.list() == 0)
vim.fn.delete(dir, "rf")
print("OK snacks, fzf-lua, oil: dört tür, hızlı gezinme, kapanış, GUI yokken standart")
