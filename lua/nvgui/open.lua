-- `:Show`: dosyayı türüne uygun görüntüleyiciyle açar; metinler normal düzenlenir.
local sync = require("nvgui.sync")
local wayland = require("nvgui.wayland")

local M = {}

local KINDS = {
  image = "png jpg jpeg webp gif bmp svg",
  pdf = "pdf",
  video = "mp4 mkv webm avi mov m4v ogv flv wmv mpg mpeg ts m2ts 3gp",
  music = "mp3 flac ogg oga opus m4a m4b aac wav wma aiff aif ape wv mka spx mid midi m3u m3u8",
  typst = "typ",
}
local KIND_OF_EXT = {}
for kind, exts in pairs(KINDS) do
  for ext in exts:gmatch("%S+") do
    KIND_OF_EXT[ext] = kind
  end
end

local SNIFF_BYTES = 8192
local get_config_fn = function()
  return { handlers = {} }
end

local function notify_err(msg)
  vim.notify("nvgui: " .. msg, vim.log.levels.ERROR)
end

local function read_head(path)
  local f = io.open(path, "rb")
  if not f then
    return ""
  end
  local head = f:read(SNIFF_BYTES) or ""
  f:close()
  return head
end

--- Uzantı yetmediğinde içeriğin ilk baytlarına bakar.
local function sniff(head)
  local function at(magic, pos)
    return head:sub(pos or 1, (pos or 1) + #magic - 1) == magic
  end
  if at("\137PNG\r\n") or at("\255\216\255") or at("GIF8") or (at("RIFF") and at("WEBP", 9)) then
    return "image"
  elseif at("%PDF-") then
    return "pdf"
  elseif at("ftypM4A", 5) or at("fLaC") or at("OggS") or at("ID3") or (at("RIFF") and at("WAVE", 9)) then
    return "music"
  elseif at("\26\69\223\163") or at("ftyp", 5) or (at("RIFF") and at("AVI ", 9)) then
    return "video"
  end
  local utf16 = at("\255\254") or at("\254\255")
  return (not utf16 and head:find("\0", 1, true)) and "binary" or "text"
end

--- "image" | "pdf" | "video" | "music" | "typst" | "directory" | "binary" | "text"
function M.kind(path)
  local st = vim.uv.fs_stat(path)
  if st and st.type == "directory" then
    return "directory"
  end
  local by_ext = KIND_OF_EXT[vim.fn.fnamemodify(path, ":e"):lower()]
  local readable = st and st.type == "file"
  -- `.ts` hem TypeScript hem MPEG-TS uzantısıdır.
  if by_ext == "video" and path:lower():match("%.ts$") then
    return readable and read_head(path):sub(1, 1) == "G" and sniff(read_head(path)) == "binary" and "video" or "text"
  end
  if by_ext then
    return by_ext
  end
  return readable and sniff(read_head(path)) or "text"
end

local function edit(path)
  vim.cmd.edit({ args = { path }, magic = { file = false, bar = false } })
end

local function run_handler(handler, path, opts)
  local argv
  if type(handler) == "function" then
    local res = handler(path)
    if type(res) ~= "table" or #res == 0 then
      return res
    end
    argv = res
  elseif type(handler) == "string" then
    argv = { handler, path }
  else
    argv = vim.list_extend({}, handler)
    argv[#argv + 1] = path
  end
  return wayland.spawn({
    argv = argv,
    name = vim.fn.fnamemodify(path, ":t"),
    placement = opts.placement,
    focus = opts.focus,
  })
end

local function system_open(target)
  local _, err = vim.ui.open(target)
  if err then
    notify_err(err)
    return
  end
  vim.notify("nvgui: sistem uygulamasıyla açıldı: " .. target, vim.log.levels.INFO)
end

local function confirm_system_open(target)
  local is_url = target:match("^%a[%w+.-]*://") ~= nil
  local name = ((is_url and target or vim.fs.basename(target)):gsub("%c", "?"))
  local label = is_url and "adres" or "ikili dosya"
  vim.ui.select({ "Açma", "Sistem uygulamasıyla aç" }, {
    prompt = string.format("nvgui: %s dış programla açılsın mı: %s", label, name),
  }, function(_, choice)
    if choice == 2 then
      system_open(target)
    end
  end)
end

--- Dosyayı, dizini ya da URL'yi türüne göre açar. `raw` boşsa geçerli dosya.
function M.open(raw, opts)
  opts = opts or {}
  if type(raw) ~= "string" or raw == "" or raw == "%" then
    raw = vim.api.nvim_buf_get_name(0)
    if raw == "" or raw:match("^%a[%w+.-]*://") then
      notify_err("kullanım: :Show <dosya>")
      return nil
    end
  end

  local scheme = raw:match("^(%a[%w+.-]*)://")
  if scheme then
    local ext = raw:gsub("[?#].*$", ""):match("%.(%w+)$")
    local kind = KIND_OF_EXT[(ext or ""):lower()]
    if kind == "music" then
      return require("nvgui.music").open({ raw })
    elseif kind == "video" and sync.is_attached() then
      return require("nvgui.video").open({ raw })
    elseif scheme:lower() == "http" or scheme:lower() == "https" then
      if opts.no_system_open then
        return confirm_system_open(raw)
      end
      return system_open(raw)
    end
    notify_err("desteklenmeyen adres: " .. raw)
    return nil
  end

  -- `expand()` kullanılmaz: ters tırnaklı dosya adı kabukta çalışırdı.
  local path = vim.fn.fnamemodify(raw, ":p")
  local ext = vim.fn.fnamemodify(path, ":e"):lower()
  local handler = (get_config_fn().handlers or {})[ext]
  local kind = M.kind(path)
  if handler == false then
    kind = "text"
    handler = nil
  end
  local needs_gui = handler ~= nil or kind == "image" or kind == "pdf" or kind == "video"
  if needs_gui and not sync.is_attached() then
    notify_err("GUI bağlı değil")
    return nil
  end
  if handler ~= nil then
    return run_handler(handler, path, opts)
  end
  if kind ~= "text" and kind ~= "typst" and not vim.uv.fs_stat(path) then
    notify_err("dosya yok: " .. path)
    return nil
  end

  if kind == "image" then
    return require("nvgui.image").attach(vim.api.nvim_get_current_win(), path)
  elseif kind == "pdf" then
    return require("nvgui.pdf").attach(vim.api.nvim_get_current_win(), path)
  elseif kind == "video" then
    return require("nvgui.video").open({ path }, { placement = opts.placement })
  elseif kind == "music" then
    return require("nvgui.music").open({ path })
  elseif kind == "binary" then
    if opts.no_system_open then
      return confirm_system_open(path)
    end
    return system_open(path)
  end
  edit(path)
  if kind == "typst" and sync.is_attached() then
    return require("nvgui.typst").open()
  end
  return nil
end

function M.setup(get_config)
  get_config_fn = get_config
  vim.api.nvim_create_user_command("Show", function(o)
    local ok, err = pcall(M.open, o.args)
    if not ok then
      notify_err(tostring(err))
    end
  end, {
    nargs = "?",
    -- `complete = "file"` argümanı kabuk açılımına sokardı.
    complete = function(lead)
      return vim.fn.getcompletion(lead, "file")
    end,
    desc = "Dosyayı türüne uygun görüntüleyiciyle aç",
  })
end

return M
