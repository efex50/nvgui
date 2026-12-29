-- ffprobe, Fedora'da ffmpeg-free ile gelir.
local M = {}

local function message(ffmpeg, mpv)
  local names = ffmpeg and { "ffmpeg" } or {}
  local packages = ffmpeg and { "ffmpeg-free" } or {}
  if mpv then
    names[#names + 1] = "mpv"
    packages[#packages + 1] = "mpv"
  end
  local msg = ("requires %s (Fedora: sudo dnf install %s)"):format(table.concat(names, ", "), table.concat(packages, " "))
  if mpv and mpv ~= "mpv" then
    msg = msg .. " — mpv bulunamadı: " .. mpv
  end
  return msg
end

function M.playback(cmd)
  if vim.fn.executable(cmd) ~= 1 then
    return message(false, cmd)
  end
end

function M.remote()
  if vim.fn.executable("waypipe") ~= 1 then
    return "requires waypipe (Fedora: sudo dnf install waypipe)"
  end
  if vim.fn.executable("ssh") ~= 1 then
    return "requires ssh (Fedora: sudo dnf install openssh-clients)"
  end
end

function M.preview(config, cmd)
  if vim.fn.executable(config.ffmpeg) ~= 1 or vim.fn.executable(config.ffprobe) ~= 1 then
    return message(true, vim.fn.executable(cmd) ~= 1 and cmd)
  end
end

function M.ffvideo()
  for _, name in ipairs({ "ffmpeg", "ffprobe" }) do
    if vim.fn.executable(name) ~= 1 then
      return name .. " bulunamadı (Fedora: sudo dnf install ffmpeg-free)"
    end
  end
end

return M
