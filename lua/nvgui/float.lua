-- `:Nvgui float`: uygulamayı (ya da herhangi bir buffer'ı) köşede yüzen pencereye alır.
-- Kapatılan yüzen pencere uygulamayı da sonlandırır; aynı komut eski yerine döndürür.
local lifecycle = require("nvgui.lifecycle")

local M = {}

local MIN_WIDTH, MIN_HEIGHT = 12, 4
local STEP_X, STEP_Y = 4, 2
local ZINDEX = 45

--- buf -> { win, orig_win, placeholder }
local floats = {}
local group = vim.api.nvim_create_augroup("nvgui_float", { clear = true })
local mouse_ns = vim.api.nvim_create_namespace("nvgui_float_mouse")
local drag = nil

--- Yüzen pencerenin kullanabileceği satırlar: sekme, durum ve komut satırlarının arası.
local function area()
  local top = (vim.o.showtabline == 2 or (vim.o.showtabline == 1 and #vim.api.nvim_list_tabpages() > 1)) and 1 or 0
  local bottom = vim.o.lines - vim.o.cmdheight - (vim.o.laststatus > 0 and 1 or 0)
  return top, bottom, vim.o.columns
end

--- Kenarlıkla birlikte ekranda kalacak biçimde sınırlar.
local function clamp(row, col, width, height)
  local top, bottom, columns = area()
  width = math.max(MIN_WIDTH, math.min(width, columns - 2))
  height = math.max(MIN_HEIGHT, math.min(height, bottom - top - 2))
  row = math.max(top, math.min(row, bottom - height - 2))
  col = math.max(0, math.min(col, columns - width - 2))
  return { relative = "editor", row = row, col = col, width = width, height = height }
end

local function corner_config(opts)
  local top, bottom, columns = area()
  local width = math.floor(columns * opts.width)
  local height = math.floor((bottom - top) * opts.height)
  local row = opts.corner:match("^top") and top or bottom
  local col = opts.corner:match("left$") and 0 or columns
  return clamp(row, col, width, height)
end

local function geometry(win)
  local cfg = vim.api.nvim_win_get_config(win)
  return cfg.row, cfg.col, cfg.width, cfg.height
end

local function reshape(win, drow, dcol, dheight, dwidth)
  if vim.api.nvim_win_is_valid(win) then
    local row, col, width, height = geometry(win)
    vim.api.nvim_win_set_config(win, clamp(row + drow, col + dcol, width + dwidth, height + dheight))
  end
end

local KEYS = {
  ["<C-w><C-Left>"] = { 0, -STEP_X, 0, 0, "sola taşı" },
  ["<C-w><C-Right>"] = { 0, STEP_X, 0, 0, "sağa taşı" },
  ["<C-w><C-Up>"] = { -STEP_Y, 0, 0, 0, "yukarı taşı" },
  ["<C-w><C-Down>"] = { STEP_Y, 0, 0, 0, "aşağı taşı" },
  ["<C-w><S-Left>"] = { 0, 0, 0, -STEP_X, "daralt" },
  ["<C-w><S-Right>"] = { 0, 0, 0, STEP_X, "genişlet" },
  ["<C-w><S-Up>"] = { 0, 0, -STEP_Y, 0, "kısalt" },
  ["<C-w><S-Down>"] = { 0, 0, STEP_Y, 0, "uzat" },
}

--- Kenarlığın neresi: "move", "resize" ya da pencerenin kenarlığı değilse nil.
function M._border_hit(win, screenrow, screencol)
  local row, col, width, height = geometry(win)
  local r, c = screenrow - 1 - row, screencol - 1 - col
  if r < 0 or c < 0 or r > height + 1 or c > width + 1 then
    return nil
  end
  if r > 0 and r <= height and c > 0 and c <= width then
    return nil
  end
  if r == height + 1 and c >= width - 1 or c == width + 1 and r >= height then
    return "resize"
  end
  return "move"
end

local function hit()
  local pos = vim.fn.getmousepos()
  -- Üstteki başka bir yüzen pencereye (ör. seçici) tıklama ona aittir.
  if pos.winid ~= 0 and vim.api.nvim_win_is_valid(pos.winid) then
    local cfg = vim.api.nvim_win_get_config(pos.winid)
    if cfg.relative ~= "" and (cfg.zindex or 0) > ZINDEX then
      return nil
    end
  end
  for _, item in pairs(floats) do
    local win = item.win
    if vim.api.nvim_win_is_valid(win) and vim.api.nvim_win_get_tabpage(win) == vim.api.nvim_get_current_tabpage() then
      local kind = M._border_hit(win, pos.screenrow, pos.screencol)
      if kind then
        return win, kind, pos
      end
    end
  end
  return nil
end

local LEFT = vim.keycode("<LeftMouse>")
local DRAG = vim.keycode("<LeftDrag>")
local RELEASE = vim.keycode("<LeftRelease>")

local function on_mouse(key)
  if key == LEFT then
    local win, kind, pos = hit()
    drag = nil
    if win then
      local row, col, width, height = geometry(win)
      drag = { win = win, kind = kind, y = pos.screenrow, x = pos.screencol, row = row, col = col, width = width, height = height }
      return ""
    end
  elseif drag and (key == DRAG or key == RELEASE) then
    local d = drag
    local pos = vim.fn.getmousepos()
    local dy, dx = pos.screenrow - d.y, pos.screencol - d.x
    if key == RELEASE then
      drag = nil
    end
    -- on_key içinde pencere düzeni değiştirilemez.
    vim.schedule(function()
      if vim.api.nvim_win_is_valid(d.win) then
        local cfg = d.kind == "move" and clamp(d.row + dy, d.col + dx, d.width, d.height)
          or clamp(d.row, d.col, d.width + dx, d.height + dy)
        vim.api.nvim_win_set_config(d.win, cfg)
      end
    end)
    return ""
  end
end

local function update_mouse()
  drag = nil
  vim.on_key(next(floats) and on_mouse or nil, mouse_ns)
end

local function unmap(buf)
  if vim.api.nvim_buf_is_valid(buf) then
    for lhs in pairs(KEYS) do
      pcall(vim.keymap.del, "n", lhs, { buffer = buf })
    end
  end
end

--- Yüzen kaydını kaldırır; pencereye dokunmaz.
local function forget(buf)
  floats[buf] = nil
  unmap(buf)
  update_mouse()
end

local function on_closed(win)
  for buf, item in pairs(floats) do
    if item.win == win then
      local showing = vim.api.nvim_win_is_valid(win) and vim.api.nvim_win_get_buf(win) == buf
      forget(buf)
      -- WinClosed içinde buffer silinmez (E937); başka buffer gösteriliyorsa uygulama kapanmaz.
      if showing then
        vim.schedule(function()
          if vim.api.nvim_buf_is_valid(buf) and lifecycle.is_proxy(buf) and #vim.fn.win_findbuf(buf) == 0 then
            lifecycle.close(buf)
          end
        end)
      end
    end
  end
end

--- Eski pencereye bu buffer'ın yerine gösterilecek olan.
local function other_buffer(win)
  local alt = vim.api.nvim_win_call(win, function()
    return vim.fn.bufnr("#")
  end)
  if alt > 0 and alt ~= vim.api.nvim_win_get_buf(win) and vim.api.nvim_buf_is_valid(alt) and vim.bo[alt].buflisted then
    return alt, false
  end
  local scratch = vim.api.nvim_create_buf(false, true)
  vim.bo[scratch].bufhidden = "wipe"
  return scratch, true
end

local function title_of(buf)
  local entry = lifecycle.get(buf)
  local name = entry and entry.name or vim.fs.basename(vim.api.nvim_buf_get_name(buf))
  return " " .. (name ~= "" and name:gsub("%c", "?") or "[adsız]") .. " "
end

local function open(buf, opts)
  local current = vim.api.nvim_get_current_win()
  local orig = vim.api.nvim_win_get_buf(current) == buf and current or nil
  if not orig then
    for _, win in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
      if vim.api.nvim_win_get_buf(win) == buf then
        orig = win
        break
      end
    end
  end
  if orig and vim.api.nvim_win_get_config(orig).relative ~= "" then
    vim.notify("nvgui: bu zaten yüzen bir pencere", vim.log.levels.WARN)
    return false
  end
  local placeholder = nil
  if orig then
    local other, is_scratch = other_buffer(orig)
    vim.api.nvim_win_set_buf(orig, other)
    placeholder = is_scratch and other or nil
  end
  local cfg = corner_config(opts)
  cfg.border = "rounded"
  cfg.title = title_of(buf)
  cfg.zindex = ZINDEX
  local win = vim.api.nvim_open_win(buf, orig == current, cfg)
  vim.wo[win][0].winbar = ""
  floats[buf] = { win = win, orig_win = orig, placeholder = placeholder }
  for lhs, k in pairs(KEYS) do
    vim.keymap.set("n", lhs, function()
      reshape(floats[buf] and floats[buf].win or -1, k[1], k[2], k[3], k[4])
    end, { buffer = buf, silent = true, desc = "nvgui float: " .. k[5] })
  end
  update_mouse()
  require("nvgui.sync").sync_wins()
  return true
end

local function restore(buf, item)
  local focused = vim.api.nvim_get_current_win() == item.win
  -- Kayıt önce silinir: kapanış "kullanıcı kapattı" sayılmasın.
  forget(buf)
  if not vim.api.nvim_buf_is_valid(buf) then
    if vim.api.nvim_win_is_valid(item.win) and vim.api.nvim_win_get_buf(item.win) == buf then
      vim.api.nvim_win_close(item.win, true)
    end
    require("nvgui.sync").sync_wins()
    return false
  end
  local orig = item.orig_win
  if orig and vim.api.nvim_win_is_valid(orig) then
    local shown = vim.api.nvim_win_get_buf(orig)
    local hidden = vim.bo[shown].bufhidden
    local keep = vim.bo[shown].modified and not (hidden == "hide" or (hidden == "" and vim.o.hidden))
    if keep then
      orig = vim.api.nvim_open_win(buf, false, { split = "right", win = orig })
    else
      vim.api.nvim_win_set_buf(orig, buf)
    end
  elseif orig then
    orig = vim.api.nvim_open_win(buf, false, { split = "right", win = -1 })
  end
  if vim.api.nvim_win_is_valid(item.win) and vim.api.nvim_win_get_buf(item.win) == buf then
    vim.api.nvim_win_close(item.win, true)
  end
  if focused and orig and vim.api.nvim_win_is_valid(orig) then
    vim.api.nvim_set_current_win(orig)
  end
  require("nvgui.sync").sync_wins()
  return true
end

--- Yüzen pencerede mi?
function M.is_floating(buf)
  return floats[buf] ~= nil
end

function M.toggle(buf)
  buf = (buf == nil or buf == 0) and vim.api.nvim_get_current_buf() or buf
  local item = floats[buf]
  if item then
    return restore(buf, item)
  end
  if not vim.api.nvim_buf_is_valid(buf) then
    vim.notify("nvgui: geçersiz buffer: " .. tostring(buf), vim.log.levels.ERROR)
    return false
  end
  return open(buf, require("nvgui").get_config().float)
end

vim.api.nvim_create_autocmd("WinClosed", {
  group = group,
  callback = function(ev)
    on_closed(tonumber(ev.match))
  end,
})
vim.api.nvim_create_autocmd("BufWipeout", {
  group = group,
  callback = function(ev)
    if floats[ev.buf] then
      forget(ev.buf)
    end
  end,
})
vim.api.nvim_create_autocmd("VimResized", {
  group = group,
  callback = function()
    for _, item in pairs(floats) do
      reshape(item.win, 0, 0, 0, 0)
    end
  end,
})
vim.api.nvim_create_autocmd("VimLeavePre", {
  group = group,
  callback = function()
    floats = {}
    update_mouse()
  end,
})

return M
