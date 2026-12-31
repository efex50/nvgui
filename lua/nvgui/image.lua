-- Resim görüntüleyici Lua eklentisi (`:Nvgui image [dosya]` ve `image.attach`).
local canvas = require("nvgui.canvas")
local sync = require("nvgui.sync")

local M = {}

local NS = vim.api.nvim_create_namespace("nvgui_image")
local AUTO_OPEN_GROUP = "nvgui_image_auto_open"
local MAX_WINBAR_ERR = 200
local MAX_VIRT_ERR = 500

local SUPPORTED_EXTS = {
  png = true,
  jpg = true,
  jpeg = true,
  webp = true,
  gif = true,
  bmp = true,
  svg = true,
}

-- SVG metin olarak açılır; yalnızca `:Nvgui image` veya açık `attach` ile önizlenir.
local AUTO_OPEN_EXCLUDED = {
  svg = true,
}

local config = {
  auto_open = true,
  wrap = true,
  telescope = true,
  cmd = "nvgui-image",
}

local sessions = {}
local auto_open_ready = false

local function notify_err(msg)
  vim.notify("nvgui image: " .. msg, vim.log.levels.ERROR)
end

local function is_finite(x)
  return type(x) == "number" and x == x and x ~= math.huge and x ~= -math.huge
end

local function normalize_path(path)
  if type(path) ~= "string" or path == "" then
    return nil
  end
  return vim.fn.fnamemodify(path, ":p")
end

local function ext_of(path)
  if type(path) ~= "string" or path == "" then
    return ""
  end
  return vim.fn.fnamemodify(path, ":e"):lower()
end

local function is_auto_open_path(path)
  local ext = ext_of(path)
  return SUPPORTED_EXTS[ext] == true and not AUTO_OPEN_EXCLUDED[ext]
end

-- Etiketler ve dosya adları bozuk UTF-8 veya denetim karakterleri içerebilir.
function M.clean_text(raw, limit)
  local text = tostring(raw or ""):gsub("%c+", " ")
  local chars = vim.fn.str2list(vim.fn.strcharpart(text, 0, limit), true)
  for i, c in ipairs(chars) do
    if c < 32 or (c >= 127 and c <= 159) or c == 0x2028 or c == 0x2029 then
      chars[i] = 32
    elseif (c >= 0xD800 and c <= 0xDFFF) or c > 0x10FFFF then
      chars[i] = 0xFFFD
    end
  end
  return vim.trim(vim.fn.list2str(chars, true))
end

local function sanitize_text(raw, max_len)
  local limit = max_len or MAX_VIRT_ERR
  local text = M.clean_text(raw, limit + 1)
  if vim.fn.strchars(text) > limit then
    return vim.fn.strcharpart(text, 0, limit - 3) .. "..."
  end
  return text ~= "" and text or "bilinmeyen hata"
end

local function escape_winbar(text)
  return (tostring(text or ""):gsub("%%", "%%%%"))
end

local function bin_exists(cmd)
  if type(cmd) ~= "string" or cmd == "" then
    return false
  end
  if vim.fn.executable(cmd) == 1 then
    return true
  end
  -- Kurulu düzen (`<prefix>/share/nvgui/lua/nvgui` -> `<prefix>/bin/<cmd>`).
  if not cmd:find("/", 1, true) then
    local src = debug.getinfo(1, "S").source
    if type(src) == "string" and vim.startswith(src, "@") then
      local this_dir = vim.fn.fnamemodify(src:sub(2), ":p:h")
      if this_dir:match("/share/nvgui/lua/nvgui$") then
        local prefix = vim.fn.fnamemodify(this_dir, ":h:h:h:h")
        if vim.fn.executable(prefix .. "/bin/" .. cmd) == 1 then
          return true
        end
      end
    end
  end
  return false
end

local function format_winbar(session)
  -- Video karesi ya da kapak: dosyanın kendisi değil, neyin önizlendiği yazılır.
  if session.label and not session.error then
    return escape_winbar(sanitize_text(session.label))
  end
  local parts = {}
  local name = vim.fn.fnamemodify(session.path or "", ":t")
  if name == "" then
    name = "image"
  end
  parts[#parts + 1] = (session.position and session.position .. " " or "") .. escape_winbar(sanitize_text(name))

  if session.error then
    local short = sanitize_text(session.error, MAX_WINBAR_ERR)
    parts[#parts + 1] = "[Hata: " .. escape_winbar(short) .. "]"
    return table.concat(parts, "  ")
  end

  local meta = session.meta
  if meta and meta.width and meta.height then
    parts[#parts + 1] = string.format("%dx%d", meta.width, meta.height)
  end

  local view = session.view
  local scale = view and (view.scale or view.zoom) or nil
  if scale and scale > 0 then
    parts[#parts + 1] = string.format("%d%%%%", math.floor(scale * 100 + 0.5))
  end

  if meta and meta.frames and meta.frames > 1 then
    parts[#parts + 1] = string.format("%d kare", meta.frames)
  end

  return table.concat(parts, "  ")
end

local function is_showing_canvas(session)
  return session.win
    and vim.api.nvim_win_is_valid(session.win)
    and session.canvas
    and vim.api.nvim_buf_is_valid(session.canvas.buf)
    and vim.api.nvim_win_get_buf(session.win) == session.canvas.buf
end

local function apply_winbar(session)
  if not is_showing_canvas(session) then
    return
  end
  if not session.winbar_active then
    -- Bir kez okunur: tuvale dönünce pencerede kendi eski başlığımız durur.
    if session.orig_winbar == nil then
      local ok, prev = pcall(function()
        return vim.wo[session.win].winbar
      end)
      session.orig_winbar = ok and prev or ""
    end
    session.winbar_active = true
  end
  pcall(function()
    vim.wo[session.win][0].winbar = format_winbar(session)
  end)
end

local function restore_winbar(session)
  if not session.winbar_active then
    return
  end
  session.winbar_active = false
  session.last_winbar = nil
  if session.win and vim.api.nvim_win_is_valid(session.win) then
    pcall(function()
      vim.wo[session.win][0].winbar = session.orig_winbar or ""
    end)
  end
end

local function clear_error(session)
  session.error = nil
  if session.canvas and vim.api.nvim_buf_is_valid(session.canvas.buf) then
    pcall(vim.api.nvim_buf_clear_namespace, session.canvas.buf, NS, 0, -1)
  end
end

local function set_error(session, raw_msg)
  local clean = sanitize_text(raw_msg, MAX_VIRT_ERR)
  session.error = clean
  if session.canvas and vim.api.nvim_buf_is_valid(session.canvas.buf) then
    local buf = session.canvas.buf
    pcall(vim.api.nvim_buf_clear_namespace, buf, NS, 0, -1)
    pcall(vim.api.nvim_buf_set_extmark, buf, NS, 0, 0, {
      virt_text = { { "Hata: " .. clean, "ErrorMsg" } },
      virt_text_pos = "eol",
    })
  end
  apply_winbar(session)
end

local function send_msg(session, tbl)
  if session.closed or not session.canvas or not vim.api.nvim_buf_is_valid(session.canvas.buf) then
    return false
  end
  local ok, encoded = pcall(vim.mpack.encode, tbl)
  if not ok then
    return false
  end
  return session.canvas:send(encoded)
end

local function send_open(session, abs_path, label)
  clear_error(session)
  if session.source then require("nvgui.svg").stop(session) end
  session.scanning, session.delta, session.position = nil, 0, nil
  session.label = label
  session.last_id = session.last_id + 1
  session.path = abs_path
  session.meta = nil
  session.view = nil
  apply_winbar(session)
  -- Yeni resim sığdırılmış açılır.
  session.canvas:reset(session.win)
  return send_msg(session, {
    type = "open",
    path = abs_path,
    id = session.last_id,
  })
end

local function gallery(session, delta)
  require("nvgui.gallery").move(session, delta, config.wrap, SUPPORTED_EXTS, function(path, label, prev, next_path)
    local pending = session.delta
    if path ~= session.path then
      if not send_open(session, path) then return set_error(session, "resim isteği gönderilemedi") end
      session.delta = pending
    end
    session.position = label
    apply_winbar(session)
    if pending == 0 and not send_msg(session, { type = "prefetch", id = session.last_id, prev = prev, next = next_path }) then
      set_error(session, "ön yükleme isteği gönderilemedi")
    end
  end)
end

function M.move(delta)
  local s = sessions[vim.api.nvim_get_current_win()]
  if not s or not is_showing_canvas(s) or s.dead or s.source then
    return notify_err("resim görüntüleyicisi açık değil")
  end
  gallery(s, delta)
end

local function has_canvas_keymap(buf, opts)
  local has_map = opts and opts.keymaps
  if has_map == nil then
    local map = vim.api.nvim_buf_call(buf, function()
      return vim.fn.maparg("=", "n", false, true)
    end)
    has_map = map.buffer == 1
  end
  return has_map == true
end

local function protect_raw_buf(buf)
  vim.bo[buf].buftype = "nofile"
  vim.bo[buf].swapfile = false
  vim.bo[buf].modifiable = false
  vim.bo[buf].readonly = true
  vim.bo[buf].modified = false
  vim.bo[buf].buflisted = false
end

-- `0` ve `=` canvas'ın kendi sığdırma tuşlarıdır; burada yalnızca `1` (%100) eklenir.
-- Ölçeğin tek sahibi canvas viewport'udur, bu yüzden üreticiye ayrıca mesaj gitmez.
local function install_image_keymaps(session, opts)
  local buf = session.canvas.buf
  if not has_canvas_keymap(buf, opts) then
    return
  end
  for key, step in pairs({ ["]"] = 1, ["["] = -1, n = 1, p = -1 }) do
    vim.keymap.set("n", key, function() M.move(step * vim.v.count1) end,
      { buffer = buf, silent = true, nowait = true, desc = "nvgui image: dizinde gez" })
  end
  vim.keymap.set("n", "1", function()
    local view = session.view
    if view and view.zoom and view.scale then
      session.canvas:zoom(view.zoom / view.scale)
    end
  end, {
    buffer = buf,
    silent = true,
    nowait = true,
    desc = "nvgui image: gerçek boyut (%100)",
  })
  vim.keymap.set("n", "y", function()
    if session.path and not session.error and sync.notify("transfer", { op = "image", buf = buf, path = session.path }) then
      vim.notify("nvgui image: resim panoya kopyalanıyor", vim.log.levels.INFO)
    end
  end, {
    buffer = buf,
    silent = true,
    nowait = true,
    desc = "nvgui image: resmi panoya kopyala",
  })
end

local function on_message(session, data)
  if session.closed or type(data) ~= "string" then
    return
  end
  local ok, msg = pcall(vim.mpack.decode, data)
  if not ok or type(msg) ~= "table" then
    return
  end

  local kind = msg.type
  if kind == "loaded" then
    local id = sync.to_int(msg.id)
    if not id or id ~= session.last_id then
      return
    end
    if type(msg.path) == "string" and msg.path ~= "" then
      session.path = msg.path
    end
    local w = is_finite(msg.width) and msg.width > 0 and math.floor(msg.width) or nil
    local h = is_finite(msg.height) and msg.height > 0 and math.floor(msg.height) or nil
    local frames = is_finite(msg.frames) and msg.frames > 0 and math.floor(msg.frames) or nil
    local ms = is_finite(msg.ms) and msg.ms >= 0 and msg.ms or nil
    session.meta = {
      width = w,
      height = h,
      format = type(msg.format) == "string" and msg.format or nil,
      frames = frames,
      ms = ms,
    }
    clear_error(session)
    apply_winbar(session)
  elseif kind == "error" then
    local id = sync.to_int(msg.id)
    if not id or id ~= session.last_id then
      return
    end
    if type(msg.path) == "string" and msg.path ~= "" then
      session.path = msg.path
    end
    if not session.source then session.meta = nil end
    set_error(session, msg.message)
  elseif kind == "view" then
    local zoom = is_finite(msg.zoom) and msg.zoom > 0 and msg.zoom or nil
    local scale = is_finite(msg.scale) and msg.scale > 0 and msg.scale or nil
    local fit = nil
    if type(msg.fit) == "boolean" or (is_finite(msg.fit) and msg.fit > 0) then
      fit = msg.fit
    end
    session.view = {
      zoom = zoom,
      fit = fit,
      scale = scale,
    }
    apply_winbar(session)
  end
end

local function cleanup_session(session, close_canvas, defer_close)
  if session.closed then
    return
  end
  if session.source then require("nvgui.svg").stop(session) end
  session.closed = true
  if sessions[session.win] == session then
    sessions[session.win] = nil
  end

  if session.augroup then
    pcall(vim.api.nvim_del_augroup_by_id, session.augroup)
    session.augroup = nil
  end

  clear_error(session)
  restore_winbar(session)

  if close_canvas and session.canvas and vim.api.nvim_buf_is_valid(session.canvas.buf) then
    local cv = session.canvas
    local function do_close()
      if vim.api.nvim_buf_is_valid(cv.buf) then
        return cv:close()
      end
      return true
    end
    if defer_close then
      vim.schedule(do_close)
    elseif not do_close() then
      vim.schedule(do_close)
    end
  end
end

local function auto_open(buf)
  if not sync.is_attached() or not config.auto_open or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  if vim.bo[buf].buftype ~= "" then
    return
  end
  local abs_path = normalize_path(vim.api.nvim_buf_get_name(buf))
  if not abs_path or not is_auto_open_path(abs_path) or not M.available() then
    return
  end
  local cur_win = vim.api.nvim_get_current_win()
  local win = vim.api.nvim_win_get_buf(cur_win) == buf and cur_win or vim.fn.bufwinid(buf)
  if win <= 0 then
    return
  end

  -- Ham dosya buffer'ını koru: `:w` / `:w!` diskteki resmi asla ezmesin.
  protect_raw_buf(buf)

  if M.attach(win, abs_path) then
    vim.schedule(function()
      if vim.api.nvim_buf_is_valid(buf) and vim.fn.bufwinid(buf) == -1 then
        pcall(vim.api.nvim_buf_delete, buf, { force = true })
      end
    end)
  end
end

local function setup_auto_open()
  if auto_open_ready then
    return
  end
  auto_open_ready = true

  vim.api.nvim_create_autocmd("BufReadPost", {
    group = vim.api.nvim_create_augroup(AUTO_OPEN_GROUP, { clear = true }),
    callback = function(ev)
      auto_open(ev.buf)
    end,
  })
end

--- GUI bağlandığında, ondan önce okunmuş görünür resimleri açar (`nvgui resim.png`).
function M._on_attach()
  for _, win in ipairs(vim.api.nvim_list_wins()) do
    if vim.api.nvim_win_is_valid(win) then
      auto_open(vim.api.nvim_win_get_buf(win))
    end
  end
end

function M.setup(opts)
  if opts ~= nil and type(opts) ~= "table" then
    error("nvgui image: setup() tablo argümanı bekler", 2)
  end
  opts = opts or {}
  if opts.wrap ~= nil then config.wrap = opts.wrap == true end
  if opts.auto_open ~= nil then
    config.auto_open = opts.auto_open == true
  end
  if opts.telescope ~= nil then
    config.telescope = opts.telescope == true
  end
  if opts.cmd ~= nil and type(opts.cmd) == "string" and opts.cmd ~= "" then
    config.cmd = opts.cmd
  end
  setup_auto_open()
  return M
end

function M.get_config()
  return vim.deepcopy(config)
end

function M.supported(path)
  return SUPPORTED_EXTS[ext_of(path)] == true
end

function M.available()
  if not sync.is_attached() then
    return false
  end
  return bin_exists(config.cmd)
end

function M.workspace(win)
  local s = sessions[win]
  if s and not s.closed and vim.api.nvim_win_get_buf(win) == s.canvas.buf then
    return { kind = "image", path = s.path, zoom = s.canvas:view(win).zoom, page = s.page }
  end
end

function M.attach(win, path, opts)
  opts = opts or {}
  if not sync.is_attached() then
    notify_err("GUI bağlı değil")
    return nil
  end
  if type(win) ~= "number" or not vim.api.nvim_win_is_valid(win) then
    notify_err("geçersiz pencere: " .. tostring(win))
    return nil
  end
  local abs_path = normalize_path(path)
  if not abs_path then
    notify_err("geçerli bir dosya yolu gerekli")
    return nil
  end

  local existing = sessions[win]
  if existing and existing.dead then
    -- Yeni tuval yerleşmeden eskisini silmek kayan pencereyi kapatır.
    cleanup_session(existing, true, true)
    existing = nil
  end
  if existing and not existing.closed and existing.canvas and vim.api.nvim_buf_is_valid(existing.canvas.buf) then
    if vim.api.nvim_win_get_buf(win) ~= existing.canvas.buf then
      pcall(vim.api.nvim_win_set_buf, win, existing.canvas.buf)
      sync.sync_wins()
    end
    send_open(existing, abs_path, opts.label)
    if not opts.label and vim.api.nvim_win_get_config(win).relative == "" then gallery(existing, 0) end
    return existing.handle
  end

  local cmd = (type(opts.cmd) == "string" and opts.cmd ~= "") and opts.cmd or config.cmd
  local name = vim.fn.fnamemodify(abs_path, ":t")
  local cwd = opts.cwd or vim.fn.fnamemodify(abs_path, ":h")

  local cv_or_err
  local ok = pcall(function()
    vim.api.nvim_win_call(win, function()
      cv_or_err = canvas.new({
        argv = { cmd },
        name = name,
        placement = "current",
        cwd = cwd,
      })
    end)
  end)
  if not ok or not cv_or_err then
    notify_err(tostring(cv_or_err or "canvas oluşturulamadı"))
    return nil
  end

  local cv = cv_or_err
  local session = {
    win = win,
    canvas = cv,
    path = abs_path,
    last_id = 0,
    meta = nil,
    view = nil,
    error = nil,
    winbar_active = false,
    closed = false,
    augroup = nil,
    handle = nil,
  }

  local handle = {
    buf = cv.buf,
  }
  function handle:set(next_path)
    if session.closed or session.dead then
      return false
    end
    local next_abs = normalize_path(next_path)
    if not next_abs then
      return false
    end
    if session.win and vim.api.nvim_win_is_valid(session.win) then
      if vim.api.nvim_win_get_buf(session.win) ~= cv.buf then
        pcall(vim.api.nvim_win_set_buf, session.win, cv.buf)
        sync.sync_wins()
      end
    end
    return send_open(session, next_abs)
  end
  function handle:close()
    cleanup_session(session, true, false)
  end
  session.handle = handle
  sessions[win] = session

  install_image_keymaps(session, opts)

  cv:on("message", function(data)
    on_message(session, data)
  end)
  cv:on("state", function(state, info)
    if session.closed then
      return
    end
    if type(state) == "string" and state:lower() == "failed" then
      local detail = info and (info.error or info.message) or "üretici başlatılamadı"
      set_error(session, detail)
    end
  end)
  cv:on("exit", function(state, info)
    if session.closed then
      return
    end
    local failed = type(state) == "string" and state:lower() == "failed"
    local bad_code = info and type(info.code) == "number" and info.code ~= 0
    if failed or bad_code then
      local detail = (info and (info.error or info.message)) or state
      set_error(session, detail)
    end
    if session.source then require("nvgui.svg").stop(session) end
    session.dead = true
    if is_showing_canvas(session) then
      -- Hata okunsun, pencere başka bir buffer'a geçince tuval silinsin.
      vim.bo[cv.buf].bufhidden = "wipe"
    else
      cleanup_session(session, true, true)
    end
  end)

  local augroup = vim.api.nvim_create_augroup("nvgui_image_win_" .. win, { clear = true })
  session.augroup = augroup

  vim.api.nvim_create_autocmd("WinClosed", {
    group = augroup,
    callback = function(ev)
      if tonumber(ev.match) == session.win then
        cleanup_session(session, true, false)
      end
    end,
  })

  vim.api.nvim_create_autocmd("BufWipeout", {
    group = augroup,
    buffer = cv.buf,
    callback = function()
      cleanup_session(session, false, false)
    end,
  })

  vim.api.nvim_create_autocmd("BufWinEnter", {
    group = augroup,
    callback = function()
      if session.closed then
        return
      end
      if is_showing_canvas(session) then
        apply_winbar(session)
      else
        restore_winbar(session)
      end
    end,
  })

  vim.api.nvim_create_autocmd("VimLeavePre", {
    group = augroup,
    callback = function() cleanup_session(session, true, false) end,
  })
  require("nvgui.lifecycle").on(cv.buf, "restart", function()
    if not session.closed then
      session.dead = false
      vim.bo[cv.buf].bufhidden = "hide"
      if session.on_restart then session.on_restart() else send_open(session, session.path, session.label) end
    end
  end)
  if opts.source then
    require("nvgui.svg").watch(session, opts.source, send_msg, set_error)
  else
    send_open(session, abs_path, opts.label)
    if not opts.label and vim.api.nvim_win_get_config(win).relative == "" then gallery(session, 0) end
  end
  if opts.zoom then cv:zoom(opts.zoom, win) end
  return handle
end

--- `win` içinde gösterilen dosya.
function M.path(win)
  return sessions[win] and sessions[win].path
end

function M.open(path, opts)
  local target = path
  if target == nil or target == "" then
    target = vim.api.nvim_buf_get_name(vim.api.nvim_get_current_buf())
  end
  local abs_path = normalize_path(target)
  if not abs_path then
    notify_err("kullanım: :Nvgui image <dosya>")
    return nil
  end
  if not M.supported(abs_path) then
    local ext = ext_of(abs_path)
    notify_err("desteklenmeyen resim uzantısı: " .. (ext ~= "" and ext or "(uzantı yok)"))
    return nil
  end
  if not sync.is_attached() then
    notify_err("GUI bağlı değil")
    return nil
  end
  return M.attach(vim.api.nvim_get_current_win(), abs_path, opts)
end

--- Pencere açmadan gizli resim kaynağı oluşturur (gömülü yüzeyler için).
function M.source(path, opts)
  opts = opts or {}
  if not sync.is_attached() then
    return nil, "GUI bağlı değil"
  end
  local abs_path = normalize_path(path)
  if not abs_path then
    return nil, "geçerli bir dosya yolu gerekli"
  end
  local cmd = (type(opts.cmd) == "string" and opts.cmd ~= "") and opts.cmd or config.cmd
  if not bin_exists(cmd) then
    return nil, cmd .. " bulunamadı"
  end
  local name = vim.fn.fnamemodify(abs_path, ":t")
  local cwd = opts.cwd or vim.fn.fnamemodify(abs_path, ":h")
  local argv = { cmd }
  if opts.background then
    vim.list_extend(argv, { "--background", opts.background })
  end
  local ok, cv = pcall(canvas.new, {
    argv = argv,
    name = name,
    placement = "hidden",
    hidden = true,
    cwd = cwd,
  })
  if not ok or not cv then
    return nil, tostring(cv or "canvas oluşturulamadı")
  end
  if vim.api.nvim_buf_is_valid(cv.buf) then
    vim.bo[cv.buf].buflisted = false
  end

  local session = {
    canvas = cv,
    path = abs_path,
    last_id = 0,
    closed = false,
    dead = false,
  }
  local function report_err(msg)
    if type(opts.on_error) == "function" then
      pcall(opts.on_error, tostring(msg or "resim hatası"))
    end
  end
  local function open_path(target_abs)
    session.last_id = session.last_id + 1
    session.path = target_abs
    return send_msg(session, {
      type = "open",
      path = target_abs,
      id = session.last_id,
    })
  end

  cv:on("message", function(data)
    if session.closed or type(data) ~= "string" then
      return
    end
    local dec_ok, msg = pcall(vim.mpack.decode, data)
    if not dec_ok or type(msg) ~= "table" then
      return
    end
    if msg.type == "loaded" then
      local id = sync.to_int(msg.id)
      if id and id == session.last_id and type(opts.on_loaded) == "function" then
        pcall(opts.on_loaded, msg)
      end
    elseif msg.type == "error" then
      local id = sync.to_int(msg.id)
      if id and id == session.last_id then
        report_err(msg.message)
      end
    end
  end)
  cv:on("state", function(state, info)
    if session.closed then
      return
    end
    if type(state) == "string" and state:lower() == "failed" then
      session.dead = true
      report_err(info and (info.error or info.message) or "üretici başlatılamadı")
    end
  end)
  cv:on("exit", function(state, info)
    if session.closed then
      return
    end
    session.dead = true
    local failed = type(state) == "string" and state:lower() == "failed"
    local bad_code = info and type(info.code) == "number" and info.code ~= 0
    if failed or bad_code then
      report_err((info and (info.error or info.message)) or state)
    end
  end)

  local handle = {
    buf = cv.buf,
    canvas = cv,
  }
  function handle:set(next_path)
    if session.closed or session.dead or not vim.api.nvim_buf_is_valid(cv.buf) then
      return false
    end
    local next_abs = normalize_path(next_path)
    if not next_abs then
      return false
    end
    return open_path(next_abs)
  end
  function handle:close()
    if session.closed then
      return
    end
    session.closed = true
    if vim.api.nvim_buf_is_valid(cv.buf) then
      cv:close()
    end
  end

  if not open_path(abs_path) then
    handle:close()
    return nil, "resim isteği gönderilemedi"
  end
  return handle
end

M._helpers = {
  is_finite = is_finite,
  normalize_path = normalize_path,
  ext_of = ext_of,
  sanitize_text = sanitize_text,
  escape_winbar = escape_winbar,
  bin_exists = bin_exists,
  is_showing_canvas = is_showing_canvas,
  restore_winbar = restore_winbar,
  send_msg = send_msg,
  has_canvas_keymap = has_canvas_keymap,
  protect_raw_buf = protect_raw_buf,
}

setup_auto_open()

return M