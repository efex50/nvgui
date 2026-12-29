-- `:checkhealth nvgui`: her bileşenin var/yok hâli PATH sahtelenerek sınanır.
local nvgui = require("nvgui")
local health = require("nvgui.health")

local report, originals = {}, {}
for _, level in ipairs({ "start", "ok", "warn", "error", "info" }) do
  originals[level] = vim.health[level]
  vim.health[level] = function(msg, advice)
    report[#report + 1] = { level = level, msg = msg, advice = advice }
  end
end
vim.rpcnotify = function()
  return 1
end

local root = vim.fn.tempname()
local real_path = vim.env.PATH
local all = {
  "nvgui",
  "nvgui-present",
  "nvgui-image",
  "nvgui-pdf",
  "nvgui-typst",
  "nvgui-canvas-triangle",
  "mpv",
  "ffmpeg",
  "ffprobe",
  "waypipe",
  "vulkaninfo",
}

local function path_with(present, scripts)
  local dir = root .. "/" .. tostring(vim.uv.hrtime())
  vim.fn.mkdir(dir, "p")
  for _, name in ipairs(present) do
    vim.fn.writefile({ "#!/bin/sh", (scripts or {})[name] or "exit 0" }, dir .. "/" .. name)
    vim.fn.setfperm(dir .. "/" .. name, "rwxr-xr-x")
  end
  vim.env.PATH = dir
end

local function run()
  report = {}
  health.check()
  return report
end

local function find(pattern, level)
  for _, line in ipairs(report) do
    if line.msg:find(pattern, 1, true) and (not level or line.level == level) then
      return line
    end
  end
end

local failed, passed = 0, 0
local function test(name, fn)
  local good, why = pcall(fn)
  vim.env.PATH = real_path
  if good then
    passed = passed + 1
    print("PASS: " .. name)
  else
    failed = failed + 1
    print("FAIL: " .. name .. "\n  " .. tostring(why) .. "\n  " .. vim.inspect(report))
  end
end

local function ok(cond, msg)
  if not cond then
    error(msg or "koşul sağlanmadı", 2)
  end
end

test("GUI olmadan, hiçbir şey kurulu değilken hata vermez", function()
  path_with({})
  run()
  ok(find("GUI bağlı değil", "warn"))
  ok(find("nvgui bulunamadı", "error"), "zorunlu eksik error olmalı")
  for _, name in ipairs(all) do
    if name ~= "nvgui" and name ~= "vulkaninfo" then
      local line = find(name .. " bulunamadı", "warn")
      ok(line and line.msg:find("Etkilenen özellik") and line.advice, name)
    end
  end
  ok(find("PDFium yüklenemedi", "warn") and find("Vulkan doğrulanamadı", "warn"))
  ok(find("waypipe bulunamadı").advice:find("Debian"))
  ok(find("ffmpeg bulunamadı").advice:find("ffmpeg-free", 1, true))
end)

test("her şey varken hepsi ok", function()
  path_with(all)
  run()
  for _, name in ipairs(all) do
    if name ~= "vulkaninfo" then
      ok(find(name .. " · ", "ok"), name)
    end
  end
  ok(find("PDFium", "ok") and find("Vulkan kullanılabilir", "ok"))
  ok(not find("", "error"))
end)

test("tek tek eksiltme yalnızca o bileşeni bildirir", function()
  for _, missing in ipairs(all) do
    if missing ~= "vulkaninfo" then
      path_with(vim.tbl_filter(function(x)
        return x ~= missing
      end, all))
      run()
      ok(find(missing .. " bulunamadı"), missing)
      for _, other in ipairs(all) do
        ok(other == missing or not find(other .. " bulunamadı"), missing .. " → " .. other)
      end
    end
  end
end)

test("PDFium ve vulkaninfo başarısızlığı; takılan komut 2 sn'de kesilir", function()
  path_with(all, { ["nvgui-pdf"] = "exit 1", vulkaninfo = "exit 1" })
  run()
  ok(find("PDFium yüklenemedi", "warn") and find("Vulkan doğrulanamadı", "warn"))

  path_with(all, { ["nvgui-pdf"] = "exec /bin/sleep 30", vulkaninfo = "exec /bin/sleep 30" })
  local start = vim.uv.hrtime()
  run()
  local seconds = (vim.uv.hrtime() - start) / 1e9
  ok(seconds < 4.5, "iki takılan komut " .. seconds .. " sn sürdü")
  ok(find("PDFium yüklenemedi", "warn") and find("Vulkan doğrulanamadı", "warn"))
end)

test("GUI bağlıyken sürüm, protokol ve adaptör", function()
  path_with({})
  nvgui._attach(21, { protocol_version = 1, version = "9.9", adapter = "Deneme GPU", backend = "Vulkan" })
  run()
  ok(find("GUI 9.9 bağlı, protokol 1", "ok"))
  ok(find("Vulkan · Deneme GPU", "ok"))
  ok(find("nvgui bulunamadı", "warn"), "GUI bağlıyken nvgui PATH'te zorunlu değil")
  nvgui._attach(21, { protocol_version = 2 })
  run()
  ok(find("protokolleri uyuşmuyor", "error"))
end)

test("gerçek :checkhealth nvgui çalışır", function()
  for level, fn in pairs(originals) do
    vim.health[level] = fn
  end
  path_with({})
  vim.cmd("checkhealth nvgui")
  local text
  ok(vim.wait(5000, function()
    for _, buf in ipairs(vim.api.nvim_list_bufs()) do
      if vim.bo[buf].filetype == "checkhealth" then
        text = table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), "\n")
        return text:find("waypipe bulunamadı", 1, true) ~= nil
      end
    end
    return false
  end), "sağlık raporu yazılmadı: " .. tostring(text))
  ok(not text:find("Failed to run healthcheck", 1, true), text)
end)

vim.fn.delete(root, "rf")
print(string.format("Sonuç: %d geçti, %d kaldı", passed, failed))
if failed > 0 then
  vim.cmd("cquit 1")
end
