local M = {}

local function probe(cmd, arg)
  local ok, result = pcall(function()
    return vim.system({cmd, arg}, {stdout = false, stderr = false, timeout = 1800}):wait(1950)
  end)
  return ok and result.code == 0 and result.signal == 0
end

function M.check()
  local h, gui = vim.health, require("nvgui")
  local caps = require("nvgui.sync").get_caps() or {}
  local cfg = gui.get_config()
  local package_hint = "Fedora, Debian ve Arch için nvgui paketini kurun veya derleyip PATH'e ekleyin."
  h.start("nvgui")
  if not gui.is_attached() then
    h.warn("GUI bağlı değil. Gömülü uygulamalar kullanılamaz.", package_hint .. " Neovim'i nvgui ile açın.")
  elseif gui.protocol_version ~= caps.protocol_version then
    h.error("GUI ve Lua protokolleri uyuşmuyor. Uygulama yönetimi çalışmayabilir.", package_hint)
  else
    h.ok(("GUI %s bağlı, protokol %d"):format(caps.version or "sürümü bilinmiyor", gui.protocol_version))
  end
  local function check(cmd, feature, hint, required)
    if vim.fn.executable(cmd) == 1 then
      h.ok(cmd .. " · " .. feature)
      return true
    end
    local report = required and h.error or h.warn
    report(cmd .. " bulunamadı. Etkilenen özellik " .. feature, hint or package_hint)
    return false
  end
  check("nvgui", "grafik arayüz", package_hint, not gui.is_attached())
  check("nvgui-present", "kalıcı oturum penceresi")
  check(require("nvgui.image").get_config().cmd, "resim görüntüleme")
  local pdf = check(cfg.pdf.cmd, "PDF görüntüleme")
  check(require("nvgui.typst").get_config().cmd, "Typst önizlemesi")
  check("nvgui-canvas-triangle", "üçgen örneği")
  if pdf and probe(cfg.pdf.cmd, "--check") then
    h.ok("PDFium")
  else
    h.warn("PDFium yüklenemedi. PDF görüntüleme kullanılamaz.", package_hint .. " Kaynaktan kurulumda scripts/fetch-pdfium çalıştırın ve NVGUI_PDFIUM_LIB ayarlayın.")
  end
  check(cfg.mpv.cmd, "müzik ve video", "Fedora, Debian, Arch paket adı mpv")
  local ffmpeg = "Fedora paketi ffmpeg-free, Debian ve Arch paketi ffmpeg"
  check(cfg.preview.ffmpeg, "video karesi ve kapak", ffmpeg)
  check(cfg.preview.ffprobe, "medya bilgileri", ffmpeg)
  check("waypipe", "uzak oturum", "Fedora, Debian, Arch paket adı waypipe")
  if caps.backend == "Vulkan" and caps.adapter then
    h.ok("Vulkan · " .. caps.adapter)
  elseif vim.fn.executable("vulkaninfo") == 1 and probe("vulkaninfo", "--summary") then
    h.ok("Vulkan kullanılabilir" .. (caps.adapter and " · GUI " .. caps.adapter or ""))
  else
    h.warn("Vulkan doğrulanamadı. GPU hızlandırması etkilenebilir." .. (caps.adapter and " GUI " .. caps.adapter or ""),
      "Üç dağıtımda vulkan-tools kurun. Mesa için Fedora ve Debian mesa-vulkan-drivers, Arch vulkan-radeon veya vulkan-intel.")
  end
end

return M
