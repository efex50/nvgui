-- `:Nvgui` kullanıcı komutu ve sekme tamamlama.
local canvas = require("nvgui.canvas")
local image = require("nvgui.image")
local lifecycle = require("nvgui.lifecycle")
local music = require("nvgui.music")
local pdf = require("nvgui.pdf")
local sync = require("nvgui.sync")
local typst = require("nvgui.typst")
local video = require("nvgui.video")
local wayland = require("nvgui.wayland")

local M = {}

local SUBCOMMANDS = { "open", "run", "canvas", "triangle", "typst", "image", "pdf", "music", "video", "list", "close" }
local MUSIC_SUBCOMMANDS = { "pause", "next", "prev", "stop", "volume", "seek" }

local get_config_fn = function()
  return { handlers = {} }
end

local function notify_err(msg)
  vim.notify("nvgui: " .. msg, vim.log.levels.ERROR)
end

local function ensure_attached()
  if not sync.is_attached() then
    notify_err("GUI bağlı değil")
    return false
  end
  return true
end

local function slice_from(list, start_idx)
  local out = {}
  for i = start_idx, #list do
    out[#out + 1] = list[i]
  end
  return out
end

local function copy_list(list)
  local out = {}
  for i = 1, #list do
    out[i] = list[i]
  end
  return out
end

local function safe_getcompletion(arg_lead, kind)
  local ok, items = pcall(vim.fn.getcompletion, arg_lead, kind)
  if ok and type(items) == "table" then
    return items
  end
  return {}
end

local function resolve_handler(path)
  local cfg = get_config_fn()
  local handlers = (cfg and cfg.handlers) or {}
  local ext = vim.fn.fnamemodify(path, ":e"):lower()
  if ext == "" then
    return nil, ext
  end
  local handler = handlers[ext]
  if not handler then
    return nil, ext
  end
  return handler, ext
end

function M.open(raw_path, opts)
  if not ensure_attached() then
    return nil
  end
  if type(raw_path) ~= "string" or raw_path == "" then
    notify_err("kullanım: :Nvgui open <dosya>")
    return nil
  end

  local path = vim.fn.fnamemodify(vim.fn.expand(raw_path), ":p")
  local handler, ext = resolve_handler(path)
  if not handler then
    local label = ext ~= "" and ext or "(uzantı yok)"
    notify_err("desteklenmeyen dosya uzantısı: " .. label)
    return nil
  end

  local name = vim.fn.fnamemodify(path, ":t")
  local placement = opts and opts.placement or nil
  local focus = opts and opts.focus or nil

  if type(handler) == "function" then
    local ok, res = pcall(handler, path)
    if not ok then
      notify_err("handler hatası (" .. ext .. "): " .. tostring(res))
      return nil
    end
    if type(res) == "table" and #res > 0 then
      return wayland.spawn({ argv = res, name = name, placement = placement, focus = focus })
    end
    return res
  elseif type(handler) == "string" then
    return wayland.spawn({ argv = { handler, path }, name = name, placement = placement, focus = focus })
  elseif type(handler) == "table" then
    local argv = copy_list(handler)
    argv[#argv + 1] = path
    return wayland.spawn({ argv = argv, name = name, placement = placement, focus = focus })
  end

  notify_err("geçersiz handler tanımı: " .. ext)
  return nil
end

function M.execute(fargs)
  if type(fargs) ~= "table" or #fargs == 0 then
    notify_err("kullanım: :Nvgui <open|run|canvas|triangle|typst|image|pdf|music|video|list|close> ...")
    return
  end

  local sub = fargs[1]

  if sub == "open" then
    if #fargs < 2 then
      notify_err("kullanım: :Nvgui open <dosya>")
      return
    end
    local path = #fargs == 2 and fargs[2] or table.concat(fargs, " ", 2)
    return M.open(path)
  elseif sub == "run" then
    if not ensure_attached() then
      return
    end
    local argv = slice_from(fargs, 2)
    if #argv == 0 then
      notify_err("kullanım: :Nvgui run <komut...>")
      return
    end
    return wayland.spawn({ argv = argv })
  elseif sub == "canvas" then
    if not ensure_attached() then
      return
    end
    local argv = slice_from(fargs, 2)
    if #argv == 0 then
      notify_err("kullanım: :Nvgui canvas <komut...>")
      return
    end
    return canvas.new({ argv = argv })
  elseif sub == "triangle" then
    if not ensure_attached() then
      return
    end
    return canvas.new({ argv = { "nvgui-canvas-triangle" }, name = "triangle" })
  elseif sub == "typst" then
    if not ensure_attached() then
      return
    end
    return typst.open()
  elseif sub == "image" then
    if not ensure_attached() then
      return
    end
    local path = nil
    if #fargs >= 2 then
      local raw = #fargs == 2 and fargs[2] or table.concat(fargs, " ", 2)
      -- `%` geçerli dosyadır; `~` image.open içinde açılır.
      path = raw ~= "%" and raw or nil
    end
    return image.open(path)
  elseif sub == "pdf" then
    if not ensure_attached() then
      return
    end
    local path = nil
    if #fargs >= 2 then
      local raw = #fargs == 2 and fargs[2] or table.concat(fargs, " ", 2)
      -- `%` geçerli dosyadır; `~` ve göreli yol pdf.open içinde fnamemodify ile açılır.
      path = raw ~= "%" and raw or nil
    end
    return pdf.open(path)
  elseif sub == "music" then
    return music.command(slice_from(fargs, 2))
  elseif sub == "video" then
    if not ensure_attached() then
      return
    end
    return video.open(slice_from(fargs, 2))
  elseif sub == "list" then
    local items = lifecycle.list()
    if #items == 0 then
      local suffix = sync.is_attached() and "" or " (GUI bağlı değil)"
      vim.notify("nvgui: açık surface yok" .. suffix, vim.log.levels.INFO)
      return
    end
    local lines = {}
    for i = 1, #items do
      local item = items[i]
      local res = item.resolution and (" " .. item.resolution) or ""
      lines[i] = string.format(
        "buf=%d [%s] %s%s %s (%s)",
        item.buf,
        item.kind,
        item.state,
        res,
        item.name,
        table.concat(item.argv, " ")
      )
    end
    vim.notify(table.concat(lines, "\n"), vim.log.levels.INFO)
    return items
  elseif sub == "close" then
    local target = fargs[2] and tonumber(fargs[2]) or vim.api.nvim_get_current_buf()
    local buf = sync.to_int(target)
    if not buf or not lifecycle.get(buf) then
      notify_err("geçerli bir nvgui buffer'ı değil: " .. tostring(fargs[2] or target))
      return false
    end
    return lifecycle.close(buf)
  end

  notify_err("bilinmeyen alt komut: " .. tostring(sub))
end

function M.complete(arg_lead, cmd_line, cursor_pos)
  local prefix = cmd_line:sub(1, cursor_pos or #cmd_line)
  local trailing_space = prefix:match("%s$") ~= nil
  local tokens = {}
  for tok in prefix:gmatch("%S+") do
    tokens[#tokens + 1] = tok
  end

  -- tokens[1] ":Nvgui" (veya aralıkla birlikte komut adı).
  local arg_index = #tokens
  if trailing_space then
    arg_index = #tokens + 1
  end

  if arg_index <= 2 then
    local matches = {}
    for i = 1, #SUBCOMMANDS do
      local cmd = SUBCOMMANDS[i]
      if vim.startswith(cmd, arg_lead) then
        matches[#matches + 1] = cmd
      end
    end
    return matches
  end

  local sub = tokens[2]
  if sub == "open" or sub == "image" or sub == "pdf" or sub == "video" then
    return safe_getcompletion(arg_lead, "file")
  elseif sub == "music" then
    local matches = {}
    if arg_index == 3 then
      for i = 1, #MUSIC_SUBCOMMANDS do
        local mcmd = MUSIC_SUBCOMMANDS[i]
        if vim.startswith(mcmd, arg_lead) then
          matches[#matches + 1] = mcmd
        end
      end
    end
    local files = safe_getcompletion(arg_lead, "file")
    for i = 1, #files do
      matches[#matches + 1] = files[i]
    end
    return matches
  elseif sub == "run" or sub == "canvas" then
    if arg_index == 3 then
      return safe_getcompletion(arg_lead, "shellcmd")
    end
    return safe_getcompletion(arg_lead, "file")
  elseif sub == "close" then
    local items = lifecycle.list()
    local matches = {}
    for i = 1, #items do
      local s = tostring(items[i].buf)
      if vim.startswith(s, arg_lead) then
        matches[#matches + 1] = s
      end
    end
    return matches
  end

  return {}
end

function M.setup(get_config)
  if type(get_config) == "function" then
    get_config_fn = get_config
  end
  vim.api.nvim_create_user_command("Nvgui", function(opts)
    local ok, err = pcall(M.execute, opts.fargs)
    if not ok then
      notify_err(tostring(err))
    end
  end, {
    nargs = "+",
    complete = M.complete,
    desc = "nvgui komutları (open, run, canvas, triangle, typst, image, pdf, music, video, list, close)",
  })
end

return M
