-- GUI ile pano, yapıştırma, dosya bırakma ve uygulama büyütme alışverişi.
local lifecycle = require("nvgui.lifecycle")
local sync = require("nvgui.sync")

local M = {}

local MAX_OPEN = 10
local CTRL_V, CTRL_SHIFT_V = "<C-v>", "<C-S-v>"

-- Yapıştırmayı Ctrl+Shift+V ile isteyen uçbirimler.
local TERMINALS = {}
for _, id in ipairs({
  "foot",
  "footclient",
  "kitty",
  "alacritty",
  "Alacritty",
  "wezterm",
  "org.wezfurlong.wezterm",
  "ghostty",
  "com.mitchellh.ghostty",
  "org.gnome.Terminal",
  "org.gnome.Console",
  "org.gnome.Ptyxis",
  "org.kde.konsole",
  "konsole",
  "xfce4-terminal",
  "com.gexperts.Tilix",
}) do
  TERMINALS[id] = true
end

local function warn(msg)
  vim.notify("nvgui: " .. msg, vim.log.levels.WARN)
end

--- Uzakta çalışan uygulama (`:Nvgui remote`) izin yoksa panodan ve bırakmadan yalıtılır.
function M.is_isolated(entry)
  return entry ~= nil and entry.remote == true and not require("nvgui").get_config().clipboard.remote
end

function M.isolate(buf)
  if M.is_isolated(lifecycle.get(buf)) then
    sync.notify("transfer", { op = "isolate", buf = buf })
  end
end

function M.on_attach()
  require("nvgui.clipboard").install(sync.get_chan, vim.env.SSH_CONNECTION ~= nil)
end

local function app_name(entry)
  return entry.app_id or vim.fs.basename(entry.argv[1] or "")
end

--- Uygulamaya Ctrl+Shift+V mi gönderilecek?
function M.wants_shift(buf)
  local entry = lifecycle.get(buf)
  if not entry then
    return false
  end
  local name = app_name(entry)
  local keys = require("nvgui").get_config().wayland.paste_keys[name]
  if keys then
    return keys == CTRL_SHIFT_V
  end
  return TERMINALS[name] == true
end

--- Yazmaçtaki metni uygulamanın panosuna koyup bir kez yapıştırma tuşu yollatır.
function M.paste(buf, register)
  if not sync.is_attached() then
    return warn("GUI bağlı değil")
  end
  if M.is_isolated(lifecycle.get(buf)) then
    return warn("uzak uygulamayla pano paylaşımı kapalı (setup({ clipboard = { remote = true } }))")
  end
  local text = vim.fn.getreg(register, 1)
  if type(text) ~= "string" or text == "" then
    return
  end
  sync.notify("transfer", { op = "paste", buf = buf, text = text, shift = M.wants_shift(buf) })
end

function M.app_id(buf, id)
  local entry = lifecycle.get(buf)
  if entry then
    entry.app_id = id
  end
end

function M.error(message)
  warn(message)
end

-- Dosya bırakma --------------------------------------------------------------

local function is_normal_win(win)
  return vim.api.nvim_win_is_valid(win) and vim.api.nvim_win_get_config(win).relative == ""
end

--- Yeni içerik kaydedilmemiş buffer'ı atmasın.
local function keep_modified()
  local buf = vim.api.nvim_get_current_buf()
  local hidden = vim.bo[buf].bufhidden
  if vim.bo[buf].modified and not (hidden == "hide" or (hidden == "" and vim.o.hidden)) then
    vim.cmd.split()
  end
end

local function asks_system_open(open, path)
  if type(path) ~= "string" or path:match("^%a[%w+.-]*://") then
    return false
  end
  local full = vim.fn.fnamemodify(path, ":p")
  local ext = vim.fn.fnamemodify(full, ":e"):lower()
  local handlers = require("nvgui").get_config().handlers or {}
  return handlers[ext] == nil and open.kind(full) == "binary"
end

local function open_one(path, split)
  local open = require("nvgui.open")
  if not asks_system_open(open, path) then
    if split then
      vim.cmd.split()
    else
      keep_modified()
    end
  end
  local ok, err = pcall(open.open, path, { placement = "current", no_system_open = true })
  if not ok then
    warn("açılamadı: " .. path .. ": " .. tostring(err))
  end
end

local function open_rest(paths, from)
  for i = from, #paths do
    open_one(paths[i], true)
  end
end

--- `win`: dosyaların bırakıldığı Neovim penceresi.
function M.files(win, paths)
  if type(paths) ~= "table" or #paths == 0 then
    return
  end
  -- Bildirim ekleme kipinde de gelebilir; pencere değişmeden normale dönülür.
  vim.cmd.stopinsert()
  if is_normal_win(win) then
    vim.api.nvim_set_current_win(win)
  elseif not is_normal_win(vim.api.nvim_get_current_win()) then
    for _, other in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
      if is_normal_win(other) then
        vim.api.nvim_set_current_win(other)
        break
      end
    end
  end
  open_one(paths[1], false)
  local first_win = vim.api.nvim_get_current_win()
  for i = 2, math.min(#paths, MAX_OPEN) do
    open_one(paths[i], true)
  end
  if #paths > MAX_OPEN then
    local rest = vim.list_slice(paths, MAX_OPEN + 1)
    local names = vim.tbl_map(function(p)
      return (vim.fs.basename(p):gsub("%c", "?"))
    end, rest)
    vim.ui.select({ "Açma", "Kalanları da aç" }, {
      prompt = string.format("nvgui: %d dosya daha var: %s", #rest, table.concat(names, ", ")),
    }, function(_, choice)
      if choice == 2 then
        open_rest(paths, MAX_OPEN + 1)
      end
    end)
  end
  if vim.api.nvim_win_is_valid(first_win) then
    vim.api.nvim_set_current_win(first_win)
  end
end

-- Uygulamanın tam ekran isteği ------------------------------------------------

--- Uygulama isteğiyle büyütülmüş yüzey; yoksa nil.
local zoomed = nil

local function window_of(buf)
  local current = vim.api.nvim_get_current_win()
  if vim.api.nvim_win_get_buf(current) == buf then
    return current
  end
  return vim.fn.win_findbuf(buf)[1]
end

local function refocus(buf)
  vim.schedule(function()
    if vim.api.nvim_buf_is_valid(buf) and vim.api.nvim_get_current_buf() == buf then
      sync.sync_wins()
      sync.notify("focus", { buf = buf })
    end
  end)
end

--- Uygulama `set_fullscreen` / `unset_fullscreen` istedi.
function M.zoom(buf, on)
  local zoom = require("nvgui.zoom")
  if on then
    local win = vim.api.nvim_buf_is_valid(buf) and window_of(buf)
    if zoomed == buf then
      return
    end
    local ok = win and zoom.open({
      win = win,
      on_close = function()
        if zoomed == buf then
          -- Kullanıcı kapattı: uygulama da tam ekrandan çıksın.
          zoomed = nil
          sync.notify("transfer", { op = "zoom", buf = buf, on = false })
          refocus(buf)
        end
      end,
    })
    if not ok then
      sync.notify("transfer", { op = "zoom", buf = buf, on = false })
      return
    end
    zoomed = buf
    refocus(buf)
  elseif zoomed == buf then
    zoomed = nil
    zoom.close()
    refocus(buf)
  end
end

return M
