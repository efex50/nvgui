-- Bir bölmeyi geçici bir sekmede tüm nvgui penceresine yayar; yerleşime ve boyutlara dokunmaz.
local M = {}

local HIDDEN = { laststatus = 0, showtabline = 0, cmdheight = 0 }

--- { tab, win, buf, orig_tab, orig_win, saved, shown, on_close }
local active = nil
local group = nil

local function show_chrome(zoom)
  if zoom.shown then
    return
  end
  zoom.shown = true
  for name, value in pairs(zoom.saved) do
    pcall(vim.api.nvim_set_option_value, name, value, {})
  end
end

local function hide_chrome(zoom)
  zoom.shown = false
  for name, value in pairs(HIDDEN) do
    pcall(vim.api.nvim_set_option_value, name, value, {})
  end
end

local function finish(zoom)
  if active ~= zoom then
    return
  end
  active = nil
  if group then
    pcall(vim.api.nvim_del_augroup_by_id, group)
    group = nil
  end
  show_chrome(zoom)
  if zoom.on_close then
    pcall(zoom.on_close)
  end
end

local function watch(zoom)
  group = vim.api.nvim_create_augroup("nvgui_zoom", { clear = true })
  -- Sekme :q, :bd ya da başka bir yolla kapanırsa ayarlar yine geri gelir.
  vim.api.nvim_create_autocmd("TabClosed", {
    group = group,
    callback = function()
      if not vim.api.nvim_tabpage_is_valid(zoom.tab) then
        finish(zoom)
      end
    end,
  })
  vim.api.nvim_create_autocmd("TabEnter", {
    group = group,
    callback = function()
      if vim.api.nvim_get_current_tabpage() == zoom.tab then
        hide_chrome(zoom)
      else
        show_chrome(zoom)
      end
    end,
  })
end

--- Büyütülmüş sekme; yoksa nil.
function M.tab()
  return active and active.tab or nil
end

function M.close()
  local zoom = active
  if not zoom then
    return false
  end
  if vim.api.nvim_tabpage_is_valid(zoom.tab) then
    -- Metinde gezilen yer eski bölmede de kalsın.
    if vim.api.nvim_win_is_valid(zoom.win) and vim.api.nvim_win_is_valid(zoom.orig_win) then
      local buf = vim.api.nvim_win_get_buf(zoom.win)
      if buf == vim.api.nvim_win_get_buf(zoom.orig_win) then
        local view = vim.api.nvim_win_call(zoom.win, vim.fn.winsaveview)
        vim.api.nvim_win_call(zoom.orig_win, function()
          vim.fn.winrestview({ lnum = view.lnum, col = view.col, coladd = view.coladd, curswant = view.curswant })
        end)
      end
    end
    if vim.api.nvim_tabpage_is_valid(zoom.orig_tab) then
      vim.api.nvim_set_current_tabpage(zoom.orig_tab)
      if vim.api.nvim_win_is_valid(zoom.orig_win) then
        vim.api.nvim_set_current_win(zoom.orig_win)
      end
    end
    if #vim.api.nvim_list_tabpages() > 1 then
      pcall(vim.cmd, "tabclose " .. vim.api.nvim_tabpage_get_number(zoom.tab))
    end
  end
  finish(zoom)
  return true
end

--- opts: { win?, on_close? }
function M.open(opts)
  opts = opts or {}
  if active then
    M.close()
  end
  local win = opts.win or vim.api.nvim_get_current_win()
  if not vim.api.nvim_win_is_valid(win) then
    return false
  end
  if vim.api.nvim_win_get_config(win).relative ~= "" then
    vim.notify("nvgui: yüzen pencere büyütülemez", vim.log.levels.WARN)
    return false
  end
  vim.api.nvim_set_current_win(win)
  local zoom = {
    orig_tab = vim.api.nvim_get_current_tabpage(),
    orig_win = win,
    on_close = opts.on_close,
    saved = {},
  }
  for name in pairs(HIDDEN) do
    zoom.saved[name] = vim.o[name]
  end
  vim.cmd("tab split")
  zoom.tab = vim.api.nvim_get_current_tabpage()
  zoom.win = vim.api.nvim_get_current_win()
  vim.wo[zoom.win][0].winbar = ""
  active = zoom
  hide_chrome(zoom)
  watch(zoom)
  return true
end

function M.toggle(opts)
  if active and vim.api.nvim_get_current_tabpage() == active.tab then
    return M.close()
  end
  return M.open(opts)
end

return M
