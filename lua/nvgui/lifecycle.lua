-- nvgui proxy buffer yaşam döngüsü, durum metni ve dinleyici yönetimi.
local sync = require("nvgui.sync")

local M = {}

local VALID_PLACEMENTS = {
  vsplit = true,
  split = true,
  tab = true,
  current = true,
}

local VALID_KINDS = {
  canvas = true,
  wayland = true,
}

local EXIT_STATES = {
  disconnected = true,
  failed = true,
  exited = true,
  closed = true,
}

local surfaces = {}

local function copy_list(list)
  local out = {}
  for i = 1, #list do
    out[i] = list[i]
  end
  return out
end

local function sanitize_name(raw)
  if type(raw) ~= "string" then
    return "surface"
  end
  local cleaned = raw:gsub("[\r\n%z]", ""):gsub("^/+", "")
  if cleaned == "" then
    return "surface"
  end
  return cleaned
end

local function normalize_state(state, info)
  local out_info = type(info) == "table" and vim.deepcopy(info) or {}
  if type(state) == "string" then
    if info ~= nil and type(info) ~= "table" and out_info.message == nil then
      out_info.message = tostring(info)
    end
    return state, out_info
  end
  if type(state) == "table" then
    local key, val = next(state)
    if type(key) == "string" then
      if val ~= nil and out_info.error == nil and out_info.message == nil then
        out_info.error = tostring(val)
      end
      return key, out_info
    end
  end
  return tostring(state), out_info
end

local function format_resolution(info, fallback)
  local w = info and info.width
  local h = info and info.height
  if type(w) == "number" and type(h) == "number" and w > 0 and h > 0 then
    return string.format("%dx%d", math.floor(w), math.floor(h))
  end
  return fallback
end

local function render_lines(entry)
  local cmd = table.concat(entry.argv, " ")
  local state_line = entry.state
  local detail = entry.info and (entry.info.error or entry.info.message)
  if detail and tostring(detail) ~= "" then
    state_line = state_line .. " (" .. tostring(detail) .. ")"
  end

  local lines = {
    string.format("[nvgui %s] %s", entry.kind, entry.name),
    "Uygulama: " .. cmd,
    "Durum:    " .. state_line,
    "Çözünürlük: " .. (entry.resolution or "bilinmiyor"),
  }
  if entry.info and entry.info.code ~= nil then
    lines[#lines + 1] = "Çıkış:    " .. tostring(entry.info.code)
  end
  if entry.cwd and entry.cwd ~= "" then
    lines[#lines + 1] = "Dizin:    " .. entry.cwd
  end
  if entry.host then
    lines[#lines + 1] = "Sunucu:   " .. entry.host
  end
  if entry.remote_cwd then
    lines[#lines + 1] = "Dizin:    " .. entry.remote_cwd
  end
  if entry.first_window_ms then
    lines[#lines + 1] = "İlk pencere: " .. entry.first_window_ms .. " ms"
  end
  return lines
end

local function update_buffer_view(entry)
  local buf = entry.buf
  if not vim.api.nvim_buf_is_valid(buf) then
    return
  end

  vim.b[buf].nvgui = {
    kind = entry.kind,
    state = entry.state,
    argv = copy_list(entry.argv),
  }

  -- Uzak argümanlar yeni satır içerebilir.
  local lines = vim.tbl_map(function(line)
    return (line:gsub("\n", "\\n"))
  end, render_lines(entry))
  local ok = pcall(function()
    vim.bo[buf].modifiable = true
    vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
    vim.bo[buf].modified = false
    vim.bo[buf].modifiable = false
  end)
  if not ok then
    pcall(function()
      vim.bo[buf].modifiable = false
    end)
  end
end

function M.validate_argv(argv)
  if type(argv) ~= "table" or #argv == 0 then
    error("nvgui: argv boş olmayan bir dize listesi olmalı", 2)
  end
  local out = {}
  for i = 1, #argv do
    if type(argv[i]) ~= "string" then
      error("nvgui: argv[" .. tostring(i) .. "] dize olmalı", 2)
    end
    out[i] = argv[i]
  end
  return out
end

function M.validate_placement(placement)
  local p = placement or "vsplit"
  if not VALID_PLACEMENTS[p] then
    error("nvgui: geçersiz placement: " .. tostring(p), 2)
  end
  return p
end

function M.create_proxy(opts)
  if type(opts) ~= "table" then
    error("nvgui: create_proxy tablo bekler", 2)
  end
  if not VALID_KINDS[opts.kind] then
    error("nvgui: geçersiz surface türü: " .. tostring(opts.kind), 2)
  end

  local argv = M.validate_argv(opts.argv)
  local cwd = opts.cwd or vim.fn.getcwd()
  if type(cwd) ~= "string" then
    error("nvgui: cwd dize olmalı", 2)
  end

  local raw_name = opts.name or vim.fn.fnamemodify(argv[1], ":t")
  local name = sanitize_name(raw_name)

  local buf = vim.api.nvim_create_buf(true, true)
  vim.bo[buf].buftype = "nofile"
  vim.bo[buf].bufhidden = "hide"
  vim.bo[buf].swapfile = false
  vim.bo[buf].buflisted = true
  vim.bo[buf].filetype = "nvgui"
  vim.bo[buf].modeline = false
  vim.bo[buf].undofile = false

  local buf_name = string.format("nvgui://%d/%s", buf, name)
  if not pcall(vim.api.nvim_buf_set_name, buf, buf_name) then
    pcall(vim.api.nvim_buf_set_name, buf, string.format("nvgui://%d/surface", buf))
  end

  local entry = {
    buf = buf,
    kind = opts.kind,
    name = name,
    argv = argv,
    cwd = cwd,
    state = "Initializing",
    info = {},
    resolution = nil,
    listeners = {},
  }
  surfaces[buf] = entry
  update_buffer_view(entry)
  return entry
end

function M.place(buf, placement)
  local p = M.validate_placement(placement)
  if p == "vsplit" then
    vim.cmd("vsplit")
  elseif p == "split" then
    vim.cmd("split")
  elseif p == "tab" then
    vim.cmd("tab split")
  end
  local win = vim.api.nvim_get_current_win()
  vim.api.nvim_win_set_buf(win, buf)
  return win
end

function M.on(buf, event, fn)
  local id = sync.to_int(buf)
  local entry = id and surfaces[id]
  if not entry then
    error("nvgui: bilinmeyen surface buffer: " .. tostring(buf), 2)
  end
  if type(event) ~= "string" then
    error("nvgui: olay adı dize olmalı", 2)
  end
  if type(fn) ~= "function" then
    error("nvgui: dinleyici fonksiyon olmalı", 2)
  end
  local list = entry.listeners[event]
  if not list then
    list = {}
    entry.listeners[event] = list
  end
  list[#list + 1] = fn
end

function M.emit(buf, event, ...)
  local id = sync.to_int(buf)
  local entry = id and surfaces[id]
  if not entry then
    return
  end
  local list = entry.listeners[event]
  if not list or #list == 0 then
    return
  end
  local snapshot = copy_list(list)
  for i = 1, #snapshot do
    local ok, err = pcall(snapshot[i], ...)
    if not ok then
      vim.schedule(function()
        vim.notify("nvgui: dinleyici hatası (" .. event .. "): " .. tostring(err), vim.log.levels.ERROR)
      end)
    end
  end
end

--- Görünümü yeniler; `message` verilirse durum satırının nedeni olur.
function M.annotate(buf, message)
  local entry = M.get(buf)
  if not entry then
    return
  end
  if message then
    entry.info.message = message
  end
  update_buffer_view(entry)
end

--- GUI tarafından surface durumu değiştiğinde çağrılır.
function M._on_state(buf, state, info)
  local id = sync.to_int(buf)
  local entry = id and surfaces[id]
  if not entry then
    return false
  end

  local state_str, out_info = normalize_state(state, info)
  entry.state = state_str
  entry.info = out_info
  entry.resolution = format_resolution(out_info, entry.resolution)

  update_buffer_view(entry)

  M.emit(id, "state", state_str, out_info)
  if EXIT_STATES[state_str:lower()] or out_info.exited == true then
    M.emit(id, "exit", state_str, out_info)
  end
  return true
end

function M.close(buf)
  local id = sync.to_int(buf)
  if not id then
    return false
  end
  if vim.api.nvim_buf_is_valid(id) then
    local ok = pcall(vim.api.nvim_buf_delete, id, { force = true })
    M.sweep()
    return ok
  end
  if surfaces[id] then
    M._on_buf_wiped(id)
    return true
  end
  return false
end

--- Silinmiş proxy buffer'ları GUI'ye bildirir. Autocmd içinden silinen buffer için
--- BufWipeout tetiklenmez (autocmd'ler iç içe çalışmaz); süreç sahipsiz kalmasın.
function M.sweep()
  for buf in pairs(surfaces) do
    if not vim.api.nvim_buf_is_valid(buf) then
      sync.buf_wiped(buf)
    end
  end
end

function M._on_buf_wiped(buf)
  local id = sync.to_int(buf)
  if id then
    surfaces[id] = nil
  end
end

function M.get(buf)
  local id = sync.to_int(buf)
  if not id then
    return nil
  end
  return surfaces[id]
end

function M.is_proxy(buf)
  return M.get(buf) ~= nil
end

--- `_attach` cevabı için `{buf, kind, argv, cwd}` listesi (buf'a göre sıralı).
function M.get_surfaces()
  local out = {}
  local ids = {}
  for buf in pairs(surfaces) do
    if vim.api.nvim_buf_is_valid(buf) then
      ids[#ids + 1] = buf
    else
      surfaces[buf] = nil
    end
  end
  table.sort(ids)
  for i = 1, #ids do
    local entry = surfaces[ids[i]]
    -- Uzak uygulama henüz bağlanıyorsa GUI onu başlatmamalı.
    if not entry.pending then
      out[#out + 1] = {
        buf = entry.buf,
        kind = entry.kind,
        argv = copy_list(entry.spawn_argv or entry.argv),
        cwd = entry.cwd,
      }
    end
  end
  return out
end

--- `:Nvgui list` ve Lua denetimi için özet liste.
function M.list()
  local out = {}
  local ids = {}
  for buf in pairs(surfaces) do
    if vim.api.nvim_buf_is_valid(buf) then
      ids[#ids + 1] = buf
    else
      surfaces[buf] = nil
    end
  end
  table.sort(ids)
  for i = 1, #ids do
    local entry = surfaces[ids[i]]
    out[i] = {
      buf = entry.buf,
      kind = entry.kind,
      name = entry.name,
      state = entry.state,
      argv = copy_list(entry.argv),
      cwd = entry.cwd,
      resolution = entry.resolution,
    }
  end
  return out
end

return M
