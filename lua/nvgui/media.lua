-- Video ve müzik önizlemesi: ffmpeg'den tek kare ya da kapak, ffprobe'dan süre ve etiketler. Oynatmaz.
local deps = require("nvgui.deps")
local image = require("nvgui.image")
local sync = require("nvgui.sync")
local mpv = require("nvgui.mpv")

local M = {}
local uv = vim.uv

-- Listede hızlı gezerken her satır için süreç açılmasın.
local DEBOUNCE_MS = 120
local TIMEOUT_MS = 10000
local MAX_INFO = 500
local CACHE_DAYS = 30
local CACHE_FILES = 1000
local PLAYLISTS = { m3u = true, m3u8 = true, mid = true, midi = true }
local COVER_NAMES = {
  ["cover.jpg"] = true,
  ["cover.jpeg"] = true,
  ["cover.png"] = true,
  ["folder.jpg"] = true,
  ["folder.jpeg"] = true,
  ["folder.png"] = true,
  ["front.jpg"] = true,
  ["front.jpeg"] = true,
  ["front.png"] = true,
}

local config = { telescope = true, ffmpeg = "ffmpeg", ffprobe = "ffprobe" }
local sessions = {}
local infos = {}
local info_count = 0
local cache_dir

local function clean(raw)
  if type(raw) ~= "string" then
    return nil
  end
  local text = image.clean_text(raw, 120)
  return text ~= "" and text or nil
end

local function clock(seconds)
  local s = tonumber(seconds)
  if not s or s ~= s or s <= 0 or s == math.huge then
    return nil
  end
  s = math.floor(s + 0.5)
  if s >= 3600 then
    return ("%d:%02d:%02d"):format(math.floor(s / 3600), math.floor(s / 60) % 60, s % 60)
  end
  return ("%d:%02d"):format(math.floor(s / 60), s % 60)
end

--- Önbellek yalnızca bizim adlandırdığımız dosyaları tutar; eskiler oturum başına bir kez silinir.
local function get_cache_dir()
  if cache_dir then
    return cache_dir
  end
  local dir = vim.fn.stdpath("cache") .. "/nvgui/preview"
  if not pcall(vim.fn.mkdir, dir, "p", tonumber("700", 8)) or vim.fn.isdirectory(dir) == 0 then
    return nil
  end
  cache_dir = dir
  local files = {}
  for name in vim.fs.dir(dir) do
    if name:match("^%x+%.png$") or name:match("^%x+%.png%.tmp%.%w+$") then
      local st = uv.fs_stat(dir .. "/" .. name)
      if st then
        files[#files + 1] = { path = dir .. "/" .. name, mtime = st.mtime.sec }
      end
    end
  end
  table.sort(files, function(a, b)
    return a.mtime > b.mtime
  end)
  local oldest = os.time() - CACHE_DAYS * 86400
  for i, f in ipairs(files) do
    if i > CACHE_FILES or f.mtime < oldest then
      uv.fs_unlink(f.path)
    end
  end
  return dir
end

local function parse_probe(text)
  local ok, data = pcall(vim.json.decode, text, { luanil = { object = true, array = true } })
  if not ok or type(data) ~= "table" then
    return nil
  end
  local format = type(data.format) == "table" and data.format or {}
  local info = { duration = tonumber(format.duration) }
  local tags = {}
  local function add_tags(t)
    for k, v in pairs(type(t) == "table" and t or {}) do
      local key = tostring(k):lower()
      tags[key] = tags[key] or clean(v)
    end
  end
  add_tags(format.tags)
  for _, s in ipairs(type(data.streams) == "table" and data.streams or {}) do
    if type(s) ~= "table" then
      return nil
    end
    local disp = type(s.disposition) == "table" and s.disposition or {}
    if s.codec_type == "video" and disp.attached_pic == 1 then
      info.cover = info.cover or sync.to_int(s.index)
    elseif s.codec_type == "video" and not info.video then
      info.video = sync.to_int(s.index)
      info.vcodec = clean(s.codec_name)
      info.width, info.height = sync.to_int(s.width), sync.to_int(s.height)
    elseif s.codec_type == "audio" and not info.acodec then
      info.acodec = clean(s.codec_name)
      info.rate = tonumber(s.sample_rate)
      -- Ogg ve Opus etiketleri akışta taşır.
      add_tags(s.tags)
    end
  end
  info.tags = tags
  return info
end

local function summary(kind, path, info)
  local parts = {}
  local function add(v)
    if v then
      parts[#parts + 1] = v
    end
  end
  local tags = info.tags
  if kind == "music" and tags.title then
    add(tags.artist and (tags.artist .. " — " .. tags.title) or tags.title)
    add(tags.album)
  else
    add(clean(vim.fn.fnamemodify(path, ":t")))
  end
  if kind == "video" and info.width and info.height then
    add(("%dx%d"):format(info.width, info.height))
  end
  add(clock(info.duration))
  add(kind == "video" and info.vcodec or info.acodec)
  return table.concat(parts, "  ")
end

local function detail_lines(kind, path, info)
  local lines = { image.clean_text(vim.fn.fnamemodify(path, ":t"), 255), "" }
  local function add(label, v)
    if v then
      lines[#lines + 1] = label .. ": " .. v
    end
  end
  local tags = info.tags
  add("Başlık", tags.title)
  add("Sanatçı", tags.artist)
  add("Albüm", tags.album)
  add("Yıl", tags.date or tags.year)
  add("Tür", tags.genre)
  add("Süre", clock(info.duration))
  if kind == "video" and info.width and info.height then
    add("Boyut", ("%dx%d"):format(info.width, info.height))
  end
  add("Görüntü", info.vcodec)
  add("Ses", info.acodec and info.rate and ("%s, %.1f kHz"):format(info.acodec, info.rate / 1000) or info.acodec)
  return lines
end

function M.folder_cover(path)
  local dir = vim.fn.fnamemodify(path, ":p:h")
  local scan = uv.fs_scandir(dir)
  if not scan then
    return nil
  end
  local first
  while true do
    local name, typ = uv.fs_scandir_next(scan)
    if not name then
      return first and dir .. "/" .. first
    end
    if (typ == "file" or not typ) and COVER_NAMES[name:lower()] and (not first or name < first) then
      first = name
    end
  end
end

local function current(session, gen)
  return not session.closed and session.gen == gen
end

--- Pencere hâlâ bizde mi? Seçici metin dosyasına geçince kendi buffer'ını koyar.
local function owns_win(session)
  return vim.api.nvim_win_is_valid(session.win) and vim.api.nvim_win_get_buf(session.win) == session.handle.buf
end

local function show_text(session, lines, hl)
  local buf = session.text_buf
  vim.bo[buf].modifiable = true
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false
  vim.api.nvim_buf_clear_namespace(buf, session.ns, 0, -1)
  if hl then
    vim.api.nvim_buf_set_extmark(buf, session.ns, #lines - 1, 0, { end_row = #lines, hl_group = hl })
  end
  session.handle.buf = buf
  if vim.api.nvim_win_get_buf(session.win) ~= buf then
    vim.api.nvim_win_set_buf(session.win, buf)
    sync.sync_wins()
  end
end

local function show_result(session, res)
  if res.image and image.available() then
    local img = image.attach(session.win, res.image, { label = res.label })
    if img then
      session.image = img
      session.handle.buf = img.buf
      if session.on_buf then session.on_buf(img.buf) end
      return
    end
  end
  show_text(session, res.lines)
end

local function cancel(session)
  session.gen = session.gen + 1
  if session.timer then
    if not session.timer:is_closing() then
      session.timer:close()
    end
    session.timer = nil
  end
  if session.job then
    pcall(session.job.kill, session.job, "sigkill")
    session.job = nil
  end
end

--- Yalnızca yerel dosya açılır: çalma listesi benzeri içerik ağa ya da başka adrese çıkamaz.
local function run(session, gen, argv, cb)
  local ok, job = pcall(vim.system, argv, { timeout = TIMEOUT_MS, stderr = false }, function(out)
    vim.schedule(function()
      if current(session, gen) then
        session.job = nil
        if owns_win(session) then
          cb(out)
        end
      end
    end)
  end)
  if ok then
    session.job = job
  else
    cb({ code = 1 })
  end
end

-- ffmpeg yalnızca boruya yazar. İptal edilmiş bir işlem dosya bırakamaz.
local function cache_png(target, data)
  local fd, tmp = uv.fs_mkstemp(target .. ".tmp.XXXXXX")
  if not fd then
    return nil
  end
  local n = uv.fs_write(fd, data, 0)
  uv.fs_close(fd)
  if n == #data and uv.fs_rename(tmp, target) then
    return target
  end
  uv.fs_unlink(tmp)
end

local function extract(session, gen, path, stream, seek, target, cb)
  local argv = { config.ffmpeg, "-nostdin", "-v", "error", "-protocol_whitelist", "file" }
  if seek then
    vim.list_extend(argv, { "-ss", ("%.3f"):format(seek) })
  end
  vim.list_extend(argv, {
    "-i", path,
    "-map", "0:" .. stream,
    "-frames:v", "1",
    -- dar, piksel oranı bilinmiyorsa iw/ih olur. İki kenar da en çok 1280 piksel.
    "-vf", "scale=w='max(1,round(min(1280,min(1280,ih)*dar)))':h='max(1,round(min(ih,min(1280,1280/dar))))',setsar=1",
    "-c:v", "png",
    "-f", "image2pipe",
    "pipe:1",
  })
  run(session, gen, argv, function(out)
    if out.code == 0 and out.stdout and #out.stdout > 0 then
      return cb(cache_png(target, out.stdout))
    end
    if seek then
      -- Dizin bozuksa veya süre yanlışsa baştan dene.
      return extract(session, gen, path, stream, nil, target, cb)
    end
    cb(nil)
  end)
end

local function finish(session, key, res)
  if info_count >= MAX_INFO then
    infos, info_count = {}, 0
  end
  if not infos[key] then
    info_count = info_count + 1
  end
  infos[key] = res
  show_result(session, res)
end

local function load(session, gen, kind, path, key)
  run(session, gen, {
    config.ffprobe,
    "-v",
    "error",
    "-protocol_whitelist",
    "file",
    "-show_entries",
    "format=duration:format_tags=title,artist,album,date,year,genre"
      .. ":stream=index,codec_type,codec_name,width,height,sample_rate"
      .. ":stream_disposition=attached_pic:stream_tags=title,artist,album,date,year,genre",
    "-of",
    "json",
    "-i", path,
  }, function(out)
    local info = out.code == 0 and parse_probe(out.stdout) or nil
    if not info or not (info.video or info.cover or info.acodec) then
      show_text(session, { image.clean_text(vim.fn.fnamemodify(path, ":t"), 255), "", "Okunamadı" }, "ErrorMsg")
      return
    end
    local res = { label = summary(kind, path, info), lines = detail_lines(kind, path, info) }
    local stream = kind == "video" and (info.video or info.cover) or info.cover
    local dir = stream and image.available() and get_cache_dir()
    if not dir then
      res.image = kind == "music" and M.folder_cover(path) or nil
      return finish(session, key, res)
    end
    local target = dir .. "/" .. key .. ".png"
    if uv.fs_stat(target) then
      res.image = target
      return finish(session, key, res)
    end
    -- Açılış karesi çoğu zaman siyahtır.
    local seek = kind == "video" and info.video and info.duration and info.duration > 1 and info.duration * 0.1 or nil
    extract(session, gen, path, stream, seek, target, function(png)
      res.image = png or (kind == "music" and M.folder_cover(path) or nil)
      if not res.image then
        res.lines[#res.lines + 1] = "Görüntü alınamadı"
        return show_text(session, res.lines, "ErrorMsg")
      end
      finish(session, key, res)
    end)
  end)
end

local function open_path(session, kind, path)
  cancel(session)
  local gen = session.gen
  local name = image.clean_text(vim.fn.fnamemodify(path, ":t"), 255)
  local missing = deps.preview(config, mpv.get_config().cmd)
  if missing then
    show_text(session, { name, "", missing }, "ErrorMsg")
    return
  end
  local st = uv.fs_stat(path)
  if not st or st.type ~= "file" then
    show_text(session, { name, "", "Dosya yok" }, "ErrorMsg")
    return
  end

  local key = vim.fn.sha256(("%s\n%d\n%d.%d"):format(path, st.size, st.mtime.sec, st.mtime.nsec))
  local known = infos[key]
  if known and (not known.image or uv.fs_stat(known.image)) then
    show_result(session, known)
    return
  end
  show_text(session, { name, "", "Yükleniyor…" }, nil)
  session.timer = vim.defer_fn(function()
    if current(session, gen) and owns_win(session) then
      session.timer = nil
      load(session, gen, kind, path, key)
    end
  end, DEBOUNCE_MS)
end

local function close(session)
  if session.closed then
    return
  end
  session.closed = true
  if sessions[session.win] == session then
    sessions[session.win] = nil
  end
  cancel(session)
  pcall(vim.api.nvim_del_augroup_by_id, session.augroup)
  if session.image then
    session.image:close()
  end
  -- Pencere kapanırken buffer silinemez.
  vim.schedule(function()
    if vim.api.nvim_buf_is_valid(session.text_buf) then
      pcall(vim.api.nvim_buf_delete, session.text_buf, { force = true })
    end
  end)
end

--- "video" | "music" | nil. Çalma listeleri metin, MIDI ise ffmpeg'in çözemediği bir türdür.
function M.kind(path)
  if type(path) ~= "string" or path == "" or path:find("%z") or path:match("^%a[%w+.-]*://") then
    return nil
  end
  if PLAYLISTS[vim.fn.fnamemodify(path, ":e"):lower()] then
    return nil
  end
  local kind = require("nvgui.open").kind(path)
  return (kind == "video" or kind == "music") and kind or nil
end

function M.supported(path)
  return M.kind(path) ~= nil
end

function M.available()
  return sync.is_attached()
end

--- Dosyanın önizlemesini `win` içine çizer. `handle.buf` gösterilen buffer'dır ve yükleme bitince değişebilir.
function M.attach(win, path, opts)
  local kind = M.kind(path)
  if not kind or not sync.is_attached() or type(win) ~= "number" or not vim.api.nvim_win_is_valid(win) then
    return nil
  end
  win = win == 0 and vim.api.nvim_get_current_win() or win
  path = vim.fn.fnamemodify(path, ":p")
  local session = sessions[win]
  if session and not vim.api.nvim_buf_is_valid(session.text_buf) then
    close(session)
    session = nil
  end
  if not session then
    local buf = vim.api.nvim_create_buf(false, true)
    vim.bo[buf].bufhidden = "hide"
    session = {
      win = win,
      text_buf = buf,
      ns = vim.api.nvim_create_namespace("nvgui_media"),
      gen = 0,
      augroup = vim.api.nvim_create_augroup("nvgui_media_win_" .. win, { clear = true }),
    }
    session.handle = {
      buf = buf,
      close = function()
        close(session)
      end,
    }
    vim.api.nvim_create_autocmd("WinClosed", {
      group = session.augroup,
      pattern = tostring(win),
      callback = function()
        close(session)
      end,
    })
    vim.api.nvim_create_autocmd("VimLeavePre", {
      group = session.augroup,
      callback = function()
        cancel(session)
      end,
    })
    vim.api.nvim_create_autocmd("BufWipeout", {
      group = session.augroup,
      buffer = buf,
      callback = function()
        close(session)
      end,
    })
    sessions[win] = session
  end
  session.on_buf = opts and opts.on_buf
  open_path(session, kind, path)
  return session.handle
end

function M.setup(opts)
  local next_config = vim.deepcopy(config)
  for _, key in ipairs({ "ffmpeg", "ffprobe" }) do
    if opts[key] ~= nil then
      if type(opts[key]) ~= "string" or opts[key] == "" then
        error("nvgui: preview." .. key .. " boş olmayan bir dize olmalı", 3)
      end
      next_config[key] = opts[key]
    end
  end
  if opts.telescope ~= nil then
    next_config.telescope = opts.telescope == true
  end
  config = next_config
  return config
end

return M
