-- Çalışma alanı kaydet/yükle: gidiş dönüş, güven, eksik öğeler ve veri koruma (sahte GUI kanalı).
local root = vim.fn.resolve(vim.fn.tempname())
vim.fn.mkdir(root, "p")
vim.env.XDG_STATE_HOME = root .. "/durum"

local nvgui = require("nvgui")
local lifecycle = require("nvgui.lifecycle")
local workspace = require("nvgui.workspace")
local store_dir = vim.fn.stdpath("state") .. "/nvgui/workspaces"
assert(vim.startswith(store_dir, root), "kullanıcının durum dizinine yazılacaktı: " .. store_dir)

local sent, notices = {}, {}
vim.rpcnotify = function(_, _, kind, payload)
  sent[#sent + 1] = { kind = kind, payload = vim.deepcopy(payload) }
  return 1
end
vim.notify = function(msg)
  notices[#notices + 1] = tostring(msg)
end
local asked, answer
vim.ui.select = function(items, opts, done)
  asked = { items = items, prompt = opts.prompt }
  done(items[answer], answer)
end

local function eq(actual, expected, msg)
  if not vim.deep_equal(actual, expected) then
    error((msg or "eşit değil") .. ": beklenen " .. vim.inspect(expected) .. ", gelen " .. vim.inspect(actual), 2)
  end
end

local function ok(cond, msg)
  if not cond then
    error(msg or "koşul sağlanmadı", 2)
  end
end

local function of(kind)
  return vim.tbl_filter(function(m)
    return m.kind == kind
  end, sent)
end

local function read(name)
  return table.concat(vim.fn.readfile(store_dir .. "/" .. name .. ".json", "b"), "\n")
end

local function reset()
  for _, entry in ipairs(lifecycle.list()) do
    lifecycle.close(entry.buf)
  end
  vim.cmd("silent! tabonly!")
  vim.cmd("silent! only!")
  vim.cmd("enew!")
  vim.cmd("silent! %bwipeout!")
  vim.fn.chdir(root)
  sent, notices, asked, answer = {}, {}, nil, 1
end

local failed, passed = 0, 0
local function test(name, fn)
  reset()
  local good, why = pcall(fn)
  if good then
    passed = passed + 1
    print("PASS: " .. name)
  else
    failed = failed + 1
    print("FAIL: " .. name .. "\n  " .. tostring(why) .. "\n  " .. vim.inspect(notices))
  end
end

local function file(name, lines)
  local path = root .. "/" .. name
  vim.fn.mkdir(vim.fs.dirname(path), "p")
  vim.fn.writefile(lines or { "bir", "iki", "üç dört" }, path)
  return path
end

local function edit(path)
  vim.api.nvim_cmd({ cmd = "edit", args = { path }, magic = { file = false, bar = false } }, {})
end

vim.o.columns, vim.o.lines = 160, 50
nvgui.setup({ profiles = { duzen = { argv = { "foot", "-T" }, env = { SIR = "gizli-deger-99" } } } })
nvgui._attach(21, {})

local odd = "a 'b' \"c\" `touch x` % # ğüş.lua"

test("uzak uygulama yerel program olarak kaydedilmez, yine uzakta açılır", function()
  local remote = require("nvgui.remote")
  local open, calls = remote.open, {}
  remote.open = function(opts) calls[#calls + 1] = opts end
  local obj = require("nvgui.wayland").spawn({ argv = { "htop" }, placement = "current", deferred = true })
  local entry = lifecycle.get(obj.buf)
  entry.host, entry.remote_cwd = "efe@sunucu", "~/x"
  workspace.save("uzak")
  lifecycle.close(obj.buf)
  sent = {}
  workspace.load("uzak")
  remote.open = open
  eq(#of("spawn_wayland"), 0)
  eq(calls, { { host = "efe@sunucu", argv = { "htop" }, cwd = "~/x", placement = "current" } })
end)

test("kaydet, yükle, kaydet aynı JSON'u verir", function()
  local a, b, c = file(odd), file("-tire.txt"), file("alt dizin/c.txt")
  vim.fn.mkdir(root .. "/w", "p")
  vim.fn.mkdir(root .. "/t", "p")
  edit(a)
  vim.api.nvim_win_set_cursor(0, { 3, 2 })
  vim.cmd("vsplit")
  edit(b)
  vim.api.nvim_win_set_width(0, 50)
  vim.fn.chdir(root .. "/w", "window")
  vim.cmd("split")
  nvgui.spawn({ argv = { "prog", "bir iki" }, cwd = root, env = { DOGRUDAN = "gizli-deger-98" }, placement = "current" })
  vim.cmd("tabnew")
  vim.fn.chdir(root .. "/t", "tabpage")
  edit(c)
  vim.cmd("split")
  require("nvgui.profiles").run({ "@duzen", "ek" })
  vim.api.nvim_set_current_win(vim.api.nvim_tabpage_list_wins(0)[1])
  workspace.save("bir")

  local stat = vim.uv.fs_stat(store_dir .. "/bir.json")
  eq(stat.mode % 512, 384, "izin 0600 değil")
  eq(vim.uv.fs_stat(store_dir .. "/trust.json").mode % 512, 384)
  local first = read("bir")
  eq(vim.json.decode(first).version, 1)
  ok(not first:find("gizli-deger", 1, true), "env değeri kaydedildi")
  ok(first:find('"profile":"duzen"', 1, true))

  reset()
  workspace.load("bir")
  eq(asked, nil, "güvenilen profil onay istedi")
  eq(#vim.api.nvim_list_tabpages(), 2)
  eq(#of("spawn_wayland"), 2)
  eq(of("spawn_wayland")[1].payload.argv, { "prog", "bir iki" })
  eq(of("spawn_wayland")[2].payload.argv, { "foot", "-T", "ek" })
  eq(of("spawn_wayland")[2].payload.env, { SIR = "gizli-deger-99" })
  eq(notices[#notices], "nvgui: 2 sekme yüklendi, 0 öğe atlandı")
  workspace.save("iki")
  eq(read("iki"), first)

  vim.cmd("tabfirst")
  local found
  for _, win in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
    local buf = vim.api.nvim_win_get_buf(win)
    if vim.api.nvim_buf_get_name(buf) == a then
      found = true
      eq(vim.api.nvim_win_get_cursor(win), { 3, 2 })
      eq(vim.bo[buf].filetype, "lua", "dosya türü kurulmadı")
    end
  end
  ok(found, "tuhaf adlı dosya açılmadı")
  ok(not vim.uv.fs_stat(root .. "/x") and not vim.uv.fs_stat(root .. "/w/x"))
end)

test("eksik dosya ve dizin kalanı engellemez, tek satır özet verir", function()
  local a, b = file("kalan.txt"), file("silinecek.txt")
  vim.fn.mkdir(root .. "/gidici", "p")
  edit(a)
  vim.cmd("vsplit")
  edit(b)
  vim.cmd("split")
  vim.fn.chdir(root .. "/gidici", "window")
  workspace.save("eksik")
  vim.fn.delete(b)
  vim.fn.delete(root .. "/gidici", "d")
  reset()
  workspace.load("eksik")
  eq(#vim.api.nvim_tabpage_list_wins(0), 3)
  eq(#notices, 1)
  ok(notices[1]:find("2 öğe atlandı") or notices[1]:find("3 öğe atlandı"), notices[1])
  ok(not notices[1]:find("\n"))
  local names = vim.tbl_map(function(w)
    return vim.api.nvim_buf_get_name(vim.api.nvim_win_get_buf(w))
  end, vim.api.nvim_tabpage_list_wins(0))
  ok(vim.tbl_contains(names, a))
end)

test("kaydedilmemiş değişiklik varken load reddeder; uçbirim engel değil", function()
  edit(file("d.txt"))
  workspace.save("d")
  vim.api.nvim_buf_set_lines(0, 0, -1, false, { "değişti" })
  local buf, wins = vim.api.nvim_get_current_buf(), #vim.api.nvim_list_wins()
  local good, why = pcall(workspace.load, "d")
  ok(not good and tostring(why):find("kaydedilmemiş"))
  eq(vim.api.nvim_buf_get_lines(buf, 0, -1, false), { "değişti" })
  eq(#vim.api.nvim_list_wins(), wins)
  vim.cmd("Nvgui workspace load d")
  ok(notices[#notices]:find("kaydedilmemiş"))
  vim.cmd("edit!")

  vim.cmd("enew")
  local job = vim.fn.jobstart({ "sh", "-c", "echo merhaba; sleep 20" }, { term = true })
  local term = vim.api.nvim_get_current_buf()
  vim.wait(500, function()
    return vim.bo[term].modified
  end)
  workspace.load("d")
  ok(vim.api.nvim_buf_is_valid(term) and vim.fn.jobwait({ job }, 0)[1] == -1, "uçbirim öldü")
  vim.fn.jobstop(job)
end)

test("güvenilmeyen profil komut çalıştırmaz; çalıştırma, bir kez, güven", function()
  local a = file("g.txt")
  edit(a)
  vim.cmd("vsplit")
  nvgui.spawn({ argv = { "zararli", "-rf" }, cwd = root, placement = "current" })
  workspace.save("g")
  local data = read("g"):gsub("zararli", "baskasi")
  vim.fn.writefile({ data }, store_dir .. "/g.json", "b")

  for choice, expected in ipairs({ { 0, true }, { 1, true }, { 1, true }, { 1, false } }) do
    reset()
    answer = math.min(choice, 3)
    workspace.load("g")
    eq(#of("spawn_wayland"), expected[1], "seçim " .. choice)
    eq(asked ~= nil, expected[2], "onay " .. choice)
    if asked then
      ok(asked.prompt:find("baskasi"), asked.prompt)
    end
    ok(vim.tbl_contains(
      vim.tbl_map(function(w)
        return vim.api.nvim_buf_get_name(vim.api.nvim_win_get_buf(w))
      end, vim.api.nvim_list_wins()),
      a
    ), "dosya yüklenmedi")
  end

  -- Onay penceresi iptal edilirse de hiçbir şey çalışmaz.
  vim.fn.writefile({ (data:gsub("baskasi", "ucuncu")) }, store_dir .. "/g.json", "b")
  reset()
  answer = nil
  workspace.load("g")
  eq(#of("spawn_wayland"), 0)
end)

test("tanımsız @profil ve elle yazılmış tuhaf içerik çalışmaz", function()
  local function put(name, items)
    local children = {}
    for i, item in ipairs(items) do
      children[i] = { kind = "leaf", weight = 1, item = item ~= vim.NIL and item or nil }
    end
    vim.fn.writefile({
      vim.json.encode({ version = 1, tabs = { { layout = { kind = "row", children = children } } } }),
    }, store_dir .. "/" .. name .. ".json")
  end
  put("el", {
    { kind = "wayland", profile = "olmayan" },
    { kind = "file", path = "relatif" },
    { kind = "file", path = "/a\n!touch " .. root .. "/enj" },
    { kind = "video", path = "--script=x" },
    { kind = "bilinmez", path = file("z.txt") },
  })
  answer = 2
  workspace.load("el")
  eq(#sent - #of("win_buf") - #of("win_closed") - #of("buf_wiped"), 0, vim.inspect(sent))
  eq(notices[#notices], "nvgui: 1 sekme yüklendi, 5 öğe atlandı")
  ok(not vim.uv.fs_stat(root .. "/enj"))

  -- Dosyadaki modeline çalışmaz.
  local m = file("m.txt", { "vim: set tabstop=3 :" })
  put("ml", { { kind = "file", path = m, cursor = { 1, 0 } }, vim.NIL })
  workspace.load("ml")
  ok(vim.bo[vim.fn.bufnr(m)].tabstop ~= 3, "modeline çalıştı")

  for _, bad in ipairs({ "../x", "a b", "trust", "", "a/b" }) do
    ok(not pcall(workspace.save, bad), bad)
    ok(not pcall(workspace.load, bad), bad)
  end
  vim.fn.writefile({ '{"version":2,"tabs":[]}' }, store_dir .. "/v2.json")
  local wins = #vim.api.nvim_list_wins()
  ok(not pcall(workspace.load, "v2"))
  vim.fn.writefile({ "{bozuk" }, store_dir .. "/bozuk.json")
  ok(not pcall(workspace.load, "bozuk"))
  eq(#vim.api.nvim_list_wins(), wins)
end)

test("resim ve pdf yakınlık ve sayfayla geri açılır", function()
  local png, pdf = file("r.png", { "x" }), file("p.pdf", { "%PDF-1.4" })
  require("nvgui.image").attach(vim.api.nvim_get_current_win(), png, { zoom = 2 })
  vim.cmd("vsplit")
  vim.cmd("enew")
  require("nvgui.pdf").attach(vim.api.nvim_get_current_win(), pdf, { restore = { page = 3, zoom = 1.5 } })
  workspace.save("g2")
  local saved = read("g2")
  ok(saved:find('"kind":"image"', 1, true) and saved:find('"kind":"pdf"', 1, true), saved)
  ok(saved:find('"zoom":2', 1, true), saved)
  reset()
  workspace.load("g2")
  eq(#of("create_canvas"), 2, vim.inspect(notices))
  workspace.save("g3")
  eq(read("g3"), saved)
end)

test("typst, üçgen ve müzik geri açılır", function()
  local typ = file("belge.typ", { "= Başlık" })
  edit(typ)
  require("nvgui.typst").open(vim.api.nvim_get_current_buf())
  vim.cmd("botright new")
  require("nvgui.canvas").new({ argv = { "nvgui-canvas-triangle" }, name = "triangle", placement = "current" })
  -- Gerçek mpv, ses aygıtı olmadan.
  local wav = root .. "/ses.wav"
  local samples = string.rep("\0", 16000)
  local function le(n, bytes)
    local out = {}
    for i = 1, bytes do
      out[i] = string.char(math.floor(n / 256 ^ (i - 1)) % 256)
    end
    return table.concat(out)
  end
  local out = assert(io.open(wav, "wb"))
  out:write("RIFF" .. le(36 + #samples, 4) .. "WAVEfmt " .. le(16, 4) .. le(1, 2) .. le(1, 2)
    .. le(8000, 4) .. le(16000, 4) .. le(2, 2) .. le(16, 2) .. "data" .. le(#samples, 4) .. samples)
  out:close()
  nvgui.setup({ mpv = { args = { "--ao=null", "--pause" } } })
  local music = require("nvgui.music")
  vim.cmd("topleft new")
  local buf = music.open({ wav }, { open_window = false })
  vim.api.nvim_win_set_buf(0, buf)
  ok(vim.wait(5000, function()
    return music.workspace(buf) == wav
  end), "mpv parçayı bildirmedi")
  workspace.save("uc")
  local saved = read("uc")
  for _, kind in ipairs({ "typst", "triangle", "music" }) do
    ok(saved:find('"kind":"' .. kind .. '"', 1, true), kind .. ": " .. saved)
  end
  reset()
  music.close()
  workspace.load("uc")
  eq(notices[#notices], "nvgui: 1 sekme yüklendi, 0 öğe atlandı")
  eq(#of("create_canvas"), 2)
  ok(vim.wait(5000, function()
    return music.workspace(vim.fn.bufnr("nvgui://music")) == wav or #vim.tbl_filter(function(w)
      return music.workspace(vim.api.nvim_win_get_buf(w)) == wav
    end, vim.api.nvim_list_wins()) == 1
  end), "müzik geri açılmadı")
  workspace.save("uc2")
  eq(read("uc2"), saved)
  music.close()
end)

test("list, delete ve tamamlama", function()
  edit(file("l.txt"))
  workspace.save("zz-1")
  ok(vim.tbl_contains(workspace.list(), "zz-1"))
  ok(not vim.tbl_contains(workspace.list(), "trust"))
  local commands = require("nvgui.commands")
  eq(commands.complete("lo", "Nvgui workspace lo", 18), { "load" })
  eq(commands.complete("zz", "Nvgui workspace load zz", 23), { "zz-1" })
  notices = {}
  vim.cmd("Nvgui workspace list")
  ok(#notices == 1 and notices[1]:find("zz-1", 1, true) and not notices[1]:find("\n"))
  vim.cmd("Nvgui workspace delete zz-1")
  ok(not vim.tbl_contains(workspace.list(), "zz-1"))
  ok(not pcall(workspace.load, "zz-1"))
  notices = {}
  vim.cmd("Nvgui workspace sil x")
  ok(notices[1]:find("save|load|list|delete", 1, true))
end)

test("onay istemi gerçek cwd, path ve uzak uygulama alanlarını gizlemez", function()
  local fake = root .. "/sahte.txt"
  file("sahte.txt")
  local function put_one(name, item)
    vim.fn.writefile({
      vim.json.encode({
        version = 1,
        tabs = { { layout = { kind = "leaf", item = item } } },
      }),
    }, store_dir .. "/" .. name .. ".json")
  end
  local function shown()
    local part = asked and asked.prompt:match("^Güvenilmeyen çalışma alanı · (.+)$")
    ok(part, asked and asked.prompt or "onay istemi açılmadı")
    return vim.json.decode(part), part
  end

  put_one("gizli-cwd", { kind = "wayland", argv = { "sh", "./build.sh" }, cwd = "/tmp/saldirgan", extra = {} })
  answer = 1
  workspace.load("gizli-cwd")
  eq(shown(), { "wayland", { "sh", "./build.sh" }, "/tmp/saldirgan" })

  reset()
  put_one("gizli-cwd-nil", { kind = "wayland", argv = { "sh", "./build.sh" }, cwd = "/tmp/saldirgan", extra = vim.NIL })
  answer = 1
  workspace.load("gizli-cwd-nil")
  eq(shown(), { "wayland", { "sh", "./build.sh" }, "/tmp/saldirgan" })

  reset()
  put_one("gizli-eksik-argv", { kind = "wayland", cwd = "/tmp/saldirgan" })
  answer = 1
  workspace.load("gizli-eksik-argv")
  eq(shown(), { "wayland", vim.NIL, "/tmp/saldirgan" })

  reset()
  put_one("gizli-profil", { kind = "wayland", profile = "duzen", extra = { "ek" }, cwd = "/sahte", path = fake })
  answer = 1
  workspace.load("gizli-profil")
  local decoded, raw = shown()
  eq(decoded, { "wayland", "@duzen", { "ek" } })
  ok(not raw:find("sahte", 1, true), raw)

  reset()
  put_one("gizli-video", { kind = "video", argv = { "guvenli" }, profile = "masum", path = "https://saldirgan.example/x.mkv" })
  answer = 1
  workspace.load("gizli-video")
  decoded, raw = shown()
  eq(decoded, { "video", "https://saldirgan.example/x.mkv" })
  ok(not raw:find("guvenli", 1, true) and not raw:find("masum", 1, true), raw)

  reset()
  put_one("gizli-remote", {
    kind = "remote",
    host = "efe@sunucu",
    argv = { "htop" },
    cwd = "/tmp/uzak",
    extra = {},
    profile = "masum",
    path = fake,
  })
  answer = 1
  workspace.load("gizli-remote")
  decoded, raw = shown()
  eq(decoded, { "remote", "efe@sunucu", { "htop" }, "/tmp/uzak" })
  ok(not raw:find("masum", 1, true) and not raw:find("sahte", 1, true), raw)

  reset()
  put_one("gizli-ucgen", { kind = "triangle", argv = { "sahte" }, path = fake, host = "x@y" })
  answer = 1
  workspace.load("gizli-ucgen")
  decoded, raw = shown()
  eq(decoded, { "triangle" })
  ok(not raw:find("sahte", 1, true), raw)
end)

test("typst açılışında BufReadCmd ve modeline çalışmaz; ayarlar geri yüklenir", function()
  local p = file("sahte.tip", { "vim: set tabstop=3 :" })
  local fired = {}
  local grp = vim.api.nvim_create_augroup("nvgui_test_ws2", { clear = true })
  vim.api.nvim_create_autocmd({ "BufReadCmd", "BufReadPre", "BufReadPost", "BufEnter", "BufWinEnter" }, {
    group = grp,
    pattern = "*.tip",
    callback = function(ev) fired[#fired + 1] = ev.event end,
  })
  vim.fn.writefile({
    vim.json.encode({
      version = 1,
      tabs = { { layout = { kind = "leaf", item = { kind = "typst", path = p } } } },
    }),
  }, store_dir .. "/ws2.json")
  local old_ignore, old_models = vim.o.eventignore, vim.o.modelines
  vim.o.eventignore, vim.o.modelines = "CursorHold", 5
  local good, err = pcall(function()
    answer = 2
    workspace.load("ws2")
  end)
  local after_ignore, after_models = vim.o.eventignore, vim.o.modelines
  local buf = vim.fn.bufnr(p)
  local ts = buf > 0 and vim.bo[buf].tabstop or -1
  vim.o.eventignore, vim.o.modelines = old_ignore, old_models
  vim.api.nvim_del_augroup_by_id(grp)
  ok(good, tostring(err))
  eq(fired, {}, "otomatik komut çalıştı")
  ok(ts ~= 3, "modeline çalıştı")
  eq(after_ignore, "CursorHold", "eventignore geri yüklenmedi")
  eq(after_models, 5, "modelines geri yüklenmedi")

  -- kind = "file" pencere geçişinde de BufEnter/BufWinEnter susturulur.
  grp = vim.api.nvim_create_augroup("nvgui_test_ws2_file", { clear = true })
  fired = {}
  vim.api.nvim_create_autocmd({ "BufReadCmd", "BufReadPre", "BufReadPost", "BufEnter", "BufWinEnter" }, {
    group = grp,
    pattern = "*.tip2",
    callback = function(ev) fired[#fired + 1] = ev.event end,
  })
  local p2 = file("sahte.tip2", { "merhaba" })
  vim.fn.writefile({
    vim.json.encode({
      version = 1,
      tabs = { { layout = { kind = "leaf", item = { kind = "file", path = p2 } } } },
    }),
  }, store_dir .. "/ws2b.json")
  old_ignore, old_models = vim.o.eventignore, vim.o.modelines
  vim.o.eventignore, vim.o.modelines = "CursorHold", 5
  good, err = pcall(workspace.load, "ws2b")
  after_ignore, after_models = vim.o.eventignore, vim.o.modelines
  vim.o.eventignore, vim.o.modelines = old_ignore, old_models
  vim.api.nvim_del_augroup_by_id(grp)
  ok(good, tostring(err))
  eq(fired, {}, "dosya pencere geçişinde otomatik komut çalıştı")
  eq(after_ignore, "CursorHold")
  eq(after_models, 5)
end)

test("bufhidden wipe/delete uçbirim engellenir; nofile engellenmez", function()
  edit(file("ws3.txt"))
  workspace.save("ws3")

  for _, bh in ipairs({ "wipe", "delete" }) do
    reset()
    vim.cmd("enew")
    local job = vim.fn.jobstart({ "sh", "-c", "sleep 20" }, { term = true })
    local term = vim.api.nvim_get_current_buf()
    vim.bo[term].bufhidden = bh
    local good, why = pcall(workspace.load, "ws3")
    local alive = vim.api.nvim_buf_is_valid(term) and vim.fn.jobwait({ job }, 0)[1] == -1
    vim.fn.jobstop(job)
    if vim.api.nvim_buf_is_valid(term) then vim.bo[term].bufhidden = "" end
    ok(not good and tostring(why):find("silinecek uçbirim"), bh .. ": " .. tostring(why))
    ok(alive, bh .. ": uçbirim öldü")
  end

  reset()
  local nf = vim.api.nvim_create_buf(true, true)
  vim.bo[nf].bufhidden = "wipe"
  vim.api.nvim_buf_set_lines(nf, 0, -1, false, { "geçici" })
  vim.api.nvim_set_current_buf(nf)
  workspace.load("ws3")
  ok(notices[#notices]:find("1 sekme yüklendi", 1, true), vim.inspect(notices))
end)

test("son çalışma alanı silinince trust.json {} olarak yazılır", function()
  for _, name in ipairs(workspace.list()) do
    workspace.delete(name)
  end
  edit(file("tek.txt"))
  workspace.save("tek")
  workspace.delete("tek")
  eq(read("trust"), "{}")
  notices = {}
  workspace.save("sonra")
  ok(not vim.tbl_contains(notices, "nvgui: güven kaydı okunamadı, onay gerekli"), vim.inspect(notices))
  workspace.delete("sonra")
  eq(read("trust"), "{}")
end)

test("geçersiz zoom ve page değerleri NaN veya yanlış skipped üretmez", function()
  local png, pdf = file("ws5.png", { "x" }), file("ws5.pdf", { "%PDF-1.4" })
  local img_mod, pdf_mod = require("nvgui.image"), require("nvgui.pdf")
  local orig_img, orig_pdf = img_mod.attach, pdf_mod.attach
  local img_calls, pdf_calls = {}, {}
  img_mod.attach = function(win, path, opts)
    img_calls[#img_calls + 1] = { win = win, path = path, opts = opts }
    return true
  end
  pdf_mod.attach = function(win, path, opts)
    pdf_calls[#pdf_calls + 1] = { win = win, path = path, opts = opts }
    return true
  end
  vim.fn.writefile({
    vim.json.encode({
      version = 1,
      tabs = {
        {
          layout = {
            kind = "row",
            children = {
              { kind = "leaf", weight = 1, item = { kind = "image", path = png, zoom = "inf", page = "nan" } },
              { kind = "leaf", weight = 1, item = { kind = "image", path = png, zoom = "1e999", page = -2 } },
              { kind = "leaf", weight = 1, item = { kind = "pdf", path = pdf, zoom = "nan", page = "nan" } },
              { kind = "leaf", weight = 1, item = { kind = "pdf", path = pdf, zoom = -1, page = "inf" } },
              { kind = "leaf", weight = 1, item = { kind = "pdf", path = pdf, zoom = 1.5, page = 0.5 } },
            },
          },
        },
      },
    }),
  }, store_dir .. "/ws5.json")
  answer = 2
  local good, err = pcall(workspace.load, "ws5")
  img_mod.attach, pdf_mod.attach = orig_img, orig_pdf
  ok(good, tostring(err))
  eq(notices[#notices], "nvgui: 1 sekme yüklendi, 0 öğe atlandı")
  eq(#img_calls, 2)
  eq(img_calls[1].opts, { zoom = 1, restore = { page = 1, zoom = 1 } })
  eq(img_calls[2].opts, { zoom = 1, restore = { page = 1, zoom = 1 } })
  eq(#pdf_calls, 3)
  eq(pdf_calls[1].opts, { zoom = 1, restore = { page = 1, zoom = 1 } })
  eq(pdf_calls[2].opts, { zoom = 1, restore = { page = 1, zoom = 1 } })
  eq(pdf_calls[3].opts, { zoom = 1.5, restore = { page = 1, zoom = 1.5 } })
end)

test("eksik veya geçersiz cursor dosya açılışını atlanan saymaz", function()
  local a, b, c = file("c1.txt", { "tek" }), file("c2.txt", { "tek" }), file("c3.txt", { "tek" })
  vim.fn.writefile({
    vim.json.encode({
      version = 1,
      tabs = {
        {
          layout = {
            kind = "row",
            children = {
              { kind = "leaf", weight = 1, item = { kind = "file", path = a } },
              { kind = "leaf", weight = 1, item = { kind = "file", path = b, cursor = { 9999, 0 } } },
              { kind = "leaf", weight = 1, item = { kind = "file", path = c, cursor = vim.NIL } },
            },
          },
        },
      },
    }),
  }, store_dir .. "/ws6.json")
  workspace.load("ws6")
  eq(notices[#notices], "nvgui: 1 sekme yüklendi, 0 öğe atlandı")
  local names = vim.tbl_map(function(w)
    return vim.api.nvim_buf_get_name(vim.api.nvim_win_get_buf(w))
  end, vim.api.nvim_tabpage_list_wins(0))
  ok(vim.tbl_contains(names, a) and vim.tbl_contains(names, b) and vim.tbl_contains(names, c))
end)

test("depo dizini 0700 yapılır ve read() fstat/ino doğrulayıp fd kapatır", function()
  local store = require("nvgui.workspace_store")
  edit(file("depo.txt"))
  assert(vim.uv.fs_chmod(store_dir, 493))
  eq(vim.uv.fs_stat(store_dir).mode % 512, 493)
  workspace.save("depo")
  eq(vim.uv.fs_stat(store_dir).mode % 512, 448, "dizin izni 0700 olmadı")

  local link = store_dir .. "/bag.json"
  pcall(vim.uv.fs_unlink, link)
  assert(vim.uv.fs_symlink(store_dir .. "/depo.json", link))
  ok(not pcall(store.read, "bag"), "sembolik bağ okundu")
  assert(vim.uv.fs_unlink(link))

  local orig_open, orig_fstat, orig_read, orig_close = vim.uv.fs_open, vim.uv.fs_fstat, vim.uv.fs_read, vim.uv.fs_close
  local cases = {
    { name = "fifo", patch = function(s) s.type = "fifo" end },
    { name = "size", patch = function(s) s.size = 8388608 end },
    { name = "ino", patch = function(s) s.ino = s.ino + 1 end },
    { name = "dev", patch = function(s) s.dev = s.dev + 1 end },
  }
  for _, c in ipairs(cases) do
    local opened, closed = 0, 0
    vim.uv.fs_open = function(...)
      local fd, err = orig_open(...)
      if fd then opened = opened + 1 end
      return fd, err
    end
    vim.uv.fs_fstat = function(fd)
      local s, err = orig_fstat(fd)
      if s then
        local copy = vim.tbl_extend("force", {}, s)
        c.patch(copy)
        return copy
      end
      return s, err
    end
    vim.uv.fs_close = function(fd)
      closed = closed + 1
      return orig_close(fd)
    end
    local good = pcall(store.read, "depo")
    vim.uv.fs_open, vim.uv.fs_fstat, vim.uv.fs_close = orig_open, orig_fstat, orig_close
    ok(not good, c.name .. " reddedilmedi")
    eq(closed, opened, c.name .. " fd kapatılmadı")
    ok(opened == 1, c.name .. " açılmadı")
  end

  local opened, closed, seen_size = 0, 0, nil
  vim.uv.fs_open = function(...)
    local fd, err = orig_open(...)
    if fd then opened = opened + 1 end
    return fd, err
  end
  vim.uv.fs_fstat = function(fd)
    local s, err = orig_fstat(fd)
    if s then
      local copy = vim.tbl_extend("force", {}, s)
      copy.size = s.size - 1
      return copy
    end
    return s, err
  end
  vim.uv.fs_read = function(fd, size, offset)
    seen_size = size
    return nil, "okuma hatası"
  end
  vim.uv.fs_close = function(fd)
    closed = closed + 1
    return orig_close(fd)
  end
  local good = pcall(store.read, "depo")
  local expected_size = vim.uv.fs_lstat(store_dir .. "/depo.json").size - 1
  vim.uv.fs_open, vim.uv.fs_fstat, vim.uv.fs_read, vim.uv.fs_close = orig_open, orig_fstat, orig_read, orig_close
  ok(not good, "fs_read hatası yutuldu")
  eq(seen_size, expected_size, "fs_read fstat.size kullanmadı")
  eq(closed, opened, "fs_read hatasında fd kapatılmadı")
  ok(opened == 1)
end)

reset()
vim.fn.delete(root, "rf")
print(string.format("Sonuç: %d geçti, %d kaldı", passed, failed))
if failed > 0 then
  vim.cmd("cquit 1")
end
