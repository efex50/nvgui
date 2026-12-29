-- nvgui pano sağlayıcısı. GUI bunu uzak Neovim'e tek parça olarak da yollar; bu yüzden
-- başka modül istemez.
local M = {}

--- Son bilinen içerik: GUI yanıt vermezse bu döner, satır türü de korunur.
local last = { lines = { "" }, regtype = "v", text = "" }

local function copy(channel)
  return function(lines, regtype)
    local text = table.concat(lines, "\n")
    last = { lines = lines, regtype = regtype, text = text }
    local chan = channel()
    if chan then
      pcall(vim.rpcnotify, chan, "nvgui", "transfer", { op = "copy", text = text })
    end
  end
end

local function paste(channel)
  return function()
    local chan = channel()
    if chan then
      -- GUI bir saniyede yanıtlamak zorundadır; Neovim'i beklemez, kilitlenme olmaz.
      local ok, text = pcall(vim.rpcrequest, chan, "nvgui_clipboard")
      if ok and type(text) == "string" and text ~= last.text then
        return vim.split(text, "\n", { plain = true })
      end
    end
    return { last.lines, last.regtype }
  end
end

--- Sistem panosuna ulaşan bir sağlayıcı var mı?
local function system_provider()
  local ok, name = pcall(vim.fn["provider#clipboard#Executable"])
  return ok and name ~= "" and name ~= nil
end

--- `channel`: GUI kanalını (yoksa nil) döndürür. `remote`: GUI başka makinede.
--- Kullanıcının `g:clipboard` ayarı hiçbir zaman ezilmez.
function M.install(channel, remote)
  local current = vim.g.clipboard
  if current ~= nil and not (type(current) == "table" and current.name == "nvgui") then
    return false
  end
  if current == nil and not remote and system_provider() then
    return false
  end
  local c, p = copy(channel), paste(channel)
  vim.g.clipboard = { name = "nvgui", copy = { ["+"] = c, ["*"] = c }, paste = { ["+"] = p, ["*"] = p } }
  -- Sağlayıcı daha önce yüklendiyse eski seçimini unutsun.
  vim.g.loaded_clipboard_provider = nil
  vim.cmd("runtime autoload/provider/clipboard.vim")
  return true
end

return M
