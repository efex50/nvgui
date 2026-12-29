-- `# %%` hücreli Python dosyaları ve `.ipynb` için Jupyter çalıştırma (`:Nvgui jupyter`).
--
-- Çekirdek `python/nvgui_jupyter/bridge.py` üzerinden yönetilir. Çıktı hücrenin
-- altında virt_lines olarak durur; grafikler `nvgui-image` bölmesinde açılır.
local M = {}

local NS = vim.api.nvim_create_namespace("nvgui_jupyter")
local NS_OUT = vim.api.nvim_create_namespace("nvgui_jupyter_output")

M.COMMANDS = { "run", "run_all", "run_above", "interrupt", "restart", "stop", "output" }

local MAX_STREAM = 200000
local MAX_LINE = 400
-- Deftere yazılacak akış çıktısının üst sınırı (bayt).
local MAX_SAVED_STREAM = 4 * 1024 * 1024
local PAN_FRACTION = 0.15
local ZOOM = 1.25

local config = {
  python = nil,
  keys = {},
  max_lines = 12,
}

local sessions = {}
local raw_notebooks = {} -- buf -> diskteki son JSON
local broken = {} -- buf -> neden
local group = vim.api.nvim_create_augroup("nvgui_jupyter", { clear = true })

local function notify(msg, level)
  vim.notify("nvgui jupyter: " .. msg, level or vim.log.levels.ERROR)
end

local function one_line(text, limit)
  return vim.fn.strcharpart(vim.trim((tostring(text):gsub("%c+", " "))), 0, limit or 300)
end

local function script_dir()
  local source = debug.getinfo(1, "S").source:sub(2)
  return vim.fn.fnamemodify(source, ":p:h:h:h") .. "/python/nvgui_jupyter"
end

local function python()
  local path = config.python
  if path then
    -- `fnamemodify` `~` açar ama kabuk çalıştırmaz.
    return path:find("/", 1, true) and vim.fn.fnamemodify(path, ":p") or path
  end
  local venv = vim.env.VIRTUAL_ENV
  if venv and vim.fn.executable(venv .. "/bin/python") == 1 then
    return venv .. "/bin/python"
  end
  return "python3"
end

local function check_python()
  local exe = python()
  if vim.fn.executable(exe) == 1 then
    return exe
  end
  notify("Jupyter desteklenmiyor: Python bulunamadı: " .. exe .. " (Fedora: sudo dnf install --setopt=install_weak_deps=False python3-ipykernel python3-jupyter-client) · setup({ jupyter = { python = \"/yol/venv/bin/python\" } })")
  return nil
end

-- Metin ----------------------------------------------------------------------

--- ANSI kaçışlarını ve satır başı (`\r`) ile üzerine yazılanları temizler.
function M.clean(text)
  text = tostring(text)
    :gsub("\27%][^\7\27]*\7", "")
    :gsub("\27%[[0-?]*[ -/]*[@-~]", "")
    :gsub("\27.", "")
    :gsub("\r\n", "\n")
  local lines = vim.split(text, "\n", { plain = true })
  for i, line in ipairs(lines) do
    line = line:gsub("\r+$", ""):match("[^\r]*$")
    while line:find("\8", 1, true) do
      local next_line, n = line:gsub("[^\8]\8", "", 1)
      line = n > 0 and next_line or line:gsub("\8", "")
    end
    lines[i] = line:gsub("[%z\1-\8\11-\31\127]", "")
  end
  return table.concat(lines, "\n")
end

--- Buffer'daki hücreler: `{ first, last, code, source, hash }` (0 tabanlı satırlar).
function M.cells(buf)
  local lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
  local is_notebook = raw_notebooks[buf] ~= nil
  local cells = {}
  local current
  local function finish(last)
    if not current then
      return
    end
    current.last = last
    local body = {}
    for row = current.marker and current.first + 1 or current.first, last do
      local line = lines[row + 1]
      if is_notebook and current.code then
        local prefix, slashes, rest = line:match("^(# ?)(\\+)%%%%(.*)$")
        if prefix then
          line = prefix .. slashes:sub(2) .. "%%" .. rest
        end
      end
      body[#body + 1] = line
    end
    while #body > 0 and vim.trim(body[#body]) == "" do
      body[#body] = nil
    end
    current.source = table.concat(body, "\n")
    current.hash = vim.fn.sha256(current.source)
    -- Çıktı, sondaki boş satırların üstünde durur.
    current.bottom = math.max(current.first, current.first + #body - (current.marker and 0 or 1))
    if current.marker or current.source ~= "" then
      cells[#cells + 1] = current
    end
  end
  for i, line in ipairs(lines) do
    local header_rest = line:match("^# ?%%%%(.*)$")
    if header_rest then
      finish(i - 2)
      local rest = vim.trim(header_rest)
      local text = rest:match("^%[markdown%]") or rest:match("^%[md%]") or rest:match("^%[raw%]")
      current = { first = i - 1, marker = true, code = not text }
    elseif not current then
      current = { first = i - 1, code = true }
    end
  end
  finish(#lines - 1)
  return cells
end

local function cell_index(cells, row)
  for i = #cells, 1, -1 do
    if row >= cells[i].first then
      return row <= cells[i].last and i or nil
    end
  end
  return nil
end

-- Çıktı ----------------------------------------------------------------------

local function output_lines(rec)
  local out = {}
  for _, chunk in ipairs(rec.chunks) do
    local hl = chunk.type == "error" and "ErrorMsg" or "Comment"
    local text = M.clean(chunk.text):gsub("\n$", "")
    if text ~= "" then
      for _, line in ipairs(vim.split(text, "\n", { plain = true })) do
        out[#out + 1] = { line, hl }
      end
    end
  end
  return out
end

local STATE = {
  running = "çalışıyor",
  error = "hata",
  aborted = "iptal",
  dead = "çekirdek öldü",
}

local function header(rec)
  local parts = { rec.count and ("Çıktı [" .. rec.count .. "]") or "Çıktı" }
  if STATE[rec.state] then
    parts[#parts + 1] = STATE[rec.state]
  end
  return "── " .. table.concat(parts, " · ")
end

local function clear_virt(session, rec)
  if rec.out and vim.api.nvim_buf_is_valid(session.buf) then
    pcall(vim.api.nvim_buf_del_extmark, session.buf, NS_OUT, rec.out)
  end
  rec.out = nil
end

local function render(session, rec)
  if rec.dormant or not rec.row_out then
    return clear_virt(session, rec)
  end
  local lines = output_lines(rec)
  local virt = { { { header(rec), rec.state == "error" and "ErrorMsg" or "NonText" } } }
  local max = config.max_lines
  -- Hatada son satır (ileti) en değerlisidir: baş ve son birlikte gösterilir.
  local hidden = math.max(0, #lines - max)
  local head = hidden > 0 and math.ceil(max / 2) or #lines
  local tail = hidden > 0 and max - head or 0
  local function push(line)
    local text = line[1]:gsub("\t", "    ")
    virt[#virt + 1] = { { vim.fn.strcharpart(text, 0, MAX_LINE), line[2] } }
  end
  for i = 1, head do
    push(lines[i])
  end
  if hidden > 0 then
    virt[#virt + 1] = { { "… " .. hidden .. " satır daha (:Nvgui jupyter output)", "NonText" } }
    for i = #lines - tail + 1, #lines do
      push(lines[i])
    end
  end
  local row = math.min(rec.row_out, vim.api.nvim_buf_line_count(session.buf) - 1)
  rec.out = vim.api.nvim_buf_set_extmark(session.buf, NS_OUT, row, 0, { id = rec.out, virt_lines = virt })
end

local function anchor(session, rec, row)
  local line = vim.api.nvim_buf_get_lines(session.buf, row, row + 1, false)[1] or ""
  rec.mark = vim.api.nvim_buf_set_extmark(session.buf, NS, row, 0, {
    id = rec.mark,
    end_row = row,
    end_col = #line,
    invalidate = true,
    undo_restore = false,
  })
end

local function mark_row(session, rec)
  local pos = vim.api.nvim_buf_get_extmark_by_id(session.buf, NS, rec.mark, { details = true })
  if not pos[1] or (pos[3] and pos[3].invalid) then
    return nil
  end
  return pos[1]
end

--- Kayıtları hücrelere yeniden bağlar; hücre taşınsa da çıktı onunla gider.
function M.reposition(buf)
  local session = sessions[buf]
  if not session or not vim.api.nvim_buf_is_loaded(buf) then
    return
  end
  local cells = M.cells(buf)
  local claimed = {}
  local pending = {}
  for _, rec in ipairs(session.records) do
    local row = mark_row(session, rec)
    local i = row and cell_index(cells, row)
    if i and not claimed[i] and cells[i].hash == rec.hash then
      claimed[i] = rec
    else
      pending[#pending + 1] = { rec = rec, at = i }
    end
  end
  for _, item in ipairs(pending) do
    -- Yerinde düzenlenen hücre; aynı eski kodu taşıyan başka hücreye sıçramasın.
    if not item.done and item.at and not claimed[item.at] and cells[item.at].source ~= "" then
      claimed[item.at] = item.rec
      item.rec.hash = cells[item.at].hash
      item.done = true
    end
  end
  for _, item in ipairs(pending) do
    for i, cell in ipairs(cells) do
      if not item.done and not claimed[i] and cell.hash == item.rec.hash then
        claimed[i] = item.rec
        item.done = true
      end
    end
  end
  for _, rec in ipairs(session.records) do
    rec.dormant, rec.row_out = true, nil
  end
  for i, rec in pairs(claimed) do
    rec.dormant, rec.row_out = false, cells[i].bottom
    anchor(session, rec, cells[i].first)
  end
  for _, rec in ipairs(session.records) do
    render(session, rec)
  end
end

local function record_at(session, row)
  local cells = M.cells(session.buf)
  local i = cell_index(cells, row)
  if not i then
    return nil
  end
  for _, rec in ipairs(session.records) do
    if not rec.dormant and mark_row(session, rec) == cells[i].first then
      return rec
    end
  end
  return nil
end

local function schedule_render(session, rec)
  session.dirty[rec] = true
  if session.render_scheduled then
    return
  end
  session.render_scheduled = true
  -- Durmadan yazdıran hücre arayüzü kilitlemesin.
  vim.defer_fn(function()
    session.render_scheduled = false
    local dirty = session.dirty
    session.dirty = {}
    if vim.api.nvim_buf_is_loaded(session.buf) then
      for item in pairs(dirty) do
        if vim.tbl_contains(session.records, item) then
          render(session, item)
        end
      end
    end
  end, 40)
end

-- Grafik bölmesi -------------------------------------------------------------

local function plot_alive(session)
  local plot = session.plot
  return plot
    and vim.api.nvim_win_is_valid(plot.win)
    and vim.api.nvim_buf_is_valid(plot.handle.buf)
    and vim.api.nvim_win_get_buf(plot.win) == plot.handle.buf
end

local function send(session, message)
  if not session.job then
    return false
  end
  return pcall(vim.fn.chansend, session.job, vim.json.encode(message) .. "\n")
end

local function send_view(session)
  local view = session.view
  if view.busy or not view.pending or not view.fid then
    return
  end
  local p = view.pending
  view.pending = nil
  view.busy = true
  session.seq = session.seq + 1
  view.req = session.seq
  send(session, {
    op = "view",
    req = view.req,
    fid = view.fid,
    action = p.reset and "reset" or "move",
    dx = p.dx,
    dy = p.dy,
    factor = p.factor,
  })
end

--- Basışlar birikir; çekirdek meşgulken tek istek yolda olur.
function M.view(buf, dx, dy, factor)
  local session = sessions[buf]
  if not session or not session.view.fid then
    notify("etkileşimli grafik yok; hücreyi yeniden çalıştırın", vim.log.levels.WARN)
    return false
  end
  local p = session.view.pending or { dx = 0, dy = 0, factor = 1 }
  if dx == nil then
    p = { dx = 0, dy = 0, factor = 1, reset = true }
  else
    p.dx, p.dy, p.factor = p.dx + dx, p.dy + dy, p.factor * (factor or 1)
  end
  session.view.pending = p
  send_view(session)
  return true
end

local function plot_keys(session, handle)
  local buf = session.buf
  local function map(lhs, dx, dy, factor, desc)
    vim.keymap.set("n", lhs, function()
      M.view(buf, dx, dy, factor)
    end, { buffer = handle.buf, nowait = true, silent = true, desc = "nvgui jupyter: " .. desc })
  end
  for _, lhs in ipairs({ "h", "<Left>" }) do
    map(lhs, -PAN_FRACTION, 0, 1, "sola")
  end
  for _, lhs in ipairs({ "l", "<Right>" }) do
    map(lhs, PAN_FRACTION, 0, 1, "sağa")
  end
  for _, lhs in ipairs({ "j", "<Down>" }) do
    map(lhs, 0, -PAN_FRACTION, 1, "aşağı")
  end
  for _, lhs in ipairs({ "k", "<Up>" }) do
    map(lhs, 0, PAN_FRACTION, 1, "yukarı")
  end
  for _, lhs in ipairs({ "+", "<ScrollWheelUp>" }) do
    map(lhs, 0, 0, ZOOM, "yakınlaştır")
  end
  for _, lhs in ipairs({ "-", "<ScrollWheelDown>" }) do
    map(lhs, 0, 0, 1 / ZOOM, "uzaklaştır")
  end
  for _, lhs in ipairs({ "0", "=" }) do
    map(lhs, nil, nil, nil, "sıfırla")
  end
end

local function show_plot(session, path, fid)
  local image = require("nvgui.image")
  if not require("nvgui.sync").is_attached() or not image.available() then
    return false
  end
  if plot_alive(session) then
    if session.plot.handle:set(path) then
      return true
    end
    local plot = session.plot
    session.plot = nil
    pcall(plot.handle.close, plot.handle)
  end
  local previous = vim.api.nvim_get_current_win()
  if not pcall(vim.cmd, "botright vsplit") then
    return false
  end
  local win = vim.api.nvim_get_current_win()
  local handle = image.attach(win, path)
  if vim.api.nvim_win_is_valid(previous) then
    vim.api.nvim_set_current_win(previous)
  end
  if not handle then
    pcall(vim.api.nvim_win_close, win, true)
    return false
  end
  session.plot = { win = win, handle = handle }
  plot_keys(session, handle)
  return true
end

local function open_figure(session, figure)
  session.view = { fid = figure.fid }
  return show_plot(session, figure.path, figure.fid)
end

-- Köprü ----------------------------------------------------------------------

local function finish_all(session, state)
  for _, rec in pairs(session.byreq) do
    rec.state = state
    schedule_render(session, rec)
  end
  session.byreq = {}
  session.view = {}
end

local function append(rec, type_, text, name)
  local last = rec.chunks[#rec.chunks]
  if last and last.type == type_ and last.name == name and type_ == "stream" then
    last.text = last.text .. text
    if #last.text > MAX_STREAM then
      -- En yeni çıktı tutulur.
      local cut = last.text:sub(-MAX_STREAM / 2)
      last.text = "[eski çıktı kırpıldı]\n" .. (cut:match("\n(.*)$") or cut)
    end
  else
    rec.chunks[#rec.chunks + 1] = { type = type_, text = text, name = name }
  end
end

--- Deftere yazılacak akış parçaları; sınır aşılınca en eskiler atılır.
local function record_stream(rec, name, text)
  local last = rec.nb[#rec.nb]
  if not last or last.name ~= name then
    last = { name = name, parts = {}, size = 0 }
    rec.nb[#rec.nb + 1] = last
  end
  last.parts[#last.parts + 1] = text
  last.size = last.size + #text
  while last.size > MAX_SAVED_STREAM and #last.parts > 1 do
    last.size = last.size - #table.remove(last.parts, 1)
  end
end

function M._on_event(session, msg)
  local ev = msg.ev
  if ev == "ready" then
    session.ready = true
    return
  elseif ev == "fatal" then
    session.fatal = true
    notify(one_line(msg.message, 600))
    finish_all(session, "aborted")
    return
  elseif ev == "dead" then
    finish_all(session, "dead")
    notify("çekirdek öldü; yeniden çalıştırınca yenisi başlar", vim.log.levels.WARN)
    return
  elseif ev == "view" then
    local view = session.view
    if msg.req ~= view.req then
      return
    end
    view.busy = false
    if msg.error then
      view.pending = nil
      notify(one_line(msg.error), vim.log.levels.WARN)
      return
    end
    if msg.fid == view.fid then
      session.limits = msg.axes
      if plot_alive(session) then
        session.plot.handle:set(msg.path)
      end
      send_view(session)
    end
    return
  end

  local rec = session.byreq[msg.id]
  -- Yeniden çalıştırılan ya da iptal edilen hücrenin geç gelen iletisi.
  if not rec or rec.req ~= msg.id then
    return
  end
  if rec.clear_next and ev ~= "done" and ev ~= "clear" then
    rec.chunks, rec.figures, rec.nb, rec.clear_next = {}, {}, {}, nil
  end
  if msg.nb then
    rec.nb[#rec.nb + 1] = { json = msg.nb }
  end
  if ev == "stream" then
    record_stream(rec, msg.name, msg.text)
    append(rec, "stream", msg.text, msg.name)
  elseif ev == "text" then
    append(rec, "text", msg.text)
  elseif ev == "clear" then
    rec.clear_next = true
  elseif ev == "image" or ev == "figure" then
    local figure = { path = msg.path, fid = ev == "figure" and msg.fid or nil }
    rec.figures[#rec.figures + 1] = figure
    local shown = vim.api.nvim_buf_is_loaded(session.buf) and open_figure(session, figure)
    append(rec, "text", shown and "[grafik bölmede]" or ("[grafik: " .. msg.path .. "]"))
  elseif ev == "error" then
    local trace = type(msg.traceback) == "table" and table.concat(msg.traceback, "\n") or ""
    if trace == "" then
      trace = tostring(msg.ename) .. ": " .. tostring(msg.evalue)
    end
    append(rec, "error", trace)
  elseif ev == "done" then
    rec.state = msg.status == "ok" and "ok" or (msg.status == "error" and "error" or msg.status)
    rec.count = type(msg.count) == "number" and msg.count or rec.count
    session.byreq[msg.id] = nil
    -- Yeni çıktılar kaydedilmeyi bekliyor (`:x` de yazsın).
    if rec.state ~= "aborted" and raw_notebooks[session.buf] then
      vim.bo[session.buf].modified = true
    end
  end
  schedule_render(session, rec)
end

local function start(session)
  if session.job then
    return true
  end
  local exe = check_python()
  if not exe then
    return false
  end
  local name = vim.api.nvim_buf_get_name(session.buf)
  local cwd = name ~= "" and vim.fn.fnamemodify(name, ":p:h") or vim.fn.getcwd()
  if vim.fn.isdirectory(cwd) == 0 then
    cwd = vim.fn.getcwd()
  end
  local partial = ""
  local errors = {}
  session.fatal = false
  local job
  job = vim.fn.jobstart({ exe, "-u", script_dir() .. "/bridge.py" }, {
    cwd = cwd,
    on_stdout = function(_, data)
      data[1] = partial .. data[1]
      partial = table.remove(data)
      for _, line in ipairs(data) do
        local ok, msg = pcall(vim.json.decode, line)
        if ok and type(msg) == "table" and session.job == job then
          local handled, err = pcall(M._on_event, session, msg)
          if not handled then
            notify(one_line(err))
          end
        end
      end
    end,
    on_stderr = function(_, data)
      for _, line in ipairs(data) do
        if line ~= "" then
          errors[#errors + 1] = line
          if #errors > 20 then
            table.remove(errors, 1)
          end
        end
      end
    end,
    on_exit = function(_, code)
      if session.job ~= job then
        return
      end
      session.job, session.ready = nil, false
      finish_all(session, "dead")
      if code ~= 0 and not session.fatal then
        notify("köprü sonlandı (kod " .. code .. "): " .. one_line(errors[#errors] or ""))
      end
    end,
  })
  if job <= 0 then
    notify("köprü başlatılamadı: " .. exe)
    return false
  end
  session.job = job
  return true
end

local function stop(session)
  local job = session.job
  if not job then
    return false
  end
  send(session, { op = "shutdown" })
  pcall(vim.fn.chanclose, job, "stdin")
  finish_all(session, "aborted")
  session.job, session.ready = nil, false
  -- Köprü kapanmazsa zorla; çekirdek ebeveyni ölünce kendini kapatır.
  if vim.fn.jobwait({ job }, 3000)[1] == -1 then
    vim.fn.jobstop(job)
  end
  return true
end

local function drop(buf)
  local session = sessions[buf]
  if session then
    stop(session)
    sessions[buf] = nil
    for _, id in ipairs(session.autocmds or {}) do
      pcall(vim.api.nvim_del_autocmd, id)
    end
    session.autocmds = nil
    local plot = session.plot
    session.plot = nil
    if plot and plot.handle then
      local handle = plot.handle
      -- `BufWipeout` içinde senkron buffer silme `E937` verip Neovim'i kilitler.
      vim.schedule(function()
        pcall(handle.close, handle)
      end)
    end
    if vim.api.nvim_buf_is_valid(buf) then
      vim.api.nvim_buf_clear_namespace(buf, NS, 0, -1)
      vim.api.nvim_buf_clear_namespace(buf, NS_OUT, 0, -1)
    end
  end
end

local function session_for(buf)
  local session = sessions[buf]
  if session then
    return session
  end
  session = { buf = buf, records = {}, byreq = {}, seq = 0, dirty = {}, view = {}, autocmds = {} }
  sessions[buf] = session
  local scheduled = false
  session.autocmds[#session.autocmds + 1] = vim.api.nvim_create_autocmd({ "TextChanged", "TextChangedI", "BufWritePost" }, {
    group = group,
    buffer = buf,
    callback = function()
      if not scheduled then
        scheduled = true
        vim.schedule(function()
          scheduled = false
          M.reposition(buf)
        end)
      end
    end,
  })
  session.autocmds[#session.autocmds + 1] = vim.api.nvim_create_autocmd({ "BufDelete", "BufWipeout" }, {
    group = group,
    buffer = buf,
    callback = function()
      drop(buf)
    end,
  })
  return session
end

local function run_cells(buf, cells)
  local session = session_for(buf)
  M.reposition(buf)
  local runnable = vim.tbl_filter(function(c)
    return c.code and vim.trim(c.source) ~= ""
  end, cells)
  if #runnable == 0 then
    notify("çalıştırılacak kod hücresi yok", vim.log.levels.WARN)
    return false
  end
  if not start(session) then
    return false
  end
  for _, cell in ipairs(runnable) do
    local rec
    for _, other in ipairs(session.records) do
      if not other.dormant and mark_row(session, other) == cell.first then
        rec = other
        break
      end
    end
    if not rec then
      rec = {}
      session.records[#session.records + 1] = rec
    end
    if rec.req then
      session.byreq[rec.req] = nil
    end
    session.seq = session.seq + 1
    rec.req, rec.hash, rec.state, rec.count = session.seq, cell.hash, "running", nil
    rec.chunks, rec.figures, rec.nb, rec.clear_next, rec.saved = {}, {}, {}, nil, nil
    rec.dormant, rec.row_out = false, cell.bottom
    anchor(session, rec, cell.first)
    session.byreq[rec.req] = rec
    render(session, rec)
    send(session, { op = "execute", id = rec.req, code = cell.source })
  end
  return true
end

--- Dosyadan gelen resmi geçici dosyaya açar.
local function figure_path(figure)
  if not figure.path then
    local ext = figure.mime == "image/svg+xml" and "svg" or figure.mime == "image/jpeg" and "jpg" or "png"
    local data = figure.data
    if ext ~= "svg" then
      local ok, decoded = pcall(vim.base64.decode, (data:gsub("%s", "")))
      if not ok then
        return nil
      end
      data = decoded
    end
    local path = vim.fn.tempname() .. "." .. ext
    local file = io.open(path, "wb")
    if not file then
      return nil
    end
    file:write(data)
    file:close()
    figure.path = path
  end
  return figure.path
end

local function open_output(session, rec)
  local lines = {}
  for _, line in ipairs(output_lines(rec)) do
    lines[#lines + 1] = line[1]
  end
  if #rec.figures > 0 then
    -- Her çağrıda sıradaki grafik.
    rec.shown = ((rec.shown or 0) % #rec.figures) + 1
    local figure = rec.figures[rec.shown]
    local path = figure_path(figure)
    if not path then
      lines[#lines + 1] = "[resim çözülemedi]"
    elseif not open_figure(session, figure) then
      lines[#lines + 1] = "[resim: " .. path .. "]"
    end
  end
  local out = vim.api.nvim_create_buf(false, true)
  vim.api.nvim_buf_set_lines(out, 0, -1, false, #lines > 0 and lines or { "(çıktı yok)" })
  vim.bo[out].bufhidden = "wipe"
  vim.bo[out].modifiable = false
  vim.cmd("botright split")
  vim.api.nvim_win_set_buf(0, out)
  vim.keymap.set("n", "q", "<Cmd>close<CR>", { buffer = out, nowait = true })
  return out
end

function M.command(args)
  local name = args[1]
  if not vim.tbl_contains(M.COMMANDS, name) or args[2] then
    notify("kullanım: :Nvgui jupyter " .. table.concat(M.COMMANDS, "|"))
    return false
  end
  local buf = vim.api.nvim_get_current_buf()
  -- Grafik bölmesindeyken komut, grafiğin sahibine gider.
  for owner, session in pairs(sessions) do
    if session.plot and session.plot.handle.buf == buf then
      buf = owner
    end
  end
  local session = sessions[buf]
  local row = vim.api.nvim_get_current_buf() == buf and vim.api.nvim_win_get_cursor(0)[1] - 1 or 0

  if name == "run" or name == "run_all" or name == "run_above" then
    local cells = M.cells(buf)
    local index = cell_index(cells, row)
    if name == "run" then
      cells = index and { cells[index] } or {}
    elseif name == "run_above" then
      cells = vim.list_slice(cells, 1, (index or 1) - 1)
    end
    return run_cells(buf, cells)
  end
  if not session then
    notify("bu buffer'da çekirdek yok", vim.log.levels.WARN)
    return false
  end
  if name == "output" then
    M.reposition(buf)
    local rec = record_at(session, row)
    if not rec then
      notify("bu hücrenin çıktısı yok", vim.log.levels.WARN)
      return false
    end
    return open_output(session, rec)
  elseif name == "interrupt" or name == "restart" then
    if not session.job then
      notify("çekirdek çalışmıyor", vim.log.levels.WARN)
      return false
    end
    if name == "restart" then
      finish_all(session, "aborted")
    end
    return send(session, { op = name })
  elseif name == "stop" then
    return stop(session)
  end
end

-- .ipynb ---------------------------------------------------------------------

local function convert(request)
  local exe = check_python()
  if not exe then
    return { ok = false, error = "Python gerekli" }
  end
  local ok, result = pcall(function()
    return vim.system({ exe, "-I", script_dir() .. "/ipynb.py" }, { stdin = vim.json.encode(request) }):wait(20000)
  end)
  if not ok or result.code ~= 0 then
    return { ok = false, error = one_line(ok and result.stderr or result) }
  end
  local decoded, value = pcall(vim.json.decode, result.stdout, { luanil = { object = true } })
  return decoded and value or { ok = false, error = "dönüştürücü yanıtı okunamadı" }
end

local function joined(value)
  if type(value) == "table" then
    return table.concat(value)
  end
  return type(value) == "string" and value or ""
end

--- Dosyadaki bir hücrenin çıktılarından ekran kaydı.
local function saved_record(entry)
  local rec = { chunks = {}, figures = {}, nb = {}, state = "ok", saved = true }
  rec.count = type(entry.count) == "number" and entry.count or nil
  for _, output in ipairs(entry.outputs) do
    local kind = type(output) == "table" and output.output_type
    if kind == "stream" then
      append(rec, "stream", joined(output.text), output.name)
    elseif kind == "error" then
      rec.state = "error"
      local trace = type(output.traceback) == "table" and table.concat(output.traceback, "\n") or ""
      append(rec, "error", trace ~= "" and trace or (tostring(output.ename) .. ": " .. tostring(output.evalue)))
    elseif kind == "execute_result" or kind == "display_data" then
      local data = type(output.data) == "table" and output.data or {}
      local mime
      for _, candidate in ipairs({ "image/png", "image/jpeg", "image/svg+xml" }) do
        mime = mime or (data[candidate] and candidate)
      end
      if mime then
        rec.figures[#rec.figures + 1] = { mime = mime, data = joined(data[mime]) }
        append(rec, "text", "[resim] (:Nvgui jupyter output)")
      elseif data["text/plain"] then
        append(rec, "text", joined(data["text/plain"]))
      elseif next(data) then
        append(rec, "text", "[" .. table.concat(vim.tbl_keys(data), ", ") .. " çıktısı]")
      end
    end
  end
  return rec
end

local function show_saved(buf, entries)
  local session = sessions[buf]
  if session then
    -- Yeniden okuma: eski kayıtlar dosyadakilerle değişir.
    session.records, session.byreq, session.view = {}, {}, {}
    vim.api.nvim_buf_clear_namespace(buf, NS, 0, -1)
    vim.api.nvim_buf_clear_namespace(buf, NS_OUT, 0, -1)
  end
  if type(entries) ~= "table" or #entries == 0 then
    return
  end
  session = session_for(buf)
  local cells = M.cells(buf)
  for _, entry in ipairs(entries) do
    local cell = cells[entry.index + 1]
    if cell then
      local rec = saved_record(entry)
      rec.hash = cell.hash
      anchor(session, rec, cell.first)
      session.records[#session.records + 1] = rec
    end
  end
  M.reposition(buf)
end

local function set_lines(buf, lines)
  local undolevels = vim.bo[buf].undolevels
  vim.bo[buf].undolevels = -1
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].undolevels = undolevels
  vim.bo[buf].modified = false
end

--- `BufReadCmd *.ipynb`
function M.read(ev)
  local buf = ev.buf
  local path = vim.fn.fnamemodify(ev.match, ":p")
  vim.bo[buf].swapfile = false
  vim.bo[buf].modifiable = true
  vim.bo[buf].readonly = false
  broken[buf], raw_notebooks[buf] = nil, nil
  local result = { ok = true, text = "" }
  if vim.uv.fs_stat(path) then
    result = convert({ op = "read", path = path })
  end
  if result.ok then
    raw_notebooks[buf] = result.raw
    set_lines(buf, vim.split(result.text, "\n", { plain = true }))
    vim.bo[buf].filetype = "python"
    if vim.fn.filewritable(path) == 0 and vim.uv.fs_stat(path) then
      vim.bo[buf].readonly = true
    end
    show_saved(buf, result.outputs)
  else
    broken[buf] = result.error
    local ok, lines = pcall(vim.fn.readfile, path)
    set_lines(buf, ok and vim.tbl_map(function(l)
      return (l:gsub("\n", "\0"))
    end, lines) or {})
    vim.bo[buf].readonly = true
    vim.bo[buf].modifiable = false
    vim.bo[buf].filetype = "json"
    notify("defter açılamadı, ham metin salt okunur: " .. one_line(result.error))
  end
  vim.api.nvim_create_autocmd("BufWipeout", {
    group = group,
    buffer = buf,
    once = true,
    callback = function()
      broken[buf], raw_notebooks[buf] = nil, nil
    end,
  })
  vim.api.nvim_exec_autocmds("BufReadPost", { buffer = buf, modeline = false })
end

--- `BufWriteCmd *.ipynb`
function M.write(ev)
  local buf = ev.buf
  local path = vim.fn.fnamemodify(ev.match, ":p")
  if broken[buf] then
    notify("bozuk defterin üstüne yazılmaz: " .. one_line(broken[buf]))
    return
  end
  local own = path == vim.fn.fnamemodify(vim.api.nvim_buf_get_name(buf), ":p")
  local results = {}
  local session = sessions[buf]
  if session then
    M.reposition(buf)
    local cells = M.cells(buf)
    for _, rec in ipairs(session.records) do
      -- İptal edilen, ölen ya da henüz bitmemiş hücrenin eski çıktısı korunur.
      if not rec.saved and not rec.dormant and (rec.state == "ok" or rec.state == "error") then
        local index = cell_index(cells, mark_row(session, rec) or -1)
        if index then
          local outputs = {}
          for _, item in ipairs(rec.nb) do
            outputs[#outputs + 1] = item.json and { json = item.json }
              or { name = item.name, text = table.concat(item.parts) }
          end
          results[#results + 1] = { index = index - 1, count = rec.count, outputs = outputs }
        end
      end
    end
  end
  local result = convert({
    op = "write",
    results = results,
    path = path,
    text = table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), "\n"),
    template = raw_notebooks[buf],
    expect = own and raw_notebooks[buf] or vim.NIL,
    force = vim.v.cmdbang == 1,
  })
  if not result.ok then
    notify("yazılamadı: " .. one_line(result.error))
    return
  end
  if own then
    raw_notebooks[buf] = result.raw
    vim.bo[buf].modified = false
  end
  vim.api.nvim_exec_autocmds("BufWritePost", { buffer = buf, modeline = false })
end

local function install_keys(buf)
  for name, lhs in pairs(config.keys) do
    vim.keymap.set("n", lhs, function()
      M.command({ name })
    end, { buffer = buf, silent = true, desc = "nvgui jupyter " .. name })
  end
end

function M.setup(opts)
  if opts ~= nil and type(opts) ~= "table" then
    error("nvgui jupyter: ayarlar tablo olmalı", 2)
  end
  opts = opts or {}
  for key, value in pairs(opts) do
    if key == "python" and type(value) == "string" and value ~= "" then
      config.python = value
    elseif key == "max_lines" and type(value) == "number" and value >= 2 then
      config.max_lines = math.floor(value)
    elseif key == "keys" and type(value) == "table" then
      for name, lhs in pairs(value) do
        if not vim.tbl_contains(M.COMMANDS, name) or type(lhs) ~= "string" or lhs == "" then
          error("nvgui jupyter: geçersiz tuş ayarı: " .. tostring(name), 2)
        end
      end
      config.keys = vim.deepcopy(value)
      vim.api.nvim_create_autocmd("FileType", {
        group = group,
        pattern = "python",
        callback = function(ev)
          install_keys(ev.buf)
        end,
      })
      for _, buf in ipairs(vim.api.nvim_list_bufs()) do
        if vim.api.nvim_buf_is_loaded(buf) and vim.bo[buf].filetype == "python" then
          install_keys(buf)
        end
      end
    else
      error("nvgui jupyter: geçersiz ayar: " .. tostring(key), 2)
    end
  end
  return M
end

function M.get(buf)
  return sessions[buf or vim.api.nvim_get_current_buf()]
end

vim.api.nvim_create_autocmd("VimLeavePre", {
  group = group,
  callback = function()
    for buf in pairs(vim.tbl_extend("force", {}, sessions)) do
      drop(buf)
    end
  end,
})

return M
