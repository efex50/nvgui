-- HTML önizlemesi (deneysel): blood-browser sayfayı tek parça PDF'e çizer, PDF görüntüleyicisi gösterir.
-- `--live`: sayfa gömülü bir WebKitGTK penceresinde açılır (python/nvgui_html/live.py), etkileşimlidir.
local sync = require("nvgui.sync")

local M = {}

local config = { cmd = "blood-browser", width = 1000 }
-- Takılan betik düzenlemeyi bekletmesin.
local TIMEOUT_MS = 15000
--- kaynak yolu -> { handle, dir, running, again }
local previews = {}
--- kaynak yolu -> canlı önizleme buffer'ı
local live = {}
local live_ready = false

function M.setup(opts)
  if type(opts) ~= "table" then
    error("nvgui: html ayarları tablo olmalı", 3)
  end
  local next_config = vim.tbl_extend("force", config, opts)
  local w = next_config.width
  if type(next_config.cmd) ~= "string" or next_config.cmd == "" then
    error("nvgui: html.cmd boş olmayan bir dizge olmalı", 3)
  end
  if type(w) ~= "number" or w ~= math.floor(w) or w < 200 or w > 8000 then
    error("nvgui: html.width 200 ile 8000 arasında tam sayı olmalı", 3)
  end
  if next_config.python ~= nil and (type(next_config.python) ~= "string" or next_config.python == "") then
    error("nvgui: html.python boş olmayan bir dizge olmalı", 3)
  end
  config = next_config
  live_ready = false
end

local function notify(msg, level)
  vim.notify("nvgui html: " .. msg, level or vim.log.levels.ERROR)
end

local function close(source)
  local p = previews[source]
  if not p then
    return
  end
  previews[source] = nil
  vim.api.nvim_del_augroup_by_id(p.group)
  if p.job then
    p.job:kill("sigkill")
  end
  vim.fn.delete(p.dir, "rf")
end

--- Tarayıcıyı bir kez koşar; `done(çıktı)` yalnız başarıda çağrılır.
local function run(source, args, done)
  local p = previews[source]
  local cmd = vim.list_extend({ config.cmd }, args)
  local ok, job = pcall(vim.system, cmd, {
    text = true,
    timeout = TIMEOUT_MS,
    env = { BLOOD_BROWSER_NO_UPDATE_NOTIFIER = "1" },
  }, vim.schedule_wrap(function(res)
    if previews[source] ~= p then
      return
    end
    p.job = nil
    if res.code == 0 then
      return done(res.stdout or "")
    end
    p.running = false
    local why = res.code == 124 and "süre aşımı" or require("nvgui.image").clean_text(res.stderr, 300)
    notify(why ~= "" and why or ("çıkış kodu " .. res.code))
  end))
  if not ok then
    p.running = false
    return notify(tostring(job))
  end
  p.job = job
end

local function render(source)
  local p = previews[source]
  if p.running then
    p.again = true
    return
  end
  p.running, p.again = true, false
  local url = vim.uri_from_fname(source)
  local width = config.width
  local view = width .. "x800"
  run(source, { "eval", url, "--viewport", view, "--script", "Math.ceil(document.documentElement.scrollHeight)" }, function(out)
    local height = tonumber(out:match("%d+")) or 800
    local tmp, pdf = p.dir .. "/yeni", p.dir .. "/" .. vim.fs.basename(source) .. ".pdf"
    -- Bir piksel pay: yuvarlama ikinci, boş bir sayfa doğurmasın.
    local paper = ("%dpx %dpx"):format(width, math.max(height, 1) + 1)
    run(source, { "pdf", url, "-o", tmp, "--viewport", view, "--paper", paper, "--margin", "0", "--print-background" }, function()
      p.running = false
      if not vim.uv.fs_rename(tmp, pdf) then
        return notify("çıktı yazılamadı")
      end
      -- Sonrakileri PDF görüntüleyicisi kendisi fark eder; kaydırma yeri korunur.
      if not p.handle then
        if not vim.api.nvim_win_is_valid(p.win) then
          return close(source)
        end
        p.handle = require("nvgui.pdf").attach(p.win, pdf, { remember = false, reload = true })
        if not p.handle then
          return close(source)
        end
        vim.api.nvim_create_autocmd("BufWipeout", {
          group = p.group,
          buffer = p.handle.buf,
          callback = vim.schedule_wrap(function() close(source) end),
        })
      end
      if p.again then
        render(source)
      end
    end)
  end)
end

local function resolve(path)
  local name = path and vim.fn.expand(path) or vim.api.nvim_buf_get_name(0)
  local source = name ~= "" and vim.uv.fs_realpath(name)
  if not source or vim.fn.isdirectory(source) == 1 then
    return notify("önce dosyayı kaydedin ya da bir HTML dosyası verin")
  end
  return source
end

--- PyGObject sistem Python'una kurulur; etkin sanal ortam onu görmez.
local function python()
  return config.python or (vim.fn.executable("/usr/bin/python3") == 1 and "/usr/bin/python3" or "python3")
end

--- Etkileşimli önizleme. WebKitGTK isteğe bağlıdır; yoksa kurulacak paketi söyler.
function M.live(path)
  if not sync.is_attached() then
    return notify("GUI bağlı değil")
  end
  local source = resolve(path)
  if not source then
    return
  end
  if live[source] and vim.api.nvim_buf_is_valid(live[source]) then
    return notify("canlı önizleme zaten açık; dosya kaydedilince yenilenir", vim.log.levels.INFO)
  end
  if vim.fn.executable(python()) ~= 1 then
    return notify("canlı önizleme desteklenmiyor: Python yok (Fedora: sudo dnf install webkitgtk6.0 python3-gobject)")
  end
  local file = debug.getinfo(1, "S").source:sub(2)
  local script = vim.fn.fnamemodify(file, ":p:h:h:h") .. "/python/nvgui_html/live.py"
  local win = vim.api.nvim_get_current_win()
  local function open()
    if not vim.api.nvim_win_is_valid(win) or not sync.is_attached() then
      return
    end
    local current = vim.api.nvim_get_current_win()
    vim.api.nvim_set_current_win(win)
    vim.cmd("rightbelow vsplit")
    local ok, obj = pcall(require("nvgui.wayland").spawn, {
      argv = { python(), script, source },
      name = vim.fs.basename(source),
      cwd = vim.fs.dirname(source),
      placement = "current",
    })
    if ok then
      live[source] = obj.buf
    else
      vim.api.nvim_win_close(0, true)
      notify(tostring(obj))
    end
    vim.api.nvim_set_current_win(current)
  end
  if live_ready then
    return open()
  end
  vim.system({ python(), script, "--check" }, { text = true, timeout = TIMEOUT_MS }, vim.schedule_wrap(function(res)
    if res.code ~= 0 then
      local why = require("nvgui.image").clean_text(res.stderr, 300)
      return notify(why ~= "" and why or "canlı önizleme açılamadı, çıkış kodu " .. res.code)
    end
    live_ready = true
    open()
  end))
end

--- `path` (yoksa geçerli dosya) için yanda önizleme açar; açıksa yeniler.
function M.open(path)
  if not sync.is_attached() then
    return notify("GUI bağlı değil")
  end
  if vim.fn.executable(config.cmd) ~= 1 then
    return notify(config.cmd .. " bulunamadı (https://github.com/anomalyco/blood); yolu html.cmd ile verilebilir")
  end
  local source = resolve(path)
  if not source then
    return
  end
  if previews[source] then
    return render(source)
  end
  local current = vim.api.nvim_get_current_win()
  vim.cmd("rightbelow vsplit | enew")
  vim.bo.bufhidden = "wipe"
  local win = vim.api.nvim_get_current_win()
  vim.api.nvim_set_current_win(current)

  local dir = vim.fn.tempname()
  vim.fn.mkdir(dir, "p", "0700")
  local group = vim.api.nvim_create_augroup("nvgui_html_" .. win, { clear = true })
  previews[source] = { win = win, dir = dir, group = group }
  -- Sayfa yanındaki biçem ve betikleri de kullanır.
  local root = vim.fs.dirname(source) .. "/"
  vim.api.nvim_create_autocmd("BufWritePost", {
    group = group,
    callback = function(ev)
      local file = vim.uv.fs_realpath(ev.match) or ev.match
      if vim.startswith(file, root) and previews[source] then
        render(source)
      end
    end,
  })
  vim.api.nvim_create_autocmd("WinClosed", {
    group = group,
    pattern = tostring(win),
    callback = vim.schedule_wrap(function() close(source) end),
  })
  vim.api.nvim_create_autocmd("VimLeavePre", { group = group, callback = function() close(source) end })
  render(source)
end

return M
