-- Kısa uygulama kiti örneği: liste + resim yüzeyi + "?" ile açılan yardım menüsü.
-- Çalıştırma: nvim --clean -u NONE --cmd "set rtp+=$PWD" -c "luafile examples/app-kit/demo.lua"
local app_kit = require("nvgui.app")
local layout = require("nvgui.app.layout")

local items = {}
for i = 1, #(arg or {}) do
  local path = arg[i]
  items[#items + 1] = {
    label = vim.fn.fnamemodify(path, ":t"),
    path = path,
  }
end
if #items == 0 then
  items = {
    { label = "Kapak", path = "kapak.png" },
    { label = "Grafik", path = "grafik.png" },
    { label = "Özet", path = "ozet.png" },
  }
end

local selected = 1
local help_open = false

local app = app_kit.new({ title = "nvgui-demo", placement = "current" })
local list_win = app:window({ border = "rounded", title = "Dosyalar" })
local view_win = app:window({ border = "rounded", title = "Önizleme" })
local preview = view_win:surface({
  image = items[selected].path,
  alt = items[selected].label .. " (önizleme yok)",
  z = 0,
})
local help_win = app:window({
  border = "rounded",
  title = "Yardım",
  z = 20,
  hidden = true,
})

local function relayout(a)
  local left, right = layout.cols(a:root(), {
    { percent = 30, min = 14, max = 36 },
    { flex = 1, min = 10 },
  })
  list_win:set_rect(left)
  view_win:set_rect(right)
  local ir, ic = view_win:size()
  preview:set_rect({ row = 0, col = 0, rows = ir, cols = ic })
  help_win:set_rect(layout.center(a:root(), 7, 36))
end

local function draw_list()
  list_win:clear()
  local ir = list_win:size()
  for i = 1, math.min(#items, ir) do
    local prefix = (i == selected) and "> " or "  "
    local style = (i == selected) and { bold = true, reverse = true } or nil
    list_win:put(i - 1, 0, prefix .. items[i].label, style)
  end
end

local function draw_help()
  help_win:clear()
  if not help_open then
    help_win:hide()
    return
  end
  help_win:show()
  help_win:put(0, 1, "j/k, ↑/↓ : öğe seç")
  help_win:put(1, 1, "?        : yardımı aç/kapat")
  help_win:put(2, 1, "q        : çık")
  help_win:put(4, 1, "i/a giriş, <C-\\><C-n> normal kip")
end

local function select_item(idx)
  selected = math.max(1, math.min(#items, idx))
  local item = items[selected]
  preview.alt = item.label .. " (önizleme yok)"
  preview:set_image(item.path)
  app:invalidate()
end

app:render(function(a)
  relayout(a)
  draw_list()
  draw_help()
end)

app:bind("j", function()
  select_item(selected + 1)
end)
app:bind("<Down>", function()
  select_item(selected + 1)
end)
app:bind("k", function()
  select_item(selected - 1)
end)
app:bind("<Up>", function()
  select_item(selected - 1)
end)
app:bind("?", function()
  help_open = not help_open
  app:invalidate()
end)
app:bind("q", function()
  app:close()
end)

app:commit()
return app
