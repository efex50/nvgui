-- Sahte `vim.rpcnotify` ile `lua/nvgui/image.lua`, `:Nvgui image` ve Telescope uzantısı testleri.
local nvgui = require("nvgui")
local commands = require("nvgui.commands")
local image = require("nvgui.image")

local passed = 0
local failed = 0
local tests = {}

local function test(name, fn)
  tests[#tests + 1] = { name = name, fn = fn }
end

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(
      string.format("%s: beklenen=%s, gelen=%s", msg or "eşitlik hatası", vim.inspect(expected), vim.inspect(actual)),
      2
    )
  end
end

local function assert_true(cond, msg)
  if not cond then
    error(msg or "koşul sağlanmadı", 2)
  end
end

local function assert_contains(haystack, needle, msg)
  if type(haystack) ~= "string" or not haystack:find(needle, 1, true) then
    error(string.format("%s: '%s' içinde '%s' bulunamadı", msg or "içerik hatası", tostring(haystack), needle), 2)
  end
end

local function assert_not_contains(haystack, needle, msg)
  if type(haystack) == "string" and haystack:find(needle, 1, true) then
    error(string.format("%s: '%s' içinde '%s' olmamalıydı", msg or "içerik hatası", tostring(haystack), needle), 2)
  end
end

local IMG_NS = vim.api.nvim_create_namespace("nvgui_image")
local FAKE_BIN = "/bin/true"
local recorded = {}
local notices = {}
local tmp_files = {}

local function make_tmp_file(ext, bytes)
  local path = os.tmpname() .. "." .. ext
  local f = assert(io.open(path, "wb"))
  f:write(bytes or "\137PNG\r\n\26\n\0\0\0\13IHDRfake-image-data")
  f:close()
  tmp_files[#tmp_files + 1] = path
  return vim.fn.fnamemodify(path, ":p")
end

local function read_file_bytes(path)
  local f = assert(io.open(path, "rb"))
  local data = f:read("*a")
  f:close()
  return data
end

local function cleanup_tmp_files()
  for i = #tmp_files, 1, -1 do
    pcall(os.remove, tmp_files[i])
    tmp_files[i] = nil
  end
end

local function filter_events(kind)
  local out = {}
  for _, ev in ipairs(recorded) do
    if ev.kind == kind then
      out[#out + 1] = ev
    end
  end
  return out
end

local function decode_canvas_msgs()
  local out = {}
  for _, ev in ipairs(filter_events("canvas_message")) do
    out[#out + 1] = vim.mpack.decode(ev.payload.data)
  end
  return out
end

local function extmark_text(buf)
  local marks = vim.api.nvim_buf_get_extmarks(buf, IMG_NS, 0, -1, { details = true })
  local parts = {}
  for _, m in ipairs(marks) do
    local d = m[4]
    if d and type(d.virt_text) == "table" then
      for _, chunk in ipairs(d.virt_text) do
        parts[#parts + 1] = chunk[1]
      end
    end
  end
  return table.concat(parts, "")
end

local function reset_env(attach)
  nvgui._detach()
  recorded = {}
  notices = {}

  vim.rpcnotify = function(chan, method, kind, payload)
    if chan == 0 then
      error("KANAL 0 YASAK")
    end
    recorded[#recorded + 1] = {
      chan = chan,
      method = method,
      kind = kind,
      payload = vim.deepcopy(payload),
    }
    return 1
  end

  vim.notify = function(msg, level)
    notices[#notices + 1] = { msg = tostring(msg), level = level }
  end

  vim.cmd("silent! tabonly!")
  vim.cmd("silent! only!")
  local fresh = vim.api.nvim_create_buf(true, true)
  local cur_win = vim.api.nvim_get_current_win()
  vim.api.nvim_win_set_buf(cur_win, fresh)
  vim.wo[cur_win].winbar = ""
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if b ~= fresh and vim.api.nvim_buf_is_valid(b) then
      pcall(vim.api.nvim_buf_delete, b, { force = true })
    end
  end

  nvgui.setup({ image = { auto_open = true, telescope = true } })
  image.setup({ cmd = FAKE_BIN })

  if attach ~= false then
    nvgui._attach(42, { canvas = true })
  end

  recorded = {}
  notices = {}
end

local function wait_for(pred, timeout_ms, msg)
  local ok = vim.wait(timeout_ms or 500, pred, 5)
  assert_true(ok, msg or "zaman aşımı")
end

test("supported ve available: uzantılar ve bağlılık kontrolü", function()
  reset_env(false)
  assert_true(image.supported("a.png"))
  assert_true(image.supported("/tmp/x.JPG"))
  assert_true(image.supported("x.jpeg"))
  assert_true(image.supported("x.webp"))
  assert_true(image.supported("x.gif"))
  assert_true(image.supported("x.bmp"))
  assert_true(image.supported("x.svg"))
  assert_true(not image.supported("x.txt"))
  assert_true(not image.supported("x.pdf"))
  assert_true(not image.supported("noext"))
  assert_true(not image.supported(""))
  assert_true(not image.supported(nil))

  -- nvgui dışında false
  assert_eq(image.available(), false)

  -- nvgui içinde ama ikili yoksa false
  nvgui._attach(42, { canvas = true })
  image.setup({ cmd = "/tmp/kesinlikle_olmayan_nvgui_image_ikilisi" })
  assert_eq(image.available(), false)

  -- nvgui içinde ve ikili varsa true
  image.setup({ cmd = FAKE_BIN })
  assert_eq(image.available(), true)
end)

test("attach: aynı pencerede yeniden kullanım, tek süreç ve artan id (float dahil)", function()
  reset_env()
  local p1 = vim.fn.fnamemodify("/tmp/nvgui_img_one.png", ":p")
  local p2 = vim.fn.fnamemodify("/tmp/nvgui_img_two.webp", ":p")

  local base_win = vim.api.nvim_get_current_win()
  local placeholder = vim.api.nvim_create_buf(true, true)
  local float_win = vim.api.nvim_open_win(placeholder, false, {
    relative = "editor",
    row = 1,
    col = 1,
    width = 30,
    height = 10,
    focusable = false,
  })

  local h1 = image.attach(float_win, p1)
  assert_true(h1 ~= nil)
  assert_eq(vim.api.nvim_get_current_win(), base_win, "odak float'a kaymamalı")
  assert_eq(vim.api.nvim_win_get_buf(float_win), h1.buf)

  local cc = filter_events("create_canvas")
  assert_eq(#cc, 1)
  assert_eq(cc[1].payload.argv[1], FAKE_BIN)

  local msgs = decode_canvas_msgs()
  assert_eq(#msgs, 1)
  assert_eq(msgs[1].type, "open")
  assert_eq(msgs[1].path, p1)
  assert_eq(msgs[1].id, 1)

  -- Aynı pencerede ikinci attach: yeni süreç yok, yalnızca open gider.
  local h2 = image.attach(float_win, p2)
  assert_eq(h2.buf, h1.buf)
  assert_eq(#filter_events("create_canvas"), 1, "ikinci attach yeni canvas açmamalı")
  msgs = decode_canvas_msgs()
  assert_eq(#msgs, 2)
  assert_eq(msgs[2].type, "open")
  assert_eq(msgs[2].path, p2)
  assert_eq(msgs[2].id, 2)

  -- handle:set de aynı canvas'ı kullanır ve id artırır.
  assert_true(h1:set(p1))
  assert_eq(#filter_events("create_canvas"), 1)
  msgs = decode_canvas_msgs()
  assert_eq(#msgs, 3)
  assert_eq(msgs[3].id, 3)
  assert_eq(msgs[3].path, p1)

  h1:close()
  assert_true(not vim.api.nvim_buf_is_valid(h1.buf))
  assert_eq(h1:set(p2), false, "kapatılmış handle set() false dönmeli")
  if vim.api.nvim_win_is_valid(float_win) then
    vim.api.nvim_win_close(float_win, true)
  end
end)

test("eski id yok sayılır; winbar ad, boyut, ölçek ve animasyon kare sayısını gösterir", function()
  reset_env()
  local win = vim.api.nvim_get_current_win()
  local p1 = vim.fn.fnamemodify("/tmp/old_pic.png", ":p")
  local p2 = vim.fn.fnamemodify("/tmp/anim_100%.gif", ":p")

  local h = image.attach(win, p1)
  assert_true(h:set(p2)) -- last_id = 2

  -- Eski id=1 loaded ve error yok sayılmalı.
  nvgui._on_message(
    h.buf,
    vim.mpack.encode({
      type = "loaded",
      id = 1,
      path = p1,
      width = 999,
      height = 888,
      format = "png",
      frames = 1,
      ms = 3,
    })
  )
  nvgui._on_message(
    h.buf,
    vim.mpack.encode({
      type = "error",
      id = 1,
      path = p1,
      message = "ESKI HATA",
    })
  )
  assert_not_contains(vim.wo[win].winbar, "999x888")
  assert_not_contains(vim.wo[win].winbar, "ESKI HATA")
  assert_eq(extmark_text(h.buf), "")

  -- Güncel id=2 loaded + view mesajı winbar'a yansımalı.
  nvgui._on_message(
    h.buf,
    vim.mpack.encode({
      type = "loaded",
      id = 2,
      path = p2,
      width = 320,
      height = 240,
      format = "gif",
      frames = 12,
      ms = 9,
    })
  )
  nvgui._on_message(
    h.buf,
    vim.mpack.encode({
      type = "view",
      zoom = 1.0,
      fit = true,
      scale = 0.5,
    })
  )
  local wb = vim.wo[win].winbar
  assert_contains(wb, "anim_100%%.gif")
  assert_contains(wb, "320x240")
  assert_contains(wb, "50%%")
  assert_contains(wb, "12 kare")

  -- Durağan resimde kare sayısı görünmemeli.
  assert_true(h:set(p1)) -- last_id = 3
  nvgui._on_message(
    h.buf,
    vim.mpack.encode({
      type = "loaded",
      id = 3,
      path = p1,
      width = 800,
      height = 600,
      format = "png",
      frames = 1,
      ms = 2,
    })
  )
  wb = vim.wo[win].winbar
  assert_contains(wb, "old_pic.png")
  assert_contains(wb, "800x600")
  assert_not_contains(wb, "kare")

  h:close()
end)

test("hata pencerede görünür ve sonraki başarılı resimde temizlenir", function()
  reset_env()
  local win = vim.api.nvim_get_current_win()
  local bad = vim.fn.fnamemodify("/tmp/broken.png", ":p")
  local good = vim.fn.fnamemodify("/tmp/good.png", ":p")

  local h = image.attach(win, bad)
  nvgui._on_message(
    h.buf,
    vim.mpack.encode({
      type = "error",
      id = 1,
      path = bad,
      message = "100% bozuk dosya\nbaşlık hatalı",
    })
  )
  assert_contains(extmark_text(h.buf), "100% bozuk dosya başlık hatalı")
  assert_contains(vim.wo[win].winbar, "100%% bozuk dosya başlık hatalı")

  -- Sonraki başarılı resim hem extmark'ı hem winbar hatasını silmeli.
  assert_true(h:set(good)) -- id = 2
  nvgui._on_message(
    h.buf,
    vim.mpack.encode({
      type = "loaded",
      id = 2,
      path = good,
      width = 64,
      height = 64,
      format = "png",
      frames = 1,
      ms = 1,
    })
  )
  assert_eq(extmark_text(h.buf), "")
  assert_not_contains(vim.wo[win].winbar, "bozuk")
  assert_contains(vim.wo[win].winbar, "good.png")
  assert_contains(vim.wo[win].winbar, "64x64")

  h:close()
end)

test("pencere kapanınca canvas temizlenir ve winbar geri yüklenir", function()
  reset_env()
  vim.cmd("vsplit")
  local win = vim.api.nvim_get_current_win()
  vim.wo[win].winbar = "ESKI_WINBAR"
  local h = image.attach(win, "/tmp/close_me.png")
  local buf = h.buf
  assert_contains(vim.wo[win].winbar, "close_me.png")

  recorded = {}
  vim.api.nvim_win_close(win, true)
  wait_for(function()
    return not vim.api.nvim_buf_is_valid(buf)
  end, 300, "pencere kapanınca canvas buffer silinmeli")
  assert_true(#filter_events("buf_wiped") >= 1 or not vim.api.nvim_buf_is_valid(buf))

  -- Normal handle:close() eski winbar'ı geri yüklemeli.
  local cur_win = vim.api.nvim_get_current_win()
  vim.wo[cur_win].winbar = "ORIJINAL"
  local h2 = image.attach(cur_win, "/tmp/restore_wb.png")
  assert_contains(vim.wo[cur_win].winbar, "restore_wb.png")
  h2:close()
  assert_eq(vim.wo[cur_win].winbar, "ORIJINAL")
end)

test("auto_open: resmi açar, :w ve :w! dosyayı ezmez, SVG metin olarak açılır", function()
  reset_env()
  local png_bytes = "\137PNG\r\n\26\n\0\0\0\13IHDRorijinal-veri"
  local png = make_tmp_file("png", png_bytes)
  local svg_bytes = "<svg xmlns='http://www.w3.org/2000/svg'></svg>\n"
  local svg = make_tmp_file("svg", svg_bytes)

  vim.cmd("edit " .. vim.fn.fnameescape(png))
  local shown_buf = vim.api.nvim_get_current_buf()
  assert_eq(vim.bo[shown_buf].buftype, "nofile")
  assert_eq(#filter_events("create_canvas"), 1)

  -- :w ve :w! resmi bozmamalı / ezmemeli.
  local ok_w = pcall(vim.cmd, "write")
  local ok_wf = pcall(vim.cmd, "write!")
  assert_eq(ok_w, false)
  assert_eq(ok_wf, false)
  assert_eq(read_file_bytes(png), png_bytes)

  -- Ham dosya buffer'ı arka planda temizlenmeli.
  wait_for(function()
    return vim.fn.bufnr(png) == -1
  end, 300, "ham resim buffer'ı temizlenmeli")

  -- SVG otomatik görüntülenmez; metin olarak açılır, `:Nvgui image` ile önizlenir.
  -- Yeni pencerede yeni canvas açılır.
  vim.cmd("vsplit")
  local svg_win = vim.api.nvim_get_current_win()
  recorded = {}
  vim.cmd("edit " .. vim.fn.fnameescape(svg))
  local svg_buf = vim.api.nvim_get_current_buf()
  assert_eq(vim.bo[svg_buf].buftype, "")
  assert_eq(vim.api.nvim_buf_get_lines(svg_buf, 0, 1, false)[1], "<svg xmlns='http://www.w3.org/2000/svg'></svg>")
  assert_eq(#filter_events("create_canvas"), 0)

  vim.cmd("Nvgui image")
  assert_eq(#filter_events("create_canvas"), 1)
  local msgs = decode_canvas_msgs()
  assert_eq(msgs[1].type, "open")
  assert_eq(msgs[1].path, svg)
  assert_eq(vim.api.nvim_win_get_buf(svg_win) ~= svg_buf, true)
end)

test("auto_open=false iken ve nvgui dışında hiçbir şeye dokunulmaz", function()
  local png_bytes = "ham-icerik-123"
  local png = make_tmp_file("png", png_bytes)

  -- 1) auto_open kapalıyken (nvgui içinde)
  reset_env(true)
  nvgui.setup({ image = { auto_open = false } })
  vim.cmd("edit " .. vim.fn.fnameescape(png))
  assert_eq(#filter_events("create_canvas"), 0)
  assert_eq(vim.bo[vim.api.nvim_get_current_buf()].buftype, "")
  assert_eq(vim.api.nvim_buf_get_lines(0, 0, 1, false)[1], png_bytes)

  -- 2) nvgui dışında (auto_open açık olsa bile)
  reset_env(false)
  nvgui.setup({ image = { auto_open = true } })
  vim.cmd("edit " .. vim.fn.fnameescape(png))
  assert_eq(#filter_events("create_canvas"), 0)
  assert_eq(vim.bo[vim.api.nvim_get_current_buf()].buftype, "")
  assert_eq(vim.api.nvim_buf_get_lines(0, 0, 1, false)[1], png_bytes)
end)

test(":Nvgui image [dosya] komutu ve tamamlama", function()
  reset_env()
  local png = make_tmp_file("png", "abc")
  vim.cmd("Nvgui image " .. vim.fn.fnameescape(png))
  assert_eq(#filter_events("create_canvas"), 1)
  local msgs = decode_canvas_msgs()
  assert_eq(msgs[1].type, "open")
  assert_eq(msgs[1].path, png)

  local sub = commands.complete("im", "Nvgui im", 8)
  assert_eq(#sub, 1)
  assert_eq(sub[1], "image")
end)

test("Telescope uzantısı: resimde tek surface/süreç, metinde gizle ve özgün önizleyici, kapanınca temizlik", function()
  reset_env()
  local png1 = make_tmp_file("png", "1")
  local png2 = make_tmp_file("jpg", "2")
  local txt = make_tmp_file("txt", "merhaba")

  local orig_calls = {}
  local registered_ext = nil
  local fake_config = {
    values = {
      buffer_previewer_maker = function(filepath, bufnr, opts)
        orig_calls[#orig_calls + 1] = { filepath = filepath, bufnr = bufnr, winid = opts and opts.winid }
        vim.api.nvim_buf_set_lines(bufnr, 0, -1, false, { "ORIG:" .. filepath })
      end,
    },
  }
  local fake_telescope = {
    register_extension = function(spec)
      registered_ext = spec
      return spec
    end,
    load_extension = function(name)
      local ext = require("telescope._extensions." .. name)
      ext.setup({}, fake_config.values)
      return ext
    end,
  }

  local saved_tel = package.loaded["telescope"]
  local saved_cfg = package.loaded["telescope.config"]
  local saved_ext = package.loaded["telescope._extensions.nvgui"]
  package.loaded["telescope"] = fake_telescope
  package.loaded["telescope.config"] = fake_config
  package.loaded["telescope._extensions.nvgui"] = nil

  local ok_run, err_run = pcall(function()
    fake_telescope.load_extension("nvgui")
    -- İkinci yükleme çift sarmalamamalı.
    local wrapped_once = fake_config.values.buffer_previewer_maker
    fake_telescope.load_extension("nvgui")
    assert_eq(fake_config.values.buffer_previewer_maker, wrapped_once)

    local preview_buf = vim.api.nvim_create_buf(false, true)
    local preview_win = vim.api.nvim_open_win(preview_buf, false, {
      relative = "editor",
      row = 1,
      col = 1,
      width = 30,
      height = 10,
      focusable = false,
    })

    local maker = fake_config.values.buffer_previewer_maker
    -- Hızlı gezme: png1 -> png2 tek canvas ve tek süreç.
    maker(png1, preview_buf, { winid = preview_win })
    local canvas_buf = vim.api.nvim_win_get_buf(preview_win)
    maker(png2, preview_buf, { winid = preview_win })
    assert_eq(vim.api.nvim_win_get_buf(preview_win), canvas_buf)
    assert_eq(#filter_events("create_canvas"), 1)
    assert_eq(#orig_calls, 0)
    local msgs = decode_canvas_msgs()
    assert_eq(#msgs, 2)
    assert_eq(msgs[2].path, png2)
    assert_eq(msgs[2].id, 2)

    -- Metin dosyasına geçince resim gizlenir ve özgün önizleyici çalışır.
    maker(txt, preview_buf, { winid = preview_win })
    assert_eq(vim.api.nvim_win_get_buf(preview_win), preview_buf)
    assert_eq(#orig_calls, 1)
    assert_eq(orig_calls[1].filepath, txt)
    assert_eq(vim.wo[preview_win].winbar, "")

    -- Picker kapanınca (metin gösterirken bile) canvas ve süreç temizlenir.
    vim.api.nvim_win_close(preview_win, true)
    wait_for(function()
      return not vim.api.nvim_buf_is_valid(canvas_buf)
    end, 300, "picker kapanınca canvas temizlenmeli")

    -- image.telescope=false iken özgün önizleyici çalışır.
    nvgui._attach(42, { canvas = true })
    nvgui.setup({ image = { telescope = false } })
    orig_calls = {}
    recorded = {}
    local preview_buf3 = vim.api.nvim_create_buf(false, true)
    local preview_win3 = vim.api.nvim_open_win(preview_buf3, false, {
      relative = "editor",
      row = 1,
      col = 1,
      width = 30,
      height = 10,
      focusable = false,
    })
    maker(png1, preview_buf3, { winid = preview_win3 })
    assert_eq(#filter_events("create_canvas"), 0)
    assert_eq(#orig_calls, 1)
    vim.api.nvim_win_close(preview_win3, true)

    -- nvgui yokken özgün önizleyici aynen çalışır.
    nvgui.setup({ image = { telescope = true } })
    nvgui._detach()
    orig_calls = {}
    local preview_buf2 = vim.api.nvim_create_buf(false, true)
    local preview_win2 = vim.api.nvim_open_win(preview_buf2, false, {
      relative = "editor",
      row = 1,
      col = 1,
      width = 30,
      height = 10,
      focusable = false,
    })
    recorded = {}
    maker(png1, preview_buf2, { winid = preview_win2 })
    assert_eq(#filter_events("create_canvas"), 0)
    assert_eq(#orig_calls, 1)
    assert_eq(orig_calls[1].filepath, png1)
    vim.api.nvim_win_close(preview_win2, true)
  end)

  package.loaded["telescope"] = saved_tel
  package.loaded["telescope.config"] = saved_cfg
  package.loaded["telescope._extensions.nvgui"] = saved_ext

  if not ok_run then
    error(err_run, 0)
  end
end)

test("view tuşları (1 gerçek boyut, 0 sığdır), init ayarları, failed state ve telescope yokken güvenli yükleme", function()
  reset_env()
  local cfg = nvgui.get_config()
  assert_eq(cfg.image.auto_open, true)
  assert_eq(cfg.image.telescope, true)
  nvgui.setup({ image = { auto_open = false } })
  cfg = nvgui.get_config()
  assert_eq(cfg.image.auto_open, false)
  assert_eq(cfg.image.telescope, true)

  -- Desteklenmeyen uzantı reddedilir.
  notices = {}
  assert_eq(image.open("/tmp/not_image.txt"), nil)
  assert_true(#notices >= 1)

  -- `1` gerçek boyuta, `0` sığdırmaya getirir; ölçeğin sahibi canvas viewport'udur.
  local win = vim.api.nvim_get_current_win()
  local h = image.attach(win, "/tmp/view_keys.png")
  nvgui._on_message(h.buf, vim.mpack.encode({ type = "view", zoom = 1.0, fit = true, scale = 0.25 }))
  recorded = {}
  vim.fn.maparg("1", "n", false, true).callback()
  vim.fn.maparg("0", "n", false, true).callback()
  local vps = filter_events("viewport")
  assert_eq(#vps, 2)
  assert_eq(vps[1].payload.zoom, 4.0)
  assert_eq(vps[2].payload.zoom, 1.0)

  -- Üretici Failed olunca hata görünür ve sonraki attach yeni süreç açar.
  nvgui._on_state(h.buf, "Failed", { error = "ikili çöktü" })
  assert_contains(extmark_text(h.buf), "ikili çöktü")
  assert_contains(vim.wo[win].winbar, "ikili çöktü")
  recorded = {}
  local h2 = image.attach(win, "/tmp/retry.png")
  assert_true(h2.buf ~= h.buf)
  assert_eq(#filter_events("create_canvas"), 1)
  h2:close()

  -- Telescope kurulu değilken uzantı hata vermeden {} döner.
  local saved_tel = package.loaded["telescope"]
  local saved_ext = package.loaded["telescope._extensions.nvgui"]
  package.loaded["telescope"] = nil
  package.loaded["telescope._extensions.nvgui"] = nil
  local ok_load, res = pcall(require, "telescope._extensions.nvgui")
  package.loaded["telescope"] = saved_tel
  package.loaded["telescope._extensions.nvgui"] = saved_ext
  assert_true(ok_load)
  assert_eq(type(res), "table")
  assert_eq(next(res), nil)
end)

-- Dizin galerisi ve canlı SVG.
local function gallery_dir(names)
  local d = vim.fn.tempname() .. " `galeri' ç"
  vim.fn.mkdir(d, "p")
  d = vim.uv.fs_realpath(d)
  for _, n in ipairs(names) do
    local f = assert(io.open(d .. "/" .. n, "wb"))
    f:write("x")
    f:close()
  end
  return d
end
local function sent(kind)
  return vim.tbl_filter(function(m) return m.type == kind end, decode_canvas_msgs())
end
local function opened() local o = sent("open") return o[#o] and vim.fs.basename(o[#o].path) end
local function settle(win, label)
  wait_for(function() return vim.wo[win].winbar:find(label, 1, true) ~= nil end, 5000, "winbar: " .. label .. " | " .. vim.wo[win].winbar)
end

test("galeri: doğal sıra, atlanan türler, sayı öneki, uçta sarma, canlı tarama, komşular", function()
  reset_env()
  local d = gallery_dir({ "a10.png", "a2.png", "a1.png", "-b c.JPG", "not.txt", "z.svg" })
  vim.fn.mkdir(d .. "/a3.png")
  local win = vim.api.nvim_get_current_win()
  local h = image.attach(win, d .. "/a1.png")
  settle(win, "2/5 a1.png")
  local key = function(k) vim.api.nvim_feedkeys(k, "mx", false) end
  key("]")
  settle(win, "3/5 a2.png")
  assert_eq(opened(), "a2.png")
  wait_for(function() return #sent("prefetch") > 0 and sent("prefetch")[#sent("prefetch")].next:match("a10%.png$") end, 3000, "komşular")
  assert_true(sent("prefetch")[#sent("prefetch")].prev:match("a1%.png$"))
  key("2]")
  settle(win, "5/5 z.svg")
  key("]")
  settle(win, "1/5 -b c.JPG")
  key("[")
  settle(win, "5/5 z.svg")
  key("p")
  settle(win, "4/5 a10.png")
  key("n")
  settle(win, "5/5 z.svg")
  -- Geçiş anında taranır.
  os.remove(d .. "/a10.png")
  assert(io.open(d .. "/zz.png", "wb")):close()
  commands.execute({ "image", "next" })
  settle(win, "5/5 zz.png")
  commands.execute({ "image", "prev" })
  settle(win, "4/5 z.svg")
  nvgui.setup({ image = { wrap = false } })
  image.setup({ wrap = false })
  key("9]")
  settle(win, "5/5 zz.png")
  key("]")
  vim.wait(200)
  assert_eq(opened(), "zz.png", "sarmasız uçta kalır")
  image.setup({ wrap = true })
  assert_eq(#filter_events("create_canvas"), 1, "tek süreç")
  h:close()
end)

test("galeri: hızlı ardışık geçişte son seçim; 10.000 dosyada ana döngü bloklanmaz", function()
  reset_env()
  local names = {}
  for i = 1, 10000 do names[i] = "r" .. i .. ".png" end
  local d = gallery_dir(names)
  local win = vim.api.nvim_get_current_win()
  local h = image.attach(win, d .. "/r1.png")
  settle(win, "1/10000 r1.png")
  local t = vim.uv.hrtime()
  for _ = 1, 25 do image.move(1) end
  local spent = (vim.uv.hrtime() - t) / 1e6
  assert_true(spent < 50, "25 geçiş çağrısı " .. spent .. " ms sürdü")
  settle(win, "26/10000 r26.png")
  assert_eq(opened(), "r26.png")
  local last_id = 0
  for _, m in ipairs(sent("open")) do
    assert_true(m.id > last_id, "artan istek numarası")
    last_id = m.id
  end
  -- Tarama sürerken kullanıcı başka dosya açarsa eski sonuç uygulanmaz.
  image.move(1)
  image.attach(win, d .. "/r500.png")
  settle(win, "500/10000 r500.png")
  assert_eq(opened(), "r500.png")
  h:close()
end)

local function svg_buffer(name)
  local d = gallery_dir({})
  vim.cmd.edit(vim.fn.fnameescape(d .. "/" .. name))
  local buf = vim.api.nvim_get_current_buf()
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, { "<svg>", "çizim", "</svg>" })
  return buf
end

test("svg: kaydedilmemiş metin, geciktirmeli tek gönderim, hata winbar'da, temizlik", function()
  reset_env()
  local buf = svg_buffer("-a `b' ç.svg")
  local src = vim.api.nvim_get_current_win()
  commands.execute({ "image", "%" })
  assert_eq(vim.api.nvim_get_current_win(), src)
  local first = sent("source")
  assert_eq(#first, 1)
  assert_eq(first[1].text, "<svg>\nçizim\n</svg>")
  assert_eq(first[1].offset, 0)
  assert_true(first[1].final)
  local preview
  for _, w in ipairs(vim.api.nvim_list_wins()) do if w ~= src then preview = w end end
  local canvas = vim.api.nvim_win_get_buf(preview)
  recorded = {}
  for i = 1, 5 do
    vim.api.nvim_buf_set_lines(buf, 0, 1, false, { "<svg i='" .. i .. "'>" })
    vim.api.nvim_exec_autocmds("TextChanged", { buffer = buf })
  end
  assert_eq(#sent("source"), 0, "hemen gönderilmez")
  wait_for(function() return #sent("source") == 1 end, 1000, "geciktirmeli gönderim")
  vim.wait(200)
  assert_eq(#sent("source"), 1, "tek gönderim")
  local msg = sent("source")[1]
  assert_true(msg.id > first[1].id)
  nvgui._on_message(canvas, vim.mpack.encode({ type = "loaded", id = msg.id, path = msg.path, format = "svg", width = 4, height = 4, frames = 1, ms = 1 }))
  nvgui._on_message(canvas, vim.mpack.encode({ type = "error", id = msg.id, path = msg.path, message = "SVG satır 2: XML geçersiz (sütun 1)" }))
  assert_contains(vim.wo[preview].winbar, "satır 2")
  nvgui._on_message(canvas, vim.mpack.encode({ type = "loaded", id = msg.id, path = msg.path, format = "svg", width = 4, height = 4, frames = 1, ms = 1 }))
  assert_contains(vim.wo[preview].winbar, "4x4")
  assert_not_contains(vim.wo[preview].winbar, "Hata", "düzelince hata kalkar")
  -- Aynı buffer için ikinci süreç açılmaz.
  recorded = {}
  commands.execute({ "svg" })
  assert_eq(#filter_events("create_canvas"), 0)
  vim.api.nvim_set_current_win(src)
  vim.api.nvim_exec_autocmds("TextChanged", { buffer = buf })
  vim.cmd("bwipeout!")
  wait_for(function() return not vim.api.nvim_buf_is_valid(canvas) end, 1000, "kaynak silinince önizleme kapanır")
  vim.wait(200)
  assert_eq(#sent("source"), 0)
  assert_eq(#vim.tbl_filter(function(a) return a.group_name and a.group_name:find("nvgui_svg") end, vim.api.nvim_get_autocmds({})), 0)
end)

test("svg: büyük metin parçalanır, parçalar UTF-8 sınırında ve eksiksiz", function()
  reset_env()
  local buf = svg_buffer("buyuk.svg")
  local line = "x" .. string.rep("ş", 3 * 1024 * 1024)
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, { line })
  require("nvgui.svg").open()
  local parts = sent("source")
  assert_eq(#parts, 2)
  local text = parts[1].text .. parts[2].text
  assert_true(text == line, "parçalar birleşince özgün metin")
  assert_eq(parts[2].offset, #parts[1].text)
  assert_true(not parts[1].final and parts[2].final)
  assert_true(vim.fn.strchars(parts[2].text) * 2 == #parts[2].text, "karakter bölünmemeli")
end)

test("svg: yanlış buffer ve GUI yokken kısa ileti", function()
  reset_env()
  require("nvgui.svg").open()
  assert_contains(notices[#notices].msg, ".svg dosyası gerekli")
  nvgui._detach()
  require("nvgui.svg").open()
  assert_contains(notices[#notices].msg, "GUI bağlı değil")
end)

for _, t in ipairs(tests) do
  local ok, err = pcall(t.fn)
  if ok then
    passed = passed + 1
    print("PASS: " .. t.name)
  else
    failed = failed + 1
    print("FAIL: " .. t.name .. "\n  " .. tostring(err))
  end
end

cleanup_tmp_files()
print(string.format("\nSonuç: %d geçti, %d kaldı", passed, failed))
if failed > 0 then
  os.exit(1)
end