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
local closed = {}

local function refresh()
  local manager = package.loaded["nvgui.manager"]
  if manager then manager.refresh() end
end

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
  if entry.info.signal then lines[#lines + 1] = "Sinyal: " .. entry.info.signal end
  if EXIT_STATES[entry.state:lower()] then lines[#lines + 1] = "r ile yeniden başlat" end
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
  if EXIT_STATES[entry.state:lower()] and type(entry.info.tail) == "string" and entry.info.tail ~= "" then
    lines[#lines + 1] = "Son çıktı:"
    for _, line in ipairs(vim.split(entry.info.tail, "\n", { plain = true })) do
      lines[#lines + 1] = "  " .. line
    end
  end
  for i, line in ipairs(lines) do lines[i] = line:gsub("[%c]", " ") end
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
  if type(argv) ~= "table" or not vim.islist(argv) or #argv == 0 or argv[1] == "" then
    error("nvgui: argv boş olmayan bir dize listesi olmalı", 2)
  end
  local out = {}
  for i = 1, #argv do
    if type(argv[i]) ~= "string" or argv[i]:find("%z") then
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

local function set_buf_name(buf, name)
  if not pcall(vim.api.nvim_buf_set_name, buf, string.format("nvgui://%d/%s", buf, name)) then
    pcall(vim.api.nvim_buf_set_name, buf, string.format("nvgui://%d/surface", buf))
  end
end

--- `hidden`: listelerde görünmeyen, arkada bekleyen surface.
function M.create_proxy(opts)
  if type(opts) ~= "table" then
    error("nvgui: create_proxy tablo bekler", 2)
  end
  if not VALID_KINDS[opts.kind] then
    error("nvgui: geçersiz surface türü: " .. tostring(opts.kind), 2)
  end

  local argv = M.validate_argv(opts.argv)
  local env = opts.env ~= nil and require("nvgui.profiles").env(opts.env) or nil
  local cwd = opts.cwd or vim.fn.getcwd()
  if type(cwd) ~= "string" or cwd:find("%z") then
    error("nvgui: cwd dize olmalı", 2)
  end

  cwd = vim.fn.fnamemodify(cwd, ":p"):gsub("(.+)/$", "%1")
  local raw_name = opts.name or vim.fn.fnamemodify(argv[1], ":t")
  local name = sanitize_name(raw_name)

  local buf = vim.api.nvim_create_buf(true, true)
  vim.bo[buf].buftype = "nofile"
  vim.bo[buf].bufhidden = "hide"
  vim.bo[buf].swapfile = false
  vim.bo[buf].buflisted = not opts.hidden
  vim.bo[buf].filetype = "nvgui"
  vim.bo[buf].modeline = false
  vim.bo[buf].undofile = false

  if not opts.hidden then
    set_buf_name(buf, name)
  end

  local entry = {
    buf = buf,
    kind = opts.kind,
    name = name,
    argv = argv,
    cwd = cwd,
    env = env, profile = opts.profile, extra = opts.extra, generation = 1,
    state = "Initializing",
    hidden = opts.hidden or nil,
    info = {},
    resolution = nil,
    listeners = {},
  }
  surfaces[buf] = entry
  refresh()
  update_buffer_view(entry)
  -- Autocmd içinden ya da noautocmd ile silmede BufWipeout gelmez; bu geri çağrı yine gelir.
  vim.api.nvim_buf_attach(buf, false, {
    on_detach = function()
      vim.schedule(M.sweep)
    end,
  })
  return entry
end

function M.place(buf, placement)
  local p = M.validate_placement(placement)
  local id = sync.to_int(buf)
  if not id or id <= 0 or not vim.api.nvim_buf_is_valid(id) then
    error("nvgui: geçersiz buffer: " .. tostring(buf), 2)
  end
  if p == "vsplit" then
    vim.cmd("vsplit")
  elseif p == "split" then
    vim.cmd("split")
  elseif p == "tab" then
    vim.cmd("tab split")
  end
  local win = vim.api.nvim_get_current_win()
  vim.api.nvim_win_set_buf(win, id)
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
  if out_info.generation and out_info.generation < entry.generation then return false end
  entry.generation = out_info.generation or entry.generation
  if out_info.update then out_info = vim.tbl_extend("force", entry.info, out_info) end
  entry.state = state_str
  entry.info = out_info
  entry.resolution = format_resolution(out_info, entry.resolution)

  update_buffer_view(entry)

  refresh()
  if out_info.update then return true end
  M.emit(id, "state", state_str, out_info)
  if EXIT_STATES[state_str:lower()] or out_info.exited == true then
    M.emit(id, "exit", state_str, out_info)
  end
  return true
end

function M.is_exited(buf)
  local entry = M.get(buf)
  return entry ~= nil and EXIT_STATES[entry.state:lower()] == true
end

function M.map_restart(buf)
  vim.keymap.set("n", "r", function()
    if M.is_exited(buf) then M.restart(buf) end
  end, { buffer = buf, silent = true, desc = "Duran uygulamayı yeniden başlat" })
end

function M.restart(buf)
  local entry = M.get((buf and buf ~= 0) and buf or vim.api.nvim_get_current_buf())
  if entry and not vim.api.nvim_buf_is_valid(entry.buf) then
    M.sweep()
    entry = nil
  end
  if not entry or not sync.is_attached() then
    vim.notify(entry and "nvgui: GUI bağlı değil" or "nvgui: uygulama bulunamadı", vim.log.levels.ERROR)
    return false
  end
  if entry.pending then
    vim.notify("nvgui: uygulama henüz bağlanıyor", vim.log.levels.WARN)
    return false
  end
  if entry.managed then
    vim.notify("nvgui: bu yüzeyi " .. entry.managed .. " yönetiyor, çökerse kendisi yeniden başlatır", vim.log.levels.WARN)
    return false
  end
  if not sync.notify("restart", {
    buf = entry.buf,
    argv = entry.spawn_argv or entry.argv,
    cwd = entry.cwd,
    env = entry.env,
    isolated = require("nvgui.transfer").is_isolated(entry),
  }) then
    vim.notify("nvgui: yeniden başlatma gönderilemedi", vim.log.levels.ERROR)
    return false
  end
  entry.generation = entry.generation + 1
  entry.resolution = nil
  M._on_state(entry.buf, "Initializing", {})
  M.emit(entry.buf, "restart")
  return true
end

function M.log(buf)
  return require("nvgui.manager").log(buf or vim.api.nvim_get_current_buf())
end

function M.closed()
  return vim.deepcopy(closed)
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
  -- Buffer autocmd içinden silinmişse BufWipeout tetiklenmemiştir; GUI de öğrenmeli.
  if surfaces[id] then
    sync.buf_wiped(id)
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
      -- Kancalar kurulu değilse de kayıt kalmasın.
      surfaces[buf] = nil
    end
  end
end

--- Süreç `to` buffer'ına geçti; `from` donuk kareyle kalır.
function M.move(from, to)
  local a, b = surfaces[from], surfaces[to]
  local argv = {}
  -- Yeniden bağlanan GUI süreci eski dosyayla açmasın.
  for _, arg in ipairs(a.argv) do
    if arg == "--" then break end
    argv[#argv + 1] = arg
  end
  b.argv, b.cwd, b.env, b.info, b.state = argv, a.cwd, a.env, a.info, a.state
  b.generation, b.resolution, b.still = a.generation, a.resolution, nil
  a.info, a.state, a.generation, a.still = {}, "Suspended", 1, true
  update_buffer_view(a)
  update_buffer_view(b)
  refresh()
end

function M._on_buf_wiped(buf)
  local id = sync.to_int(buf)
  if id and surfaces[id] then
    if not surfaces[id].hidden then
      table.insert(closed, 1, {buf = id, name = surfaces[id].name, kind = surfaces[id].kind})
      closed[21] = nil
    end
    surfaces[id] = nil
    refresh()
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
  M.sweep()
  local out = {}
  local ids = {}
  for buf in pairs(surfaces) do
    ids[#ids + 1] = buf
  end
  table.sort(ids)
  for i = 1, #ids do
    local entry = surfaces[ids[i]]
    -- Uzak uygulama henüz bağlanıyorsa GUI onu başlatmamalı.
    if not entry.pending and not entry.hidden and not entry.still then
      -- Yeni oturumun nesil sayacı baştan başlar; eskisi yeni durumları reddettirmesin.
      entry.generation = 1
      out[#out + 1] = {
        buf = entry.buf,
        kind = entry.kind,
        argv = copy_list(entry.spawn_argv or entry.argv),
        cwd = entry.cwd,
        env = entry.env,
        isolated = require("nvgui.transfer").is_isolated(entry),
      }
    end
  end
  return out
end

--- `:Nvgui list` ve Lua denetimi için özet liste.
function M.list()
  M.sweep()
  local out = {}
  local ids = {}
  for buf in pairs(surfaces) do
    ids[#ids + 1] = buf
  end
  table.sort(ids)
  for i = 1, #ids do
    local entry = surfaces[ids[i]]
    if not entry.hidden then
      out[#out + 1] = {
        buf = entry.buf,
        kind = entry.kind,
        name = entry.name,
        state = entry.state,
        argv = copy_list(entry.argv),
        cwd = entry.cwd,
        resolution = entry.resolution,
        pid = entry.info.pid,
      }
    end
  end
  return out
end

return M
