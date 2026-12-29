-- Pencerenin kendisi: tam ekran, font ve bunların tuşları.
local sync = require("nvgui.sync")

local M = {}

local DEFAULT_KEYS = {
  fullscreen = "<F11>",
  zoom = "<S-F11>",
  font_larger = { "<C-+>", "<C-=>" },
  font_smaller = "<C-->",
  font_reset = "<C-0>",
}

local keys = vim.deepcopy(DEFAULT_KEYS)
local installed = {}
local good_font = ""

local function as_list(value)
  if value == false or value == nil then
    return {}
  end
  return type(value) == "table" and value or { value }
end

local actions = {
  fullscreen = function()
    M.fullscreen()
  end,
  zoom = function()
    require("nvgui.zoom").toggle()
  end,
  font_larger = function()
    M.font_zoom(1)
  end,
  font_smaller = function()
    M.font_zoom(-1)
  end,
  font_reset = function()
    M.font_zoom(0)
  end,
}

--- `on`: true, false ya da nil (tersine çevir).
function M.fullscreen(on)
  if not sync.notify("fullscreen", { state = on == nil and "toggle" or (on and "on" or "off") }) then
    vim.notify("nvgui: GUI bağlı değil", vim.log.levels.ERROR)
    return false
  end
  return true
end

--- Yazı boyutunu `delta` punto değiştirir; 0 ayarlı boyuta döner.
function M.font_zoom(delta)
  return sync.notify("font_zoom", { delta = delta })
end

--- `Fira Code:h14` ya da `Fira\ Code:h14`; virgülle ayrılan listeden ilki alınır.
function M.parse_guifont(value)
  local first = (value:match("^[^,]*") or ""):gsub("\\ ", " ")
  local parts = vim.split(first, ":", { plain = true })
  local size = 0
  for i = 2, #parts do
    size = tonumber(parts[i]:match("^h([%d%.]+)$")) or size
  end
  return vim.trim((parts[1]:gsub("_", " "))), size
end

--- Neovim'in kendi varsayılanı (Source Code Pro, ...) kullanıcı isteği sayılmaz.
local function guifont_was_set()
  return vim.o.guifont ~= "" and vim.api.nvim_get_option_info2("guifont", {}).was_set
end

local function send_guifont()
  local value = vim.o.guifont
  local family, size = M.parse_guifont(value)
  sync.notify("font", { family = family, size = size })
  return value
end

--- GUI fontu bulamadı: son geçerli değere dön.
function M.on_font_rejected(family)
  vim.notify("nvgui: font bulunamadı: " .. tostring(family), vim.log.levels.ERROR)
  if vim.o.guifont ~= good_font then
    vim.cmd("noautocmd let &guifont = " .. vim.fn.string(good_font))
  end
end

--- Uygulama odaktayken de çalışması gereken tuşlar.
function M.global_keys()
  local out = {}
  for _, name in ipairs({ "fullscreen", "zoom" }) do
    vim.list_extend(out, as_list(keys[name]))
  end
  return out
end

function M.get_keys()
  return vim.deepcopy(keys)
end

--- Kullanıcının kendi eşlemesi varsa ona dokunmaz.
function M.install_keys()
  for i = 1, #installed do
    pcall(vim.keymap.del, installed[i][1], installed[i][2])
  end
  installed = {}
  for name, action in pairs(actions) do
    for _, lhs in ipairs(as_list(keys[name])) do
      for _, mode in ipairs({ "n", "i", "x", "t" }) do
        if vim.fn.maparg(lhs, mode) == "" then
          vim.keymap.set(mode, lhs, action, { silent = true, desc = "nvgui: " .. name })
          installed[#installed + 1] = { mode, lhs }
        end
      end
    end
  end
end

function M.setup_keys(raw)
  if type(raw) ~= "table" then
    error("nvgui: keys tablo olmalı", 3)
  end
  for name, value in pairs(raw) do
    if DEFAULT_KEYS[name] == nil then
      error("nvgui: keys." .. tostring(name) .. " bilinmiyor", 3)
    end
    for _, lhs in ipairs(as_list(value)) do
      if type(lhs) ~= "string" or lhs == "" then
        error("nvgui: keys." .. name .. " tuş gösterimi, liste ya da false olmalı", 3)
      end
    end
    keys[name] = vim.deepcopy(value)
  end
end

local ready = false

function M.on_attach()
  if not ready then
    ready = true
    local group = vim.api.nvim_create_augroup("nvgui_gui", { clear = true })
    vim.api.nvim_create_autocmd("OptionSet", {
      group = group,
      pattern = "guifont",
      callback = function()
        local before = vim.v.option_old
        good_font = type(before) == "string" and before or ""
        send_guifont()
      end,
    })
    -- Başlangıçta init.lua'nın verdiği değer için OptionSet tetiklenmez.
    vim.api.nvim_create_autocmd("VimEnter", {
      group = group,
      once = true,
      callback = function()
        M.install_keys()
        if guifont_was_set() then
          send_guifont()
        end
      end,
    })
  end
  if vim.v.vim_did_enter == 1 then
    M.install_keys()
    if guifont_was_set() then
      send_guifont()
    end
  end
end

return M
