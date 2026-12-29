-- PDF görüntüleyici Lua eklentisi (`:Nvgui pdf [dosya]` ve `pdf.attach`).
local canvas = require("nvgui.canvas")
local image = require("nvgui.image")
local sync = require("nvgui.sync")

local M = {}

local uv = vim.uv or vim.loop
local h = image._helpers

local NS = vim.api.nvim_create_namespace("nvgui_pdf")
local AUTOCMD_GROUP = "nvgui_pdf_global"
local PAGE_STEP = 600
local RELOAD_DEBOUNCE_MS = 200
local MAX_REMEMBER_ENTRIES = 500
local MAX_PASSWORD_ATTEMPTS = 3
local MAX_WINBAR_ERR = 200
local MAX_VIRT_ERR = 500
local MAX_WINBAR_QUERY = 40
local DIR_MODE = tonumber("700", 8)
local FILE_MODE = tonumber("600", 8)

local HELP_LINES = {
  "nvgui pdf tuşları:",
  "  h/j/k/l, oklar          kaydır",
  "  <C-d>/<C-u>             yarım ekran aşağı/yukarı",
  "  <C-f>/<C-b>, <Space>/<S-Space>  ekran aşağı/yukarı",
  "  gg, [sayı]G             ilk/belirtilen sayfaya git (sayısız G: son)",
  "  J / K                   sonraki / önceki sayfa",
  "  + / -, 0 / =            yakınlaştır / uzaklaştır, sığdır",
  "  /, n / N, <Esc>         ara, sonraki/önceki eşleşme, aramayı temizle",
  "  o                       içindekiler",
  "  f                       sayfadaki bağlantılar",
  "  t / yy                  sayfa metni / sayfa metnini kayda yaz",
  "  r / q / g?              yeniden yükle / kapat / yardım",
  "  v / D, <Esc>            metin seçme / çizim kipi, çık (1-4 renk, </> kalınlık)",
  "  H / y                   seçimi vurgula / kopyala",
  "  c / gc                  seçimi alıntıla / kaynağı elle seç",
  "  m{harf} / `{harf}, M    yer imi koy / git, notlar listesi (dd siler)",
  "  X / u                   imleç altındaki notu sil / geri al",
  "  Ctrl+tık, gs            LaTeX kaynağına git (SyncTeX)",
}

local config = {
  cmd = "nvgui-pdf",
  auto_open = true,
  telescope = true,
  remember = true,
  reload = true,
}

local sessions = {}
local autocmds_ready = false
local remember_store = nil
local remember_seq = {}
local remember_path = nil
local remember_dirty = false
local seq_counter = 0
local last_edit_win = nil
local save_counter = 0

local function notify_err(msg)
  vim.notify("nvgui pdf: " .. msg, vim.log.levels.ERROR)
end

local function notify_info(msg)
  vim.notify("nvgui pdf: " .. msg, vim.log.levels.INFO)
end

local function notify_warn(msg)
  vim.notify("nvgui pdf: " .. msg, vim.log.levels.WARN)
end

local function stop_handle(handle)
  if not handle then
    return
  end
  pcall(function()
    if handle.stop then
      handle:stop()
    end
    if not handle:is_closing() then
      handle:close()
    end
  end)
end

local function clamp(x, lo, hi)
  if x < lo then
    return lo
  end
  if x > hi then
    return hi
  end
  return x
end

local function state_file_path()
  local base = vim.fn.stdpath("state")
  if type(base) ~= "string" or base == "" then
    return nil
  end
  return base .. "/nvgui/pdf.json"
end

local function sanitize_remember_entry(v)
  if type(v) ~= "table" then
    return nil
  end
  local page = sync.to_int(v.page)
  if not page or page < 1 then
    return nil
  end
  local frac = h.is_finite(v.frac) and clamp(v.frac, 0, 1) or 0
  local zoom = (h.is_finite(v.zoom) and v.zoom > 0) and v.zoom or 1.0
  local t = h.is_finite(v.t) and v.t or 0
  return { page = page, frac = frac, zoom = zoom, t = t }
end

local function load_store()
  local path = state_file_path()
  if not path then
    return nil
  end
  if remember_store and remember_path == path then
    return remember_store
  end
  remember_path = path
  remember_store = {}
  remember_seq = {}
  remember_dirty = false

  local f = io.open(path, "rb")
  if not f then
    return remember_store
  end
  local raw = f:read("*a")
  f:close()
  if type(raw) ~= "string" or raw == "" then
    return remember_store
  end
  local ok, decoded = pcall(vim.json.decode, raw)
  if not ok or type(decoded) ~= "table" then
    -- Bozuk JSON sessizce boş sayılır.
    return remember_store
  end
  for k, v in pairs(decoded) do
    if type(k) == "string" and k ~= "" then
      local entry = sanitize_remember_entry(v)
      if entry then
        remember_store[k] = entry
        remember_seq[k] = 0
      end
    end
  end
  return remember_store
end

local function prune_store(store)
  local keys = {}
  for k in pairs(store) do
    keys[#keys + 1] = k
  end
  if #keys <= MAX_REMEMBER_ENTRIES then
    return
  end
  table.sort(keys, function(a, b)
    local ea = store[a]
    local eb = store[b]
    if ea.t ~= eb.t then
      return ea.t < eb.t
    end
    local sa = remember_seq[a] or 0
    local sb = remember_seq[b] or 0
    if sa ~= sb then
      return sa < sb
    end
    return a < b
  end)
  local drop = #keys - MAX_REMEMBER_ENTRIES
  for i = 1, drop do
    local k = keys[i]
    store[k] = nil
    remember_seq[k] = nil
  end
end

local function store_get(path)
  if not config.remember or type(path) ~= "string" or path == "" then
    return nil
  end
  local store = load_store()
  local entry = store and store[path] or nil
  if not entry then
    return nil
  end
  return {
    page = entry.page,
    frac = entry.frac,
    zoom = entry.zoom,
    t = entry.t,
  }
end

local function record_position(session)
  if not session.remember or not config.remember or not session.loaded then
    return
  end
  if type(session.path) ~= "string" or session.path == "" then
    return
  end
  local store = load_store()
  if not store then
    return
  end
  local page = math.max(1, sync.to_int(session.page) or 1)
  local frac = h.is_finite(session.frac) and clamp(session.frac, 0, 1) or 0
  local zoom = 1.0
  if
    session.canvas
    and vim.api.nvim_buf_is_valid(session.canvas.buf)
    and session.win
    and vim.api.nvim_win_is_valid(session.win)
  then
    local vp = session.canvas:view(session.win)
    if vp and h.is_finite(vp.zoom) and vp.zoom > 0 then
      zoom = vp.zoom
    end
  end
  seq_counter = seq_counter + 1
  store[session.path] = {
    page = page,
    frac = frac,
    zoom = zoom,
    t = os.time(),
  }
  remember_seq[session.path] = seq_counter
  remember_dirty = true
  prune_store(store)
end

local function save_store()
  if not config.remember or not remember_dirty or not remember_store then
    return false
  end
  local path = remember_path or state_file_path()
  if not path then
    return false
  end
  prune_store(remember_store)
  local ok_enc, encoded = pcall(vim.json.encode, remember_store)
  if not ok_enc or type(encoded) ~= "string" then
    return false
  end

  local dir = vim.fn.fnamemodify(path, ":h")
  pcall(vim.fn.mkdir, dir, "p", DIR_MODE)
  pcall(uv.fs_chmod, dir, DIR_MODE)

  save_counter = save_counter + 1
  local tmp = string.format("%s.%d.%d.tmp", path, uv.os_getpid(), save_counter)
  local fd = uv.fs_open(tmp, "w", FILE_MODE)
  if not fd then
    return false
  end
  local wrote = uv.fs_write(fd, encoded, -1)
  local closed = uv.fs_close(fd)
  if not wrote or not closed then
    pcall(uv.fs_unlink, tmp)
    return false
  end
  local renamed = uv.fs_rename(tmp, path)
  if not renamed then
    pcall(uv.fs_unlink, tmp)
    return false
  end
  remember_dirty = false
  return true
end

local function format_winbar(session)
  local parts = {}
  local name = vim.fn.fnamemodify(session.path or "", ":t")
  if name == "" then
    name = "pdf"
  end
  parts[#parts + 1] = h.escape_winbar(name)

  if session.encrypted and not session.loaded then
    parts[#parts + 1] = "[şifreli]"
    return table.concat(parts, "  ")
  end

  if session.error and not session.loaded then
    local short = h.sanitize_text(session.error, MAX_WINBAR_ERR)
    parts[#parts + 1] = "[Hata: " .. h.escape_winbar(short) .. "]"
    return table.concat(parts, "  ")
  end

  if session.mode then
    parts[#parts + 1] = session.mode == "draw" and "[çizim]" or "[seçim]"
  end

  local meta = session.meta
  if meta and meta.pages and meta.pages > 0 then
    parts[#parts + 1] = string.format("%d/%d", session.page or 1, meta.pages)
  end

  if session.scale and session.scale > 0 then
    parts[#parts + 1] = string.format("%d%%%%", math.floor(session.scale * 100 + 0.5))
  end

  local search = session.search
  if search and type(search.query) == "string" and search.query ~= "" then
    local q = h.escape_winbar(h.sanitize_text(search.query, MAX_WINBAR_QUERY))
    parts[#parts + 1] = string.format('"%s" %d/%d', q, search.current or 0, search.count or 0)
  end

  if session.error then
    local short = h.sanitize_text(session.error, MAX_WINBAR_ERR)
    parts[#parts + 1] = "[Hata: " .. h.escape_winbar(short) .. "]"
  end

  return table.concat(parts, "  ")
end

local function apply_winbar(session)
  if not h.is_showing_canvas(session) then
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
    session.last_winbar = nil
  end
  local text = format_winbar(session)
  if session.last_winbar == text then
    return
  end
  session.last_winbar = text
  pcall(function()
    vim.wo[session.win][0].winbar = text
  end)
end

local function clear_error(session)
  session.error = nil
  session.encrypted = false
  if session.canvas and vim.api.nvim_buf_is_valid(session.canvas.buf) then
    pcall(vim.api.nvim_buf_clear_namespace, session.canvas.buf, NS, 0, -1)
  end
end

local function set_extmark_notice(session, text, hl)
  if session.canvas and vim.api.nvim_buf_is_valid(session.canvas.buf) then
    local buf = session.canvas.buf
    pcall(vim.api.nvim_buf_clear_namespace, buf, NS, 0, -1)
    pcall(vim.api.nvim_buf_set_extmark, buf, NS, 0, 0, {
      virt_text = { { text, hl } },
      virt_text_pos = "eol",
    })
  end
end

local function set_error(session, raw_msg)
  local clean = h.sanitize_text(raw_msg, MAX_VIRT_ERR)
  session.encrypted = false
  session.error = clean
  set_extmark_notice(session, "Hata: " .. clean, "ErrorMsg")
  apply_winbar(session)
end

local function set_encrypted(session)
  session.error = nil
  session.encrypted = true
  set_extmark_notice(session, "şifreli", "WarningMsg")
  apply_winbar(session)
end

local function is_allowed_url(url)
  if type(url) ~= "string" or url == "" then
    return false
  end
  -- Kontrol karakterlerini reddet; onay ekranı URL'i yanıltıcı gösteremesin.
  if url:find("[%z\1-\31\127]") then
    return false
  end
  local scheme = url:match("^([%a][%w+.-]*):")
  if not scheme then
    return false
  end
  scheme = scheme:lower()
  if scheme == "http" or scheme == "https" then
    return url:match("^[Hh][Tt][Tt][Pp][Ss]?://[^%s]+$") ~= nil
  end
  if scheme == "mailto" then
    return url:match("^[Mm][Aa][Ii][Ll][Tt][Oo]:[^%s]+$") ~= nil
  end
  return false
end

local function confirm_and_open_url(url)
  if not is_allowed_url(url) then
    notify_warn("yalnızca http, https ve mailto bağlantıları açılabilir")
    return false
  end
  vim.ui.select({ "Evet, aç", "İptal" }, {
    prompt = "Dış bağlantıyı aç?\n" .. url,
  }, function(choice, idx)
    if idx == 1 or choice == "Evet, aç" then
      if type(vim.ui.open) == "function" then
        local ok, err = pcall(vim.ui.open, url)
        if not ok then
          notify_err("bağlantı açılamadı: " .. tostring(err))
        end
      else
        notify_err("vim.ui.open kullanılamıyor")
      end
    end
  end)
  return true
end

local function close_aux_window(win)
  if win and vim.api.nvim_win_is_valid(win) then
    pcall(vim.api.nvim_win_close, win, true)
  end
end

local function close_outline_window(session)
  close_aux_window(session.outline_win)
  session.outline_win = nil
  session.outline_buf = nil
end

local function close_text_window(session)
  close_aux_window(session.text_win)
  session.text_win = nil
  session.text_buf = nil
end

--- Genişliğe sığdırır; `canvas:fit()` ilk sayfaya dönerdi, bu görünen yeri korur.
local function fit_width(session)
  session.canvas:zoom(1.0, session.win)
end

local function goto_page(session, page, frac)
  local pages = session.meta and session.meta.pages or nil
  if not pages or pages <= 0 then
    return false
  end
  local target = math.floor(tonumber(page) or 1)
  target = clamp(target, 1, pages)
  local msg = {
    type = "goto",
    page = target,
  }
  if frac ~= nil and h.is_finite(frac) then
    msg.frac = clamp(frac, 0, 1)
  end
  return h.send_msg(session, msg)
end

local function start_search(session, query)
  session.last_search_id = session.last_search_id + 1
  local id = session.last_search_id
  session.search = {
    id = id,
    query = query,
    count = 0,
    current = 0,
    done = false,
  }
  apply_winbar(session)
  return h.send_msg(session, {
    type = "search",
    id = id,
    query = query,
  })
end

local function clear_search(session)
  if not session.search then
    return false
  end
  session.last_search_id = session.last_search_id + 1
  session.search = nil
  apply_winbar(session)
  return h.send_msg(session, {
    type = "search",
    id = session.last_search_id,
    query = "",
  })
end

local open_path

local function schedule_reload(session)
  if session.closed or not session.reload or not config.reload then
    return
  end
  if not session.reload_timer then
    session.reload_timer = uv.new_timer()
  end
  if not session.reload_timer then
    return
  end
  session.reload_timer:stop()
  session.reload_timer:start(
    RELOAD_DEBOUNCE_MS,
    0,
    vim.schedule_wrap(function()
      if session.closed or not session.reload or not config.reload then
        return
      end
      if session.path then
        open_path(session, session.path, { is_reload = true })
      end
    end)
  )
end

local function stop_watcher(session)
  stop_handle(session.reload_timer)
  session.reload_timer = nil
  stop_handle(session.fs_event)
  session.fs_event = nil
  session.watch_dir = nil
  session.watch_name = nil
end

local function ensure_watcher(session, abs_path)
  if not session.reload or not config.reload then
    stop_watcher(session)
    return
  end
  local dir = vim.fn.fnamemodify(abs_path, ":h")
  local base = vim.fn.fnamemodify(abs_path, ":t")
  if session.fs_event and not session.fs_event:is_closing() and session.watch_dir == dir then
    session.watch_name = base
    return
  end
  stop_watcher(session)
  local fs_ev = uv.new_fs_event()
  if not fs_ev then
    return
  end
  session.watch_dir = dir
  session.watch_name = base
  -- LaTeX dosyayı rename ile değiştirdiği için dosyanın kendisi değil dizini izlenir.
  local ok = fs_ev:start(dir, {}, function(err, filename)
    if err or session.closed then
      return
    end
    if filename ~= nil and filename ~= session.watch_name then
      return
    end
    schedule_reload(session)
  end)
  if not ok then
    -- inotify sınırı dolu olabilir; dosya yarım saniyede bir yoklanır.
    stop_handle(fs_ev)
    fs_ev = uv.new_fs_poll()
    if not fs_ev or not fs_ev:start(abs_path, 500, function(err)
      if not err and not session.closed then
        schedule_reload(session)
      end
    end) then
      stop_handle(fs_ev)
      fs_ev, session.watch_dir, session.watch_name = nil, nil, nil
    else
      -- Yoklama tek dosyaya bağlıdır; başka dosya açılınca yeniden kurulmalı.
      session.watch_dir = nil
    end
  end
  session.fs_event = fs_ev
end

open_path = function(session, abs_path, opts)
  opts = opts or {}
  local same_path = abs_path == session.path
  local is_reload = (opts.is_reload == true) or (same_path and session.loaded)
  local prev_page = session.page or 1
  local prev_frac = session.frac or 0

  if not same_path then
    if session.loaded then
      record_position(session)
    end
    session.path = abs_path
    session.loaded = false
    session.meta = nil
    session.page = 1
    session.frac = 0
    session.scale = nil
    session.search = nil
    session.pending_outline = false
    session.pending_links_page = nil
    session.pending_text = {}
    session.outline_items = nil
    session.pw_attempts = 0
    close_outline_window(session)
    if session.notes then
      require("nvgui.pdf_notes").reset(session)
    end
    clear_error(session)
    session.canvas:reset(session.win)
  elseif not is_reload and not opts.keep_pw_attempts then
    session.path = abs_path
    session.pw_attempts = 0
  end

  ensure_watcher(session, abs_path)

  session.last_open_id = session.last_open_id + 1
  local id = session.last_open_id
  local restore = opts.restore
  if not restore and not is_reload and session.remember and config.remember then
    restore = store_get(abs_path)
  end
  session.pending_open = {
    id = id,
    path = abs_path,
    is_reload = is_reload,
    prev_page = prev_page,
    prev_frac = prev_frac,
    restore = restore,
  }

  local pw = opts.password
  if pw == nil and session.passwords[abs_path] ~= nil then
    pw = session.passwords[abs_path]
  end

  apply_winbar(session)
  return h.send_msg(session, {
    type = "open",
    id = id,
    path = abs_path,
    password = pw,
  })
end

local function handle_password_error(session, err_id, err_path)
  session.passwords[err_path] = nil
  if not session.prompt_password then
    set_encrypted(session)
    return
  end
  if session.pw_attempts >= MAX_PASSWORD_ATTEMPTS then
    set_error(session, "parola yanlış (3 deneme başarısız)")
    return
  end

  vim.schedule(function()
    if session.closed or session.last_open_id ~= err_id then
      return
    end
    if session.pw_attempts >= MAX_PASSWORD_ATTEMPTS then
      set_error(session, "parola yanlış (3 deneme başarısız)")
      return
    end
    session.pw_attempts = session.pw_attempts + 1
    local name = vim.fn.fnamemodify(session.path or "", ":t")
    local prompt = string.format("PDF parolası (%s) [%d/%d]: ", name, session.pw_attempts, MAX_PASSWORD_ATTEMPTS)
    local ok_pw, pw = pcall(vim.fn.inputsecret, prompt)
    if session.closed or session.last_open_id ~= err_id then
      return
    end
    if not ok_pw or type(pw) ~= "string" or pw == "" then
      set_error(session, "parola girilmedi")
      return
    end
    session.passwords[err_path] = pw
    open_path(session, err_path, {
      is_reload = session.loaded,
      password = pw,
      keep_pw_attempts = true,
    })
  end)
end

local function format_outline_line(item, width)
  local indent = string.rep("  ", math.min(item.level, 16))
  local title = h.sanitize_text(item.title ~= "" and item.title or "(başlıksız)")
  local left = indent .. title
  local page_str = tostring(item.page)
  local left_w = vim.fn.strdisplaywidth(left)
  local avail = width - 1 - left_w - #page_str
  if avail >= 2 then
    return left .. string.rep(" ", avail) .. page_str
  end
  return left .. "  " .. page_str
end

local function open_outline_window(session, raw_items)
  local items = {}
  if type(raw_items) == "table" then
    for i = 1, #raw_items do
      local it = raw_items[i]
      if type(it) == "table" then
        local page = sync.to_int(it.page)
        if page and page >= 1 then
          local level = math.max(0, sync.to_int(it.level) or 0)
          local title = type(it.title) == "string" and it.title or ""
          items[#items + 1] = { title = title, level = level, page = page }
        end
      end
    end
  end

  session.outline_items = items
  if #items == 0 then
    notify_info("içindekiler boş")
    return
  end
  if not session.win or not vim.api.nvim_win_is_valid(session.win) then
    return
  end

  local pdf_w = vim.api.nvim_win_get_width(session.win)
  local width = clamp(math.floor(pdf_w * 0.3), 20, 40)

  local win = session.outline_win
  local buf = session.outline_buf
  if not (win and vim.api.nvim_win_is_valid(win) and buf and vim.api.nvim_buf_is_valid(buf) and vim.api.nvim_win_get_buf(win) == buf) then
    buf = vim.api.nvim_create_buf(false, true)
    vim.bo[buf].buftype = "nofile"
    vim.bo[buf].bufhidden = "wipe"
    vim.bo[buf].swapfile = false
    vim.bo[buf].buflisted = false
    vim.bo[buf].filetype = "nvgui-pdf-outline"
    vim.bo[buf].modeline = false
    vim.bo[buf].undofile = false

    local created_win
    vim.api.nvim_win_call(session.win, function()
      vim.cmd("leftabove vertical " .. tostring(width) .. "split")
      created_win = vim.api.nvim_get_current_win()
      vim.api.nvim_win_set_buf(created_win, buf)
    end)
    win = created_win
    session.outline_win = win
    session.outline_buf = buf

    vim.wo[win][0].number = false
    vim.wo[win][0].relativenumber = false
    vim.wo[win][0].signcolumn = "no"
    vim.wo[win][0].wrap = false
    vim.wo[win][0].cursorline = true
    vim.wo[win][0].winfixwidth = true

    local map_opts = { buffer = buf, silent = true, nowait = true }
    vim.keymap.set("n", "<CR>", function()
      local row = vim.api.nvim_win_get_cursor(0)[1]
      local target = session.outline_items and session.outline_items[row]
      if target and target.page then
        goto_page(session, target.page, 0)
        if session.win and vim.api.nvim_win_is_valid(session.win) then
          vim.api.nvim_set_current_win(session.win)
        end
      end
    end, vim.tbl_extend("force", map_opts, { desc = "nvgui pdf: bölüme atla" }))
    vim.keymap.set("n", "q", function()
      close_outline_window(session)
      if session.win and vim.api.nvim_win_is_valid(session.win) then
        vim.api.nvim_set_current_win(session.win)
      end
    end, vim.tbl_extend("force", map_opts, { desc = "nvgui pdf: içindekileri kapat" }))
  end

  local actual_w = vim.api.nvim_win_get_width(win)
  local lines = {}
  local cur_page = session.page or 1
  local active_idx = 1
  for i = 1, #items do
    lines[i] = format_outline_line(items[i], actual_w)
    if items[i].page <= cur_page then
      active_idx = i
    end
  end

  vim.bo[buf].modifiable = true
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modified = false
  vim.bo[buf].modifiable = false

  pcall(vim.api.nvim_set_current_win, win)
  pcall(vim.api.nvim_win_set_cursor, win, { active_idx, 0 })
end

local function open_links_select(session, page, raw_items)
  local valid = {}
  if type(raw_items) == "table" then
    for i = 1, #raw_items do
      local it = raw_items[i]
      if type(it) == "table" then
        local label = type(it.label) == "string" and it.label or ""
        local p = sync.to_int(it.page)
        if p and p >= 1 then
          valid[#valid + 1] = { label = label ~= "" and label or ("Sayfa " .. p), page = p }
        elseif type(it.url) == "string" and it.url ~= "" then
          valid[#valid + 1] = { label = label ~= "" and label or it.url, url = it.url }
        end
      end
    end
  end

  if #valid == 0 then
    notify_info("bu sayfada bağlantı yok")
    return
  end

  vim.ui.select(valid, {
    prompt = string.format("Bağlantılar (sayfa %d):", page),
    format_item = function(item)
      if item.page then
        return string.format("%s  [s. %d]", item.label, item.page)
      end
      return string.format("%s  <%s>", item.label, item.url)
    end,
  }, function(choice)
    if not choice or session.closed then
      return
    end
    if choice.page then
      goto_page(session, choice.page, 0)
    elseif choice.url then
      confirm_and_open_url(choice.url)
    end
  end)
end

local function show_page_text(session, page, text)
  if text == "" then
    notify_info("bu sayfada metin yok")
    return
  end
  if not session.win or not vim.api.nvim_win_is_valid(session.win) then
    return
  end

  local win = session.text_win
  local buf = session.text_buf
  if not (win and vim.api.nvim_win_is_valid(win) and buf and vim.api.nvim_buf_is_valid(buf) and vim.api.nvim_win_get_buf(win) == buf) then
    buf = vim.api.nvim_create_buf(false, true)
    vim.bo[buf].buftype = "nofile"
    vim.bo[buf].bufhidden = "wipe"
    vim.bo[buf].swapfile = false
    vim.bo[buf].buflisted = false
    vim.bo[buf].filetype = "text"
    vim.bo[buf].modeline = false
    vim.bo[buf].undofile = false

    local pdf_h = vim.api.nvim_win_get_height(session.win)
    local height = clamp(math.floor(pdf_h * 0.35), 5, 15)
    local created_win
    vim.api.nvim_win_call(session.win, function()
      vim.cmd("belowright " .. tostring(height) .. "split")
      created_win = vim.api.nvim_get_current_win()
      vim.api.nvim_win_set_buf(created_win, buf)
    end)
    win = created_win
    session.text_win = win
    session.text_buf = buf

    vim.keymap.set("n", "q", function()
      close_text_window(session)
      if session.win and vim.api.nvim_win_is_valid(session.win) then
        vim.api.nvim_set_current_win(session.win)
      end
    end, { buffer = buf, silent = true, nowait = true, desc = "nvgui pdf: metin penceresini kapat" })
  end

  local normalized = text:gsub("\r\n", "\n"):gsub("\r", "\n")
  local lines = vim.split(normalized, "\n", { plain = true })
  vim.bo[buf].modifiable = true
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modified = false
  vim.bo[buf].modifiable = false
  pcall(vim.api.nvim_buf_set_name, buf, string.format("nvgui-pdf-text://%d/sayfa-%d", session.canvas.buf, page))

  pcall(vim.api.nvim_set_current_win, win)
end

local function yank_page_text(page, text, reg)
  if text == "" then
    notify_info("bu sayfada metin yok")
    return
  end
  local target_reg = (type(reg) == "string" and reg ~= "") and reg or '"'
  if target_reg == '"' then
    pcall(vim.fn.setreg, '"', text)
    local has_clip = vim.fn.has("clipboard") == 1
    if has_clip then
      pcall(vim.fn.setreg, "+", text)
    end
    local label = has_clip and '", +' or '"'
    notify_info(string.format("sayfa %d metni '%s' kaydına yazıldı", page, label))
  else
    pcall(vim.fn.setreg, target_reg, text)
    notify_info(string.format("sayfa %d metni '%s' kaydına yazıldı", page, target_reg))
  end
end

local function request_text(session, action)
  local page = session.page or 1
  local queue = session.pending_text[page]
  if not queue then
    queue = {}
    session.pending_text[page] = queue
  end
  queue[#queue + 1] = action
  return h.send_msg(session, { type = "text", page = page })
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
    if not id or id ~= session.last_open_id then
      return
    end
    if type(msg.path) == "string" and msg.path ~= "" then
      session.path = msg.path
    end
    local pages = math.max(0, sync.to_int(msg.pages) or 0)
    local title = type(msg.title) == "string" and msg.title or ""
    local ms = h.is_finite(msg.ms) and msg.ms >= 0 and msg.ms or nil
    local pending = session.pending_open
    session.pending_open = nil
    session.meta = {
      pages = pages,
      title = title,
      ms = ms,
    }
    session.loaded = true
    session.pw_attempts = 0
    clear_error(session)

    if pending and pending.id == id and pages > 0 then
      if pending.is_reload then
        local target_page = clamp(pending.prev_page or 1, 1, pages)
        local target_frac = target_page == (pending.prev_page or 1) and clamp(pending.prev_frac or 0, 0, 1) or 0
        session.page = target_page
        session.frac = target_frac
        if target_page > 1 or target_frac > 0 then
          goto_page(session, target_page, target_frac)
        end
      elseif pending.restore then
        local r = pending.restore
        local target_page = clamp(r.page, 1, pages)
        local target_frac = clamp(r.frac or 0, 0, 1)
        if h.is_finite(r.zoom) and r.zoom > 0 and math.abs(r.zoom - 1.0) > 1e-6 then
          session.canvas:zoom(r.zoom, session.win)
        end
        session.page = target_page
        session.frac = target_frac
        if target_page > 1 or target_frac > 0 then
          goto_page(session, target_page, target_frac)
        end
      else
        session.page = 1
        session.frac = 0
      end
    end
    apply_winbar(session)
    if session.notes then
      require("nvgui.pdf_notes").loaded(session, msg.fingerprint)
    end
    if session.forward_request then
      require("nvgui.synctex").send(session)
    end
  elseif kind == "error" then
    local id = sync.to_int(msg.id)
    if not id or id ~= session.last_open_id then
      return
    end
    local err_path = (type(msg.path) == "string" and msg.path ~= "") and msg.path or session.path
    if msg.kind == "password" then
      handle_password_error(session, id, err_path)
      return
    end
    local pending = session.pending_open
    session.pending_open = nil
    if not (pending and pending.id == id and pending.is_reload and session.loaded) then
      session.meta = nil
      session.loaded = false
    end
    set_error(session, msg.message)
  elseif kind == "page" then
    local p = sync.to_int(msg.page)
    if p and p >= 1 then
      session.page = p
    end
    if h.is_finite(msg.frac) then
      session.frac = clamp(msg.frac, 0, 1)
    end
    if h.is_finite(msg.scale) and msg.scale > 0 then
      session.scale = msg.scale
    end
    apply_winbar(session)
  elseif kind == "matches" then
    local id = sync.to_int(msg.id)
    if not id or id ~= session.last_search_id then
      return
    end
    if msg.query == "" then
      session.search = nil
    else
      local query = type(msg.query) == "string" and msg.query or (session.search and session.search.query or "")
      local count = math.max(0, sync.to_int(msg.count) or 0)
      local current = math.max(0, sync.to_int(msg.current) or 0)
      session.search = {
        id = id,
        query = query,
        count = count,
        current = current,
        done = msg.done == true,
      }
    end
    apply_winbar(session)
  elseif kind == "outline" then
    if not session.pending_outline then
      return
    end
    session.pending_outline = false
    open_outline_window(session, msg.items)
  elseif kind == "text" then
    local p = sync.to_int(msg.page)
    if not p or p < 1 then
      return
    end
    local queue = session.pending_text[p]
    if not queue or #queue == 0 then
      return
    end
    local action = table.remove(queue, 1)
    if #queue == 0 then
      session.pending_text[p] = nil
    end
    local text = type(msg.text) == "string" and msg.text or ""
    if action.kind == "view" then
      show_page_text(session, p, text)
    elseif action.kind == "yank" then
      yank_page_text(p, text, action.reg)
    end
  elseif kind == "links" then
    local p = sync.to_int(msg.page)
    if not p or not session.pending_links_page or p ~= session.pending_links_page then
      return
    end
    session.pending_links_page = nil
    open_links_select(session, p, msg.items)
  elseif kind == "open_url" then
    confirm_and_open_url(msg.url)
  elseif kind == "scroll" then
    local y = tonumber(msg.y)
    if not h.is_finite(y) or not session.win or not vim.api.nvim_win_is_valid(session.win) then
      return
    end
    local cur = session.canvas:view(session.win)
    session.canvas:pan(0, y - cur.scroll_y, session.win)
  elseif kind == "pan" then
    if not session.win or not vim.api.nvim_win_is_valid(session.win) then
      return
    end
    local dx = msg.dx == nil and 0 or tonumber(msg.dx)
    local dy = msg.dy == nil and 0 or tonumber(msg.dy)
    if not h.is_finite(dx) or not h.is_finite(dy) then
      return
    end
    session.canvas:pan(dx, dy, session.win)
  elseif kind == "zoom" then
    if not session.win or not vim.api.nvim_win_is_valid(session.win) then
      return
    end
    local factor = msg.factor == nil and 0 or tonumber(msg.factor)
    if not h.is_finite(factor) or factor < 0 then
      return
    end
    if factor > 0 then
      session.canvas:zoom(session.canvas:view(session.win).zoom * factor, session.win)
    else
      fit_width(session)
    end
  elseif session.notes then
    require("nvgui.pdf_notes").message(session, msg)
  end
end

local function cleanup_session(session, close_canvas, defer_close, keep_error)
  if session.closed then
    return
  end
  session.closed = true
  if sessions[session.win] == session then
    sessions[session.win] = nil
  end

  if session.remember and session.loaded then
    record_position(session)
    save_store()
  end

  stop_watcher(session)
  session.passwords = {}
  if session.notes then
    require("nvgui.pdf_notes").close(session)
  end

  if session.augroup then
    pcall(vim.api.nvim_del_augroup_by_id, session.augroup)
    session.augroup = nil
  end

  close_outline_window(session)
  close_text_window(session)

  if not keep_error then
    clear_error(session)
    h.restore_winbar(session)
  end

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

local function install_pdf_keymaps(session, opts)
  local buf = session.canvas.buf
  if not h.has_canvas_keymap(buf, opts) then
    return
  end

  local function map(lhs, fn, desc)
    vim.keymap.set("n", lhs, fn, {
      buffer = buf,
      silent = true,
      nowait = true,
      desc = "nvgui pdf: " .. desc,
    })
  end

  map("<Space>", function()
    session.canvas:pan(0, PAGE_STEP * vim.v.count1, session.win)
  end, "ekran aşağı")
  map("<S-Space>", function()
    session.canvas:pan(0, -PAGE_STEP * vim.v.count1, session.win)
  end, "ekran yukarı")

  map("gg", function()
    local count = vim.v.count
    goto_page(session, count > 0 and count or 1, 0)
  end, "ilk/belirtilen sayfaya git")
  map("G", function()
    local pages = session.meta and session.meta.pages or nil
    if not pages or pages <= 0 then
      return
    end
    local count = vim.v.count
    goto_page(session, count > 0 and count or pages, 0)
  end, "son/belirtilen sayfaya git")

  map("J", function()
    goto_page(session, (session.page or 1) + vim.v.count1, 0)
  end, "sonraki sayfa")
  map("K", function()
    goto_page(session, (session.page or 1) - vim.v.count1, 0)
  end, "önceki sayfa")

  map("0", function()
    fit_width(session)
  end, "sığdır")
  map("=", function()
    fit_width(session)
  end, "sığdır")

  map("/", function()
    vim.ui.input({
      prompt = "PDF ara: ",
      default = session.search and session.search.query or "",
    }, function(input)
      if session.closed or input == nil then
        return
      end
      if input == "" then
        clear_search(session)
      else
        start_search(session, input)
      end
    end)
  end, "ara")
  map("n", function()
    if session.search and session.search.query ~= "" then
      h.send_msg(session, { type = "search_step", dir = 1 })
    end
  end, "sonraki eşleşme")
  map("N", function()
    if session.search and session.search.query ~= "" then
      h.send_msg(session, { type = "search_step", dir = -1 })
    end
  end, "önceki eşleşme")
  map("<Esc>", function()
    if not (session.notes and require("nvgui.pdf_notes").escape(session)) then
      clear_search(session)
    end
  end, "kipten çık / aramayı temizle")

  map("o", function()
    session.pending_outline = true
    h.send_msg(session, { type = "outline" })
  end, "içindekiler")
  map("f", function()
    local page = session.page or 1
    session.pending_links_page = page
    h.send_msg(session, { type = "links", page = page })
  end, "sayfadaki bağlantılar")
  map("t", function()
    request_text(session, { kind = "view" })
  end, "sayfa metni")
  map("yy", function()
    local reg = vim.v.register
    if type(reg) ~= "string" or reg == "" then
      reg = '"'
    end
    request_text(session, { kind = "yank", reg = reg })
  end, "sayfa metnini kayda yaz")

  map("r", function()
    local lifecycle = require("nvgui.lifecycle")
    if lifecycle.is_exited(buf) then
      lifecycle.restart(buf)
    elseif session.path then
      open_path(session, session.path, { is_reload = session.loaded })
    end
  end, "yeniden yükle")
  map("q", function()
    cleanup_session(session, true, false, false)
  end, "kapat")
  map("g?", function()
    vim.notify(table.concat(HELP_LINES, "\n"), vim.log.levels.INFO)
  end, "yardım")

  -- Telescope önizlemesi salt okunur: not ve kaynak tuşları yok.
  if not session.preview then
    require("nvgui.pdf_notes").install(session, map, goto_page, apply_winbar)
  end
end

local function auto_open(buf)
  if not sync.is_attached() or not config.auto_open or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  if vim.bo[buf].buftype ~= "" then
    return
  end
  local abs_path = h.normalize_path(vim.api.nvim_buf_get_name(buf))
  if not abs_path or not M.supported(abs_path) or not M.available() then
    return
  end
  local cur_win = vim.api.nvim_get_current_win()
  local win = vim.api.nvim_win_get_buf(cur_win) == buf and cur_win or vim.fn.bufwinid(buf)
  if win <= 0 then
    return
  end

  -- Ham dosya buffer'ını koru: `:w` / `:w!` diskteki PDF'i asla ezmesin.
  h.protect_raw_buf(buf)

  if M.attach(win, abs_path) then
    vim.schedule(function()
      if vim.api.nvim_buf_is_valid(buf) and vim.fn.bufwinid(buf) == -1 then
        pcall(vim.api.nvim_buf_delete, buf, { force = true })
      end
    end)
  end
end

local function setup_autocmds()
  if autocmds_ready then
    return
  end
  autocmds_ready = true

  local group = vim.api.nvim_create_augroup(AUTOCMD_GROUP, { clear = true })
  -- SyncTeX geri araması "son düzenleme penceresi"ne gider.
  vim.api.nvim_create_autocmd("WinLeave", {
    group = group,
    callback = function()
      local win = vim.api.nvim_get_current_win()
      if vim.bo.buftype == "" and vim.api.nvim_win_get_config(win).relative == "" then
        last_edit_win = win
        for _, session in pairs(sessions) do
          session.edit_win = win
        end
      end
    end,
  })
  vim.api.nvim_create_autocmd("BufReadPost", {
    group = group,
    callback = function(ev)
      auto_open(ev.buf)
    end,
  })
  vim.api.nvim_create_autocmd("VimLeavePre", {
    group = group,
    callback = function()
      for _, session in pairs(sessions) do
        if not session.closed and session.remember and session.loaded then
          record_position(session)
        end
      end
      save_store()
    end,
  })
end

--- GUI bağlandığında, ondan önce okunmuş görünür PDF'leri açar (`nvgui belge.pdf`).
function M._on_attach()
  for _, win in ipairs(vim.api.nvim_list_wins()) do
    if vim.api.nvim_win_is_valid(win) then
      auto_open(vim.api.nvim_win_get_buf(win))
    end
  end
end

function M.setup(opts)
  if opts ~= nil and type(opts) ~= "table" then
    error("nvgui pdf: setup() tablo argümanı bekler", 2)
  end
  opts = opts or {}
  if opts.cmd ~= nil and type(opts.cmd) == "string" and opts.cmd ~= "" then
    config.cmd = opts.cmd
  end
  if opts.auto_open ~= nil then
    config.auto_open = opts.auto_open == true
  end
  if opts.telescope ~= nil then
    config.telescope = opts.telescope == true
  end
  if opts.remember ~= nil then
    config.remember = opts.remember == true
  end
  if opts.reload ~= nil then
    config.reload = opts.reload == true
  end
  setup_autocmds()
  return M
end

function M.get_config()
  return vim.deepcopy(config)
end

function M.supported(path)
  return h.ext_of(path) == "pdf"
end

function M.available()
  if not sync.is_attached() then
    return false
  end
  return h.bin_exists(config.cmd)
end

function M.workspace(win)
  local s = sessions[win]
  if s and not s.closed and vim.api.nvim_win_get_buf(win) == s.canvas.buf then
    return { kind = "pdf", path = s.path, zoom = s.canvas:view(win).zoom, page = s.page }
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
  local abs_path = h.normalize_path(path)
  if not abs_path then
    notify_err("geçerli bir dosya yolu gerekli")
    return nil
  end

  local existing = sessions[win]
  if existing and not existing.closed and existing.canvas and vim.api.nvim_buf_is_valid(existing.canvas.buf) then
    if vim.api.nvim_win_get_buf(win) ~= existing.canvas.buf then
      pcall(vim.api.nvim_win_set_buf, win, existing.canvas.buf)
      sync.sync_wins()
    end
    open_path(existing, abs_path)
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

  local preview = opts.preview == true
  local remember = config.remember and not preview
  if opts.remember ~= nil then
    remember = opts.remember == true
  end
  local reload = config.reload and not preview
  if opts.reload ~= nil then
    reload = opts.reload == true
  end
  local prompt_password = not preview
  if opts.password_prompt ~= nil then
    prompt_password = opts.password_prompt == true
  end

  local cv = cv_or_err
  local session = {
    win = win,
    canvas = cv,
    path = nil,
    last_open_id = 0,
    pending_open = nil,
    last_search_id = 0,
    search = nil,
    loaded = false,
    meta = nil,
    page = 1,
    frac = 0,
    scale = nil,
    error = nil,
    encrypted = false,
    winbar_active = false,
    last_winbar = nil,
    pending_outline = false,
    outline_items = nil,
    outline_win = nil,
    outline_buf = nil,
    pending_links_page = nil,
    pending_text = {},
    text_win = nil,
    text_buf = nil,
    remember = remember,
    reload = reload,
    prompt_password = prompt_password,
    passwords = {},
    pw_attempts = 0,
    fs_event = nil,
    reload_timer = nil,
    watch_dir = nil,
    watch_name = nil,
    closed = false,
    augroup = nil,
    handle = nil,
    preview = preview,
    edit_win = last_edit_win,
  }

  local handle = {
    buf = cv.buf,
  }
  function handle:set(next_path)
    if session.closed then
      return false
    end
    local next_abs = h.normalize_path(next_path)
    if not next_abs then
      return false
    end
    if session.win and vim.api.nvim_win_is_valid(session.win) then
      if vim.api.nvim_win_get_buf(session.win) ~= cv.buf then
        pcall(vim.api.nvim_win_set_buf, session.win, cv.buf)
        sync.sync_wins()
      end
    end
    return open_path(session, next_abs)
  end
  function handle:close()
    cleanup_session(session, true, false, false)
  end
  session.handle = handle
  sessions[win] = session

  install_pdf_keymaps(session, opts)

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
      cleanup_session(session, false, false, true)
    else
      cleanup_session(session, false, false, false)
    end
  end)

  local function watch()
    local augroup = vim.api.nvim_create_augroup("nvgui_pdf_win_" .. win, { clear = true })
    session.augroup = augroup

    vim.api.nvim_create_autocmd("WinClosed", {
      group = augroup,
      callback = function(ev)
        if tonumber(ev.match) == session.win then
          cleanup_session(session, true, false, false)
        end
      end,
    })

    vim.api.nvim_create_autocmd("BufWipeout", {
      group = augroup,
      buffer = cv.buf,
      callback = function()
        cleanup_session(session, false, false, false)
      end,
    })

    vim.api.nvim_create_autocmd("BufWinEnter", {
      group = augroup,
      callback = function()
        if session.closed then
          return
        end
        if h.is_showing_canvas(session) then
          apply_winbar(session)
        else
          h.restore_winbar(session)
        end
      end,
    })
  end
  watch()

  -- Yeniden başlayan üreticinin belgesi yoktur; kalınan yer yeniden açtırılır.
  require("nvgui.lifecycle").on(cv.buf, "restart", function()
    if session.closed then
      if sessions[win] and sessions[win] ~= session or not vim.api.nvim_win_is_valid(win) then
        return
      end
      session.closed = false
      sessions[win] = session
      watch()
    end
    clear_error(session)
    local restore = session.loaded and { page = session.page, zoom = cv:view(win).zoom } or nil
    session.loaded, session.meta, session.outline_items = false, nil, nil
    session.restarted = true
    open_path(session, session.path, { restore = restore })
  end)

  open_path(session, abs_path, {restore = opts.restore})
  return handle
end

--- `.tex` imleç konumunu PDF'te gösterir (SyncTeX ileri arama).
function M.forward()
  if not sync.is_attached() then
    notify_err("GUI bağlı değil")
    return nil
  end
  return require("nvgui.synctex").forward(sessions, M.attach)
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
  local abs_path = h.normalize_path(target)
  if not abs_path then
    notify_err("kullanım: :Nvgui pdf <dosya>")
    return nil
  end
  if not M.supported(abs_path) then
    local ext = h.ext_of(abs_path)
    notify_err("desteklenmeyen pdf uzantısı: " .. (ext ~= "" and ext or "(uzantı yok)"))
    return nil
  end
  if not sync.is_attached() then
    notify_err("GUI bağlı değil")
    return nil
  end
  return M.attach(vim.api.nvim_get_current_win(), abs_path, opts)
end

setup_autocmds()

return M
