-- `:Nvgui` kullanıcı komutu ve sekme tamamlama.
local canvas = require("nvgui.canvas")
local image = require("nvgui.image")
local lifecycle = require("nvgui.lifecycle")
local music = require("nvgui.music")
local open = require("nvgui.open")
local pdf = require("nvgui.pdf")
local sync = require("nvgui.sync")
local typst = require("nvgui.typst")
local video = require("nvgui.video")

local M = {}

local SUBCOMMANDS = { "color", "diff", "open", "run", "remote", "canvas", "triangle", "typst", "markdown", "jupyter", "image", "svg", "synctex", "pdf", "music", "video", "list", "close", "zoom", "fullscreen", "restart", "manager", "stats", "workspace", "float", "html" }
local MUSIC_SUBCOMMANDS = { "pause", "next", "prev", "stop", "volume", "seek" }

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

local function safe_getcompletion(arg_lead, kind)
  local ok, items = pcall(vim.fn.getcompletion, arg_lead, kind)
  if ok and type(items) == "table" then
    return items
  end
  return {}
end

function M.execute(fargs, args)
  if type(fargs) ~= "table" or #fargs == 0 then
    notify_err("kullanım: :Nvgui <" .. table.concat(SUBCOMMANDS, "|") .. "> ...")
    return
  end

  local sub = fargs[1]

  if sub == "color" then
    return require("nvgui.color").pick()
  elseif sub == "diff" then
    return require("nvgui.diff").open(slice_from(fargs, 2))
  elseif sub == "open" then
    return open.open(table.concat(fargs, " ", 2))
  elseif sub == "run" then
    if not ensure_attached() then
      return
    end
    local argv = slice_from(fargs, 2)
    if #argv == 0 then
      notify_err("kullanım: :Nvgui run <komut...>")
      return
    end
    return require("nvgui.profiles").run(argv, args)
  elseif sub == "remote" then
    if not ensure_attached() then
      return
    end
    local remote = require("nvgui.remote")
    -- Ham satır: tırnaklı argümanlar tek parça kalsın.
    local words = args and remote.split_args(args) or fargs
    if #words < 3 then
      notify_err("kullanım: :Nvgui remote <hedef> <komut...>")
      return
    end
    return remote.open({ host = words[2], argv = slice_from(words, 3) })
  elseif sub == "restart" then
    return lifecycle.restart(fargs[2] and (tonumber(fargs[2]) or -1))
  elseif sub == "workspace" then
    return require("nvgui.workspace").command(fargs[2], fargs[3])
  elseif sub == "stats" or sub == "manager" then
    if ensure_attached() then return require("nvgui." .. sub).open() end
    return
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
  elseif sub == "svg" then
    return require("nvgui.svg").open()
  elseif sub == "html" then
    local live = fargs[2] == "--live"
    local first = live and 3 or 2
    return require("nvgui.html")[live and "live" or "open"](#fargs >= first and table.concat(fargs, " ", first) or nil)
  elseif sub == "synctex" then
    return pdf.forward()
  elseif sub == "markdown" then
    return require("nvgui.markdown").command(slice_from(fargs, 2))
  elseif sub == "jupyter" then
    return require("nvgui.jupyter").command(slice_from(fargs, 2))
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
    if path == "next" or path == "prev" then return image.move(path == "next" and 1 or -1) end
    if fargs[2] == "%" and vim.api.nvim_buf_get_name(0):lower():match("%.svg$") then
      return require("nvgui.svg").open()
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
    local backend = fargs[2] and fargs[2]:match("^%-%-backend=(.*)$")
    return video.open(slice_from(fargs, backend and 3 or 2), { backend = backend })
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
  elseif sub == "float" then
    local buf = fargs[2] and sync.to_int(tonumber(fargs[2])) or (not fargs[2] and vim.api.nvim_get_current_buf())
    if not buf then
      notify_err("kullanım: :Nvgui float [buf]")
      return false
    end
    return require("nvgui.float").toggle(buf)
  elseif sub == "zoom" then
    return require("nvgui.zoom").toggle()
  elseif sub == "fullscreen" then
    local states = { on = true, off = false }
    local arg = fargs[2] or "toggle"
    if arg ~= "toggle" and states[arg] == nil then
      notify_err("kullanım: :Nvgui fullscreen [on|off|toggle]")
      return
    end
    return require("nvgui.gui").fullscreen(states[arg])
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
  if sub == "video" and arg_index == 3 then
    local items = safe_getcompletion(arg_lead, "file")
    for _, option in ipairs({ "--backend=mpv", "--backend=ffmpeg" }) do
      if vim.startswith(option, arg_lead) then items[#items + 1] = option end
    end
    return items
  end
  if sub == "markdown" or sub == "jupyter" then
    local choices = sub == "markdown" and { "export" } or require("nvgui.jupyter").COMMANDS
    if sub == "markdown" and arg_index > 3 then
      return safe_getcompletion(arg_lead, "file")
    end
    return vim.tbl_filter(function(s)
      return vim.startswith(s, arg_lead)
    end, choices)
  end
  if sub == "html" and arg_index == 3 and vim.startswith(arg_lead, "-") then
    return { "--live" }
  end
  if sub == "diff" or sub == "html" or sub == "open" or sub == "image" or sub == "pdf" or sub == "video" then
    return safe_getcompletion(arg_lead, "file")
  elseif sub == "remote" then
    if arg_index ~= 3 then
      return {}
    end
    return vim.tbl_filter(function(host)
      return vim.startswith(host, arg_lead)
    end, require("nvgui.remote").ssh_hosts())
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
  elseif sub == "workspace" then
    return require("nvgui.workspace").complete(arg_lead, arg_index, tokens[3])
  elseif sub == "run" and arg_index == 3 and arg_lead:sub(1, 1) == "@" then
    return require("nvgui.profiles").complete(arg_lead)
  elseif sub == "run" or sub == "canvas" then
    if arg_index == 3 then
      return safe_getcompletion(arg_lead, "shellcmd")
    end
    return safe_getcompletion(arg_lead, "file")
  elseif sub == "fullscreen" then
    return vim.tbl_filter(function(s)
      return vim.startswith(s, arg_lead)
    end, { "on", "off", "toggle" })
  elseif sub == "close" or sub == "restart" or sub == "float" then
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
  open.setup(get_config)
  vim.api.nvim_create_user_command("Nvgui", function(opts)
    local ok, err = pcall(M.execute, opts.fargs, opts.args)
    if not ok then
      notify_err(tostring(err))
    end
  end, {
    nargs = "+",
    complete = M.complete,
    desc = "nvgui komutları (" .. table.concat(SUBCOMMANDS, ", ") .. ")",
  })
end

return M
