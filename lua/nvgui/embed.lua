-- Terminal köprüsü sunucusu: :terminal içindeki dış programların resim/video yüzeylerini yönetir.
local source = require("nvgui.app.source")

local M = {}

local MAX_ID = 111
local MAX_ROWS = 112
local MAX_COLS = 2000
local MAX_PATH = 16384
local MAX_PPID_DEPTH = 64
local POLL_INTERVAL_MS = 1000
local VIDEO_INTERVAL_MS = 250

local clients = {}
local clients_by_buf = {}
local poll_timer = nil
local unsub_sync = nil
local last_gui_chan = nil
local tty_yielded = false

local function load_sync()
  local ok, mod = pcall(require, "nvgui.sync")
  return ok and mod or nil
end

local function is_finite(v)
  return type(v) == "number" and v == v and v ~= math.huge and v ~= -math.huge
end

local function valid_int(v, min_v, max_v)
  if not is_finite(v) or v ~= math.floor(v) or v < min_v or v > max_v then
    return nil
  end
  return v
end

local function valid_num(v, min_v, max_v)
  if not is_finite(v) or v < min_v or v > max_v then
    return nil
  end
  return v
end

local function valid_chan(v)
  return valid_int(v, 1, 2 ^ 53 - 1)
end

local function valid_abs_path(v)
  if type(v) ~= "string" or v == "" or #v > MAX_PATH then
    return nil
  end
  if v:sub(1, 1) ~= "/" or v:find("[%z\r\n]") then
    return nil
  end
  return v
end

local function valid_bg(v)
  if type(v) ~= "string" or not v:match("^#%x%x%x%x%x%x$") then
    return nil
  end
  return v
end

local function chan_alive(chan)
  local ok, info = pcall(vim.api.nvim_get_chan_info, chan)
  return ok and type(info) == "table" and next(info) ~= nil
end

local function has_foreign_ui()
  local sync = load_sync()
  local gui_chan = sync and sync.get_chan() or nil
  local ok, uis = pcall(vim.api.nvim_list_uis)
  if not ok or type(uis) ~= "table" then
    return false
  end
  for i = 1, #uis do
    local chan = uis[i] and uis[i].chan
    if type(chan) == "number" and chan ~= gui_chan then
      return true
    end
  end
  return false
end

local function is_gui_active()
  local sync = load_sync()
  return sync ~= nil and sync.is_attached() and not tty_yielded
end

local function close_timer(timer)
  if not timer then
    return
  end
  pcall(function()
    timer:stop()
    if not timer:is_closing() then
      timer:close()
    end
  end)
end

local function cancel_video_timer(rec)
  if rec.video_timer then
    local t = rec.video_timer
    rec.video_timer = nil
    close_timer(t)
  end
  rec.video_pending = nil
end

local function stop_poll_if_empty()
  if next(clients) ~= nil then
    return
  end
  if poll_timer then
    local t = poll_timer
    poll_timer = nil
    close_timer(t)
  end
  if unsub_sync then
    unsub_sync()
    unsub_sync = nil
  end
  last_gui_chan = nil
  tty_yielded = false
end

local function clear_embed(client, rec)
  if not rec.sent then
    return
  end
  rec.sent = nil
  local sync = load_sync()
  if sync and sync.is_attached() then
    sync.notify("embed_remove", { app = client.buf, id = rec.id })
  end
end

local function sync_embed(client, rec)
  if not is_gui_active() then
    return
  end
  local sync = load_sync()
  if not sync then
    return
  end
  local src = rec.source and rec.source:buf() or nil
  if not src then
    clear_embed(client, rec)
    return
  end
  local d = {
    app = client.buf,
    id = rec.id,
    source = src,
    rows = rec.rows,
    cols = rec.cols,
  }
  local prev = rec.sent
  if not prev or prev.source ~= d.source or prev.rows ~= d.rows or prev.cols ~= d.cols then
    if sync.notify("embed", d) then
      rec.sent = d
    end
  end
end

local function destroy_surface(client, id)
  local rec = client.surfaces[id]
  if not rec then
    return
  end
  client.surfaces[id] = nil
  cancel_video_timer(rec)
  if rec.source then
    rec.source:stop()
    rec.source = nil
  end
  clear_embed(client, rec)
end

local function destroy_client(chan)
  local client = clients[chan]
  if not client then
    return
  end
  clients[chan] = nil
  if clients_by_buf[client.buf] == client then
    clients_by_buf[client.buf] = nil
  end
  if client.augroup then
    pcall(vim.api.nvim_del_augroup_by_id, client.augroup)
    client.augroup = nil
  end
  local ids = {}
  for id in pairs(client.surfaces) do
    ids[#ids + 1] = id
  end
  table.sort(ids)
  for i = 1, #ids do
    destroy_surface(client, ids[i])
  end
  stop_poll_if_empty()
end

local function notify_client(chan, payload)
  local ok, err = pcall(vim.rpcnotify, chan, "nvgui_embed", payload)
  if not ok and tostring(err):find("Invalid channel", 1, true) then
    destroy_client(chan)
  end
end

local function send_video_event(client, rec, info)
  notify_client(client.chan, {
    event = "video",
    id = rec.id,
    time = info.time,
    duration = info.duration,
    paused = info.paused,
    ended = info.ended,
  })
end

local function queue_video_event(client, rec, info)
  local now = vim.uv.now()
  local elapsed = now - (rec.last_video_ms or 0)
  if rec.last_video_ms == 0 or elapsed >= VIDEO_INTERVAL_MS then
    cancel_video_timer(rec)
    rec.last_video_ms = now
    send_video_event(client, rec, info)
    return
  end
  rec.video_pending = info
  if rec.video_timer then
    return
  end
  local wait = math.max(1, VIDEO_INTERVAL_MS - elapsed)
  local timer = vim.uv.new_timer()
  if not timer then
    return
  end
  rec.video_timer = timer
  timer:start(wait, 0, vim.schedule_wrap(function()
    if rec.video_timer == timer then
      rec.video_timer = nil
      close_timer(timer)
    end
    if clients[client.chan] ~= client or client.surfaces[rec.id] ~= rec then
      return
    end
    local pending = rec.video_pending
    rec.video_pending = nil
    if pending then
      rec.last_video_ms = vim.uv.now()
      send_video_event(client, rec, pending)
    end
  end))
end

local function start_and_sync(client, rec)
  if not rec.source:start() then
    notify_client(client.chan, {
      event = "error",
      id = rec.id,
      message = tostring(rec.source.error or "üretici başlatılamadı"),
    })
    return false
  end
  sync_embed(client, rec)
  return true
end

local function ensure_and_sync(client, rec)
  if not rec.source:ensure() then
    notify_client(client.chan, {
      event = "error",
      id = rec.id,
      message = tostring(rec.source.error or "üretici başlatılamadı"),
    })
    return false
  end
  sync_embed(client, rec)
  return true
end

local function client_snapshot()
  local list = {}
  for _, c in pairs(clients) do
    list[#list + 1] = c
  end
  return list
end

local function on_sync_event(event, chan)
  local sync = load_sync()
  local list = client_snapshot()
  if event == "attach" then
    local chan_changed = last_gui_chan ~= chan
    last_gui_chan = chan
    tty_yielded = has_foreign_ui()
    local active = is_gui_active()
    for i = 1, #list do
      local c = list[i]
      if clients[c.chan] == c then
        for _, rec in pairs(c.surfaces) do
          rec.sent = nil
          if chan_changed then
            cancel_video_timer(rec)
            rec.source:stop()
          end
          rec.source:clear_error()
          if active then
            start_and_sync(c, rec)
          end
        end
        notify_client(c.chan, { event = "attached", attached = active })
      end
    end
  elseif event == "detach" then
    last_gui_chan = nil
    tty_yielded = false
    for i = 1, #list do
      local c = list[i]
      if clients[c.chan] == c then
        for _, rec in pairs(c.surfaces) do
          rec.sent = nil
          cancel_video_timer(rec)
          rec.source:stop()
        end
        notify_client(c.chan, { event = "attached", attached = false })
      end
    end
  elseif event == "ui_enter" then
    tty_yielded = true
    for i = 1, #list do
      local c = list[i]
      if clients[c.chan] == c then
        for _, rec in pairs(c.surfaces) do
          clear_embed(c, rec)
        end
        notify_client(c.chan, { event = "attached", attached = false })
      end
    end
  elseif event == "ui_leave" then
    if not has_foreign_ui() then
      tty_yielded = false
      local active = sync ~= nil and sync.is_attached()
      for i = 1, #list do
        local c = list[i]
        if clients[c.chan] == c then
          for _, rec in pairs(c.surfaces) do
            rec.sent = nil
            if active and not rec.source.error then
              ensure_and_sync(c, rec)
            end
          end
          notify_client(c.chan, { event = "attached", attached = active })
        end
      end
    end
  end
end

local function ensure_sync_sub()
  if unsub_sync then
    return
  end
  local sync = load_sync()
  if sync and type(sync.subscribe) == "function" then
    last_gui_chan = sync.get_chan()
    tty_yielded = has_foreign_ui()
    unsub_sync = sync.subscribe(on_sync_event)
  end
end

local function poll_clients()
  local list = client_snapshot()
  for i = 1, #list do
    local c = list[i]
    if not vim.api.nvim_buf_is_valid(c.buf) or not chan_alive(c.chan) then
      destroy_client(c.chan)
    end
  end
  stop_poll_if_empty()
end

local function ensure_poll_timer()
  if poll_timer then
    return
  end
  local timer = vim.uv.new_timer()
  if not timer then
    return
  end
  poll_timer = timer
  timer:start(POLL_INTERVAL_MS, POLL_INTERVAL_MS, vim.schedule_wrap(poll_clients))
end

local function find_term_buf(pid)
  local by_pid = {}
  local ok_bufs, bufs = pcall(vim.api.nvim_list_bufs)
  if not ok_bufs or type(bufs) ~= "table" then
    return nil
  end
  for i = 1, #bufs do
    local buf = bufs[i]
    if vim.api.nvim_buf_is_valid(buf) then
      local ok_p, job_pid = pcall(function()
        return vim.b[buf].terminal_job_pid
      end)
      if ok_p and type(job_pid) == "number" and job_pid > 0 then
        by_pid[job_pid] = buf
      end
    end
  end

  local cur = pid
  local seen = {}
  for _ = 1, MAX_PPID_DEPTH do
    if by_pid[cur] then
      return by_pid[cur]
    end
    seen[cur] = true
    local ok_i, proc = pcall(vim.api.nvim_get_proc, cur)
    if not ok_i or type(proc) ~= "table" then
      break
    end
    local ppid = proc.ppid
    if type(ppid) ~= "number" or ppid <= 0 or seen[ppid] then
      break
    end
    cur = ppid
  end
  return nil
end

local function resolve_client(args)
  if type(args) ~= "table" then
    return nil
  end
  local chan = valid_chan(args.chan)
  if not chan then
    return nil
  end
  local client = clients[chan]
  if not client then
    return nil
  end
  if not vim.api.nvim_buf_is_valid(client.buf) or not chan_alive(chan) then
    destroy_client(chan)
    return nil
  end
  return client
end

function M.hello(args)
  if type(args) ~= "table" then
    return { ok = false, error = "geçersiz argüman" }
  end
  if args.v ~= 1 then
    return { ok = false, error = "desteklenmeyen protokol sürümü" }
  end
  local chan = valid_chan(args.chan)
  if not chan or not chan_alive(chan) then
    return { ok = false, error = "geçersiz kanal" }
  end
  local pid = valid_int(args.pid, 1, 2 ^ 31 - 1)
  if not pid then
    return { ok = false, error = "geçersiz pid" }
  end
  local buf = find_term_buf(pid)
  if not buf then
    return { ok = false, error = "terminal buffer bulunamadı" }
  end

  -- Aynı terminal buffer'dan yeni hello, önceki istemcinin kayıtlarını temizler.
  local prev = clients_by_buf[buf]
  if prev then
    destroy_client(prev.chan)
  end
  if clients[chan] then
    destroy_client(chan)
  end

  local client = {
    chan = chan,
    buf = buf,
    surfaces = {},
    augroup = vim.api.nvim_create_augroup("nvgui_embed_" .. chan, { clear = true }),
  }
  clients[chan] = client
  clients_by_buf[buf] = client

  vim.api.nvim_create_autocmd({ "BufWipeout", "TermClose" }, {
    group = client.augroup,
    buffer = buf,
    callback = function()
      if clients[chan] == client then
        destroy_client(chan)
      end
    end,
  })

  ensure_sync_sub()
  ensure_poll_timer()
  return { ok = true, attached = is_gui_active() }
end

function M.set(args)
  local client = resolve_client(args)
  if not client then
    return
  end
  local id = valid_int(args.id, 1, MAX_ID)
  local kind = args.kind
  local path = valid_abs_path(args.path)
  local rows = valid_int(args.rows, 1, MAX_ROWS)
  local cols = valid_int(args.cols, 1, MAX_COLS)
  if not id or (kind ~= "image" and kind ~= "video") or not path or not rows or not cols then
    return
  end
  if args.paused ~= nil and type(args.paused) ~= "boolean" then
    return
  end
  if args.volume ~= nil and not valid_num(args.volume, 0, 100) then
    return
  end
  if args.background ~= nil and not valid_bg(args.background) then
    return
  end

  local existing = client.surfaces[id]
  -- Kenar rengi üreticinin başlangıç seçeneğidir; tema değişince resim yeniden açılır.
  local same_bg = existing and (kind == "video" or args.background == nil or existing.background == args.background)
  if existing and existing.kind == kind and existing.path == path and same_bg then
    existing.rows = rows
    existing.cols = cols
    if is_gui_active() then
      sync_embed(client, existing)
    end
    return
  end

  destroy_surface(client, id)

  local rec = {
    id = id,
    kind = kind,
    path = path,
    rows = rows,
    cols = cols,
    background = args.background,
    sent = nil,
    last_video_ms = 0,
    video_timer = nil,
    video_pending = nil,
  }
  rec.source = source.new({
    kind = kind,
    path = path,
    volume = args.volume,
    paused = args.paused == true,
    background = args.background or require("nvgui.app.screen").background(),
    on_ready = function()
      if clients[client.chan] ~= client or client.surfaces[id] ~= rec then
        return
      end
      sync_embed(client, rec)
      notify_client(client.chan, { event = "ready", id = id })
    end,
    on_error = function(msg)
      if clients[client.chan] ~= client or client.surfaces[id] ~= rec then
        return
      end
      clear_embed(client, rec)
      notify_client(client.chan, {
        event = "error",
        id = id,
        message = tostring(msg or "yüzey hatası"),
      })
    end,
    on_video = function(info)
      if clients[client.chan] ~= client or client.surfaces[id] ~= rec then
        return
      end
      queue_video_event(client, rec, info)
    end,
  })

  client.surfaces[id] = rec
  if is_gui_active() then
    start_and_sync(client, rec)
  end
end

function M.video(args)
  local client = resolve_client(args)
  if not client then
    return
  end
  local id = valid_int(args.id, 1, MAX_ID)
  if not id then
    return
  end
  local rec = client.surfaces[id]
  if not rec or rec.kind ~= "video" or not rec.source then
    return
  end
  if args.pause ~= nil and type(args.pause) ~= "boolean" then
    return
  end
  if args.volume ~= nil and not valid_num(args.volume, 0, 100) then
    return
  end
  if args.seek ~= nil and not valid_num(args.seek, -1e9, 1e9) then
    return
  end
  if args.relative ~= nil and type(args.relative) ~= "boolean" then
    return
  end

  if args.pause ~= nil then
    rec.source:set_paused(args.pause)
  end
  if args.volume ~= nil then
    rec.source:set_volume(args.volume)
  end
  if args.seek ~= nil then
    rec.source:seek(args.seek, args.relative == true)
  end
end

function M.remove(args)
  local client = resolve_client(args)
  if not client then
    return
  end
  local id = valid_int(args.id, 1, MAX_ID)
  if not id then
    return
  end
  destroy_surface(client, id)
end

function M.bye(args)
  local client = resolve_client(args)
  if not client then
    return
  end
  destroy_client(client.chan)
end

return M
