local M = {}
local api, uv = vim.api, vim.uv
local sync = require("nvgui.sync")
local h = require("nvgui.image")._helpers
local function warn(msg)
  vim.notify("nvgui pdf: " .. h.sanitize_text(msg, 64), vim.log.levels.WARN)
end

local function read(path)
  local stat = uv.fs_lstat(path)
  if not stat or stat.type ~= "file" or stat.size > 12 * 1024 * 1024 then return end
  local f = io.open(path, "rb")
  if not f then return end
  local raw = f:read("*a")
  f:close()
  local ok, doc = pcall(vim.json.decode, raw)
  if not ok or type(doc) ~= "table" or doc.version ~= 1 or type(doc.fingerprint) ~= "string"
    or type(doc.path) ~= "string" or not vim.islist(doc.items) then return end
  for _, item in ipairs(doc.items) do
    if type(item) ~= "table" or type(item.page) ~= "number" or item.page < 1
      or not (item.kind == "draw" or item.kind == "highlight" or item.kind == "bookmark") then return end
    if item.kind == "bookmark" and type(item.key) ~= "string" then return end
    for field, size in pairs({ rects = 4, points = 2 }) do
      local rows = item[field] or {}
      if not vim.islist(rows) then return end
      for _, row in ipairs(rows) do
        if not vim.islist(row) or #row ~= size then return end
        for _, x in ipairs(row) do if not h.is_finite(x) then return end end
      end
    end
    if item.width and not h.is_finite(item.width) then return end
  end
  return doc
end

local function save(s, items)
  local doc = { version = 1, path = s.path, fingerprint = s.fingerprint, items = items }
  local raw = vim.json.encode(doc)
  if #raw > 12 * 1024 * 1024 or #items > 16000 then return nil, "Not sınırı aşıldı" end
  local dir = vim.fs.dirname(s.notes_file)
  if vim.fn.mkdir(dir, "p", 448) == 0 and vim.fn.isdirectory(dir) == 0 then return nil, "Not dizini açılamadı" end
  local fd, tmp = uv.fs_mkstemp(s.notes_file .. ".XXXXXX")
  if not fd then return nil, tmp end
  local n, err = uv.fs_write(fd, raw, 0)
  local closed, close_err = uv.fs_close(fd)
  if n == #raw and closed then
    local ok, reason = uv.fs_rename(tmp, s.notes_file)
    if ok then return true end
    err = reason
  end
  uv.fs_unlink(tmp)
  return nil, err or close_err or "Not yazımı yarım kaldı"
end

local function refresh(s)
  local items = {}
  for _, note in ipairs(s.notes) do
    if note.kind ~= "bookmark" then
      items[#items + 1] = { page = note.page, color = note.color, width = note.width, rects = note.rects, points = note.points }
    end
  end
  if s.selection then items[#items + 1] = { page = s.selection.page, rects = s.selection.rects, color = 5 } end
  if s.flash then items[#items + 1] = s.flash end
  if not h.send_msg(s, { type = "notes", items = items }) then warn("Notlar gönderilemedi") end
end

local function commit(s, items, undo)
  if not s.notes_file then return warn("Not kaydı kullanılamıyor") end
  local ok, err = save(s, items)
  if not ok then return warn(err) end
  if undo then table.remove(s.history)
  else
    if #s.history == 50 then table.remove(s.history, 1) end
    s.history[#s.history + 1] = s.notes
  end
  s.notes = items
  refresh(s)
end

local function remove(s, idx)
  local items = vim.list_slice(s.notes)
  table.remove(items, idx)
  commit(s, items)
end

local function add(s, item)
  local items = vim.list_slice(s.notes)
  if item.key then
    for i, note in ipairs(items) do
      if note.key == item.key then table.remove(items, i) break end
    end
  end
  items[#items + 1] = item
  commit(s, items)
end

local function close_list(s)
  if s.list_win and api.nvim_win_is_valid(s.list_win) then api.nvim_win_close(s.list_win, true) end
  s.list_win = nil
end

function M.close(s)
  close_list(s)
  if s.flash_timer then
    s.flash_timer:stop()
    s.flash_timer:close()
    s.flash_timer = nil
  end
  s.flash, s.selection, s.citation = nil, nil, nil
end

local function tool(s)
  sync.notify("canvas_pointer", { buf = s.canvas.buf, drag = s.mode ~= nil })
  if not h.send_msg(s, { type = "tool", mode = s.mode or "", color = s.color, width = s.width }) then
    warn("PDF kipi gönderilemedi")
  end
  s.redraw(s)
end

local function copy(s)
  if not s.selection then return warn("Önce metin seçin") end
  vim.fn.setreg(vim.v.register, s.selection.text)
  if vim.v.register == '"' and vim.fn.has("clipboard") == 1 then vim.fn.setreg("+", s.selection.text) end
end

-- `y` yalnız seçim kipinde eşlenir: sürekli eşlense `yy` (sayfa metni) beklerdi.
local function mode(s, next_mode)
  if s.mode == "select" and next_mode ~= "select" then
    pcall(vim.keymap.del, "n", "y", { buffer = s.canvas.buf })
  elseif s.mode ~= "select" and next_mode == "select" then
    vim.keymap.set("n", "y", function() copy(s) end,
      { buffer = s.canvas.buf, silent = true, nowait = true, desc = "nvgui pdf: seçimi kopyala" })
  end
  if s.mode and not next_mode then
    for i = 1, 4 do pcall(vim.keymap.del, "n", tostring(i), { buffer = s.canvas.buf }) end
  elseif not s.mode and next_mode then
    for i = 1, 4 do
      s.map(tostring(i), function() s.color = i tool(s) end, "renk " .. i)
    end
  end
  s.mode = next_mode
  if s.selection then s.selection = nil refresh(s) end
  tool(s)
end

--- Belge değişirken eski belgenin notlarına yazılmasını önler.
function M.reset(s)
  M.close(s)
  s.notes, s.history, s.notes_file, s.info = {}, {}, nil, nil
  if s.mode then mode(s, nil) end
end

function M.loaded(s, fingerprint)
  if s.restarted then
    -- Yeniden başlatılan yüzey sürükleme ayarını unutur.
    s.restarted = false
    sync.notify("canvas_pointer", { buf = s.canvas.buf, drag = s.mode ~= nil })
  end
  M.reset(s)
  s.fingerprint = fingerprint
  if type(fingerprint) ~= "string" then return end
  local dir = vim.fn.stdpath("state") .. "/nvgui/pdf-notes/"
  local path = dir .. vim.fn.sha256(s.path) .. ".json"
  local doc = read(path)
  if not doc and uv.fs_lstat(path) then return warn("Not dosyası bozuk, üzerine yazılmayacak") end
  s.notes_file = path
  if not doc then
    local scan = uv.fs_scandir(dir)
    while scan do
      local name = uv.fs_scandir_next(scan)
      if not name then break end
      if name:match("^%x+%.json$") then
        local candidate = read(dir .. name)
        if candidate and candidate.fingerprint == fingerprint and not uv.fs_stat(candidate.path) then
          doc = candidate
          local ok, err = save(s, doc.items)
          if not ok then warn(err) end
          break
        end
      end
    end
  end
  if doc then
    s.notes = doc.items
    if doc.fingerprint ~= fingerprint then warn("PDF değişti, notların konumunu kontrol edin") end
    refresh(s)
  end
end

local function list(s)
  close_list(s)
  if #s.notes == 0 then return warn("Not yok") end
  local buf = api.nvim_create_buf(false, true)
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].filetype = "nvgui-pdf-notes"
  s.list_win = api.nvim_open_win(buf, true, { split = "below", win = s.win, height = math.min(10, #s.notes) })
  local function fill()
    local lines = {}
    for i, item in ipairs(s.notes) do
      local label = item.key and ("Yer imi " .. item.key) or item.kind == "draw" and "Çizim" or h.sanitize_text(item.text, 80)
      lines[i] = string.format("s. %d  %s", item.page, label)
    end
    vim.bo[buf].modifiable = true
    api.nvim_buf_set_lines(buf, 0, -1, false, lines)
    vim.bo[buf].modifiable = false
  end
  fill()
  local opts = { buffer = buf, silent = true }
  vim.keymap.set("n", "q", function() close_list(s) end, opts)
  vim.keymap.set("n", "<CR>", function()
    local note = s.notes[api.nvim_win_get_cursor(0)[1]]
    close_list(s)
    if note then s.go(s, note.page, 0) end
  end, opts)
  vim.keymap.set("n", "dd", function()
    remove(s, api.nvim_win_get_cursor(0)[1])
    if #s.notes == 0 then close_list(s) else fill() end
  end, opts)
end

local function hit(note, x, y)
  for _, r in ipairs(note.rects or {}) do
    if x >= math.min(r[1], r[3]) - 1 and x <= math.max(r[1], r[3]) + 1
      and y >= math.min(r[2], r[4]) - 1 and y <= math.max(r[2], r[4]) + 1 then return true end
  end
  for i, a in ipairs(note.points or {}) do
    local b = note.points[i + 1] or a
    local dx, dy = b[1] - a[1], b[2] - a[2]
    local t = math.max(0, math.min(1, ((x-a[1])*dx + (y-a[2])*dy) / math.max(1e-10,dx*dx + dy*dy)))
    if (x-a[1]-dx*t)^2 + (y-a[2]-dy*t)^2 <= (3 + (note.width or 2)/2)^2 then return true end
  end
end

local function cite(s, manual)
  if not s.selection then return warn("Önce metin seçin") end
  s.cite_id = (s.cite_id or 0) + 1
  s.citation = { selection = s.selection, manual = manual, request = s.cite_id }
  if s.info or manual then
    require("nvgui.citations").insert(s, s.citation)
  elseif not h.send_msg(s, { type = "citation", request = s.cite_id }) then warn("Kaynak bilgisi alınamadı") end
end

function M.message(s, msg)
  if s.pending_open then return end
  if msg.type == "selection" and s.mode == "select" and type(msg.text) == "string" and vim.islist(msg.rects) then
    s.selection = msg
    refresh(s)
  elseif msg.type == "draw" and s.mode == "draw" and vim.islist(msg.points) then
    -- Sürüklemesiz tık çizgi değildir.
    if #msg.points < 2 then return end
    add(s, { kind = "draw", page = msg.page, points = msg.points, width = msg.width, color = msg.color })
  elseif msg.type == "erase" and h.is_finite(msg.x) and h.is_finite(msg.y) then
    for i = #s.notes, 1, -1 do
      local note = s.notes[i]
      if note.page == msg.page and hit(note, msg.x, msg.y) then return remove(s, i) end
    end
    warn("Burada not yok")
  elseif msg.type == "citation" and msg.request == s.cite_id and s.citation then
    s.info = msg.info
    require("nvgui.citations").insert(s, s.citation)
  elseif msg.type == "notice" then warn(msg.message)
  elseif msg.type == "reverse" then require("nvgui.synctex").jump(s, msg)
  elseif msg.type == "forward" and msg.request == s.forward_id and type(msg.mark) == "table" then
    s.flash = msg.mark
    s.go(s, msg.mark.page, math.max(0, msg.y - 0.04))
    refresh(s)
    s.flash_timer = s.flash_timer or uv.new_timer()
    s.flash_timer:stop()
    s.flash_timer:start(1000, 0, vim.schedule_wrap(function()
      if s.closed or s.flash ~= msg.mark then return end
      s.flash = nil
      refresh(s)
    end))
  end
end

function M.install(s, map, go, redraw)
  s.map, s.go, s.redraw = map, go, redraw
  s.notes, s.history, s.color, s.width = {}, {}, 1, 2
  sync.notify("canvas_pointer", { buf = s.canvas.buf, drag = false })
  map("v", function() mode(s, "select") end, "metin seç")
  map("D", function() mode(s, "draw") end, "çiz")
  map("H", function()
    local sel = s.selection
    if not sel then return warn("Önce metin seçin") end
    s.selection = nil
    add(s, { kind = "highlight", color = s.color, page = sel.page, rects = sel.rects, text = sel.text })
  end, "vurgula")
  for key, delta in pairs({ ["<lt>"] = -1, [">"] = 1 }) do
    map(key, function() s.width = math.max(1, math.min(20, s.width + delta)) tool(s) end, "çizgi kalınlığı")
  end
  for letter in ("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"):gmatch(".") do
    map("m" .. letter, function() add(s, { kind = "bookmark", key = letter, page = s.page }) end, "yer imi koy")
    map(string.char(96) .. letter, function()
      for _, item in ipairs(s.notes) do if item.key == letter then return go(s, item.page, 0) end end
      warn("Yer imi bulunamadı")
    end, "yer imine git")
  end
  map("M", function() list(s) end, "notlar")
  map("u", function()
    if #s.history > 0 then commit(s, s.history[#s.history], true) else warn("Geri alınacak not yok") end
  end, "geri al")
  for key, action in pairs({ X = "erase", gs = "reverse" }) do
    map(key, function()
      sync.notify("canvas_pointer", { buf = s.canvas.buf, drag = s.mode ~= nil, sample = action })
    end, key == "X" and "notu sil" or "kaynağa git")
  end
  map("c", function() cite(s, false) end, "alıntı ekle")
  map("gc", function() cite(s, true) end, "kaynak seç")
end

function M.escape(s)
  if s.mode then mode(s, nil) return true end
end

return M
