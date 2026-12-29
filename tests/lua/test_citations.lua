-- BibTeX ayrıştırma, kanıta dayalı eşleşme ve alıntı biçimleri.
local c = require("nvgui.citations")
local api, uv = vim.api, vim.uv
local passed, failed, tests = 0, 0, {}
local notices = {}
vim.notify = function(msg) notices[#notices + 1] = tostring(msg) end
local function test(name, fn) tests[#tests + 1] = { name = name, fn = fn } end
local function eq(a, b, msg)
  if not vim.deep_equal(a, b) then
    error((msg or "eşitlik") .. ": beklenen=" .. vim.inspect(b) .. " gelen=" .. vim.inspect(a), 2)
  end
end
local function write(path, data)
  local f = assert(io.open(path, "wb"))
  f:write(data)
  f:close()
  return path
end
local function dir()
  local d = vim.fn.tempname() .. " `ç' \"dizin\""
  vim.fn.mkdir(d, "p")
  return uv.fs_realpath(d)
end
local function keys(list) return vim.tbl_map(function(e) return e.key end, list) end
local function reset()
  notices = {}
  vim.cmd("silent! only!")
  local fresh = api.nvim_create_buf(true, false)
  api.nvim_win_set_buf(0, fresh)
  for _, b in ipairs(api.nvim_list_bufs()) do
    if b ~= fresh then pcall(api.nvim_buf_delete, b, { force = true }) end
  end
end
local function lines(b) return api.nvim_buf_get_lines(b, 0, -1, false) end
local function open(path)
  vim.cmd.edit(vim.fn.fnameescape(path))
  return api.nvim_get_current_buf()
end

local BIB = [==[
% @article{yorumda, title = {Yok}}
@comment{ @book{gizli, title={Gizli}} }
@preamble{ "\newcommand{\x}{y}" }
@string{ dergi = "Türk " # {Dergisi} }
@article{şahin2020,
  author = {Şahin, Ayşe and {van {der} Berg}, J.},
  title = {{Çok} {İç {İçe}} Parantez: B{\"o}l{\"u}m},
  journal = dergi # ", Cilt 1",
  year = 2020,
  doi = {https://doi.org/10.1000/ABC.123},
}
@book(parantezli, title = "Tırnaklı {başlık} (ek)", file = {Açıklama:kitaplar/b k.pdf:application/pdf})
@misc{bozuk, title = {kapanmıyor
]==]

test("ayrıştırıcı: iç içe parantez, @string, yorum, Türkçe, bozuk kayıt", function()
  local e = c.parse(BIB)
  eq(keys(e), { "şahin2020", "parantezli" })
  eq(e[1].fields.journal, "Türk Dergisi, Cilt 1")
  eq(e[1].fields.year, "2020")
  eq(c.plain(e[1].fields.title), "Çok İç İçe Parantez: Bölüm")
  eq(c.plain(e[1].fields.author), "Şahin, Ayşe and van der Berg, J.")
  eq(c.plain(e[2].fields.title), "Tırnaklı başlık (ek)")
  eq(c.parse("@article{a,}@x"), { { type = "article", key = "a", fields = {} } })
  eq(c.parse(string.rep("@a{", 1000)), {})
end)

test("eşleşme yalnız kanıtla: dosya > DOI > tam başlık; yoksa boş", function()
  local d = dir()
  vim.fn.mkdir(d .. "/kitaplar", "p")
  local pdf = write(d .. "/kitaplar/b k.pdf", "%PDF")
  local e = c.parse(BIB)
  for _, x in ipairs(e) do x.dir = d end
  eq(keys(c.match(e, pdf, "çok iç içe parantez bölüm", "10.1000/abc.123")), { "parantezli" })
  eq(keys(c.match(e, d .. "/başka.pdf", "", "bkz. doi:10.1000/abc.123.")), { "şahin2020" })
  eq(keys(c.match(e, d .. "/başka.pdf", "Çok İç İçe Parantez — Bölüm", "")), { "şahin2020" })
  eq(c.match(e, d .. "/başka.pdf", "Çok İç İçe", "10.1000/abc.1234"), {}, "kısmi eşleşme yok")
  eq(c.match(e, d .. "/başka.pdf", "", ""), {})
end)

test("biçimler, kaçışlar, tireleme ve satır akıtma", function()
  eq(c.flow("Bir ke-\nlime ve satır\nsonu"), "Bir kelime ve satır sonu")
  eq(c.flow("çö-\r\nzüm"), "çözüm")
  eq(c.flow("Kuzey-\nDoğu"), "Kuzey-Doğu")
  eq(c.flow("ayır\2\nma"), "ayırma")
  local o = { text = "# [a]_b*", page = 12, path = "alt dizin/a (1)#.pdf", name = "Ad [x]" }
  eq(c.format("markdown", o), { "> \\# \\[a\\]\\_b\\*", "", "— [Ad \\[x\\], s. 12](alt%20dizin/a%20%281%29%23.pdf#page=12)" })
  eq(c.format("typst", vim.tbl_extend("force", o, { text = "#[x] @y $z // \\" })), {
    '#quote(block: true, attribution: [#link("alt%20dizin/a%20%281%29%23.pdf#page=12")[Ad \\[x\\], s. 12]])[\\#\\[x\\] \\@y \\$z \\/\\/ \\\\]',
  })
  local tex = c.format("tex", vim.tbl_extend("force", o, { text = "%50 & a_b {x} \\ ~^" }))
  eq(tex[2], "\\%50 \\& a\\_b \\{x\\} \\textbackslash{} \\textasciitilde{}\\textasciicircum{}")
  eq(tex[4], "\\hfill--- \\href{alt\\%20dizin/a\\%20\\%281\\%29\\%23.pdf\\#page=12}{Ad [x], s.~12}")
  o.key, o.text = "k20", "m"
  eq(c.format("markdown", o)[3], "— [@k20, s. 12]")
  eq(c.format("typst", o), { "#quote(block: true, attribution: [@k20[s. 12]])[m]" })
  eq(c.format("tex", o)[4], "\\hfill--- \\cite[s.~12]{k20}")
  o.key = "a/b"
  eq(c.format("typst", o), { '#quote(block: true, attribution: [#cite(label("a/b"), supplement: [s. 12])])[m]' })
end)

test("Typst çıktısı gerçek typst ile derlenir", function()
  if vim.fn.executable("typst") ~= 1 then
    print("  (typst yok, atlandı)")
    return
  end
  local d = dir()
  write(d .. "/k.bib", "@book{k20, title={T}, author={A}, year={2020}}\n")
  local out = {}
  local nasty = "= başlık - madde + 1. # [ ] @ $ * _ ` < > ~ / // /* \\ ' \" …"
  vim.list_extend(out, c.format("typst", { text = nasty, page = 1, path = "a b.pdf", name = nasty }))
  out[#out + 1] = ""
  vim.list_extend(out, c.format("typst", { text = nasty, page = 2, path = "a.pdf", name = "n", key = "k20" }))
  out[#out + 1] = '#bibliography("k.bib")'
  write(d .. "/t.typ", table.concat(out, "\n") .. "\n")
  local r = vim.system({ "typst", "compile", d .. "/t.typ", d .. "/t.pdf" }, { text = true }):wait(20000)
  eq(r.code, 0, r.stderr)
end)

test("kayıt kaynakları: dizin, proje köküne kadar üstler, Typst ve pandoc bildirimi", function()
  reset()
  local root = dir()
  for _, p in ipairs({ "/.git", "/yazı/alt", "/kaynak", "/dışarı" }) do vim.fn.mkdir(root .. p, "p") end
  write(root .. "/kok.bib", "@a{kok, title={K}}")
  write(root .. "/yazı/alt/yakin.bib", "@a{yakin, title={Y}}")
  write(root .. "/kaynak/t.bib", "@a{typstlu, title={T}}")
  write(root .. "/kaynak/p q.bib", "@a{pandoc, title={P}}")
  write(root .. "/dışarı/x.bib", "@a{disari, title={X}}")
  local typ = open(write(root .. "/yazı/alt/a.typ", '#bibliography(("/kaynak/t.bib",))\n'))
  eq(keys(c.entries(typ, "typst")), { "typstlu", "yakin", "kok" })
  local md = open(write(root .. "/yazı/alt/a.md", "---\nbibliography:\n  - \"../../kaynak/p q.bib\"\n---\n"))
  eq(keys(c.entries(md, "markdown")), { "pandoc", "yakin", "kok" })
  md = open(write(root .. "/yazı/b.md", "---\nbibliography: [../kaynak/t.bib]\n---\n"))
  eq(keys(c.entries(md, "markdown")), { "typstlu", "kok" })
end)

local function session(pdf)
  return { path = pdf, meta = { title = "" }, info = "", cite_id = 1, closed = false }
end
local function req(manual)
  return { selection = { text = "alın\ntı", page = 3 }, manual = manual, request = 1 }
end

test("ekleme: imleç konumu, göreli yol, tek geri alma adımı", function()
  reset()
  local d = dir()
  vim.fn.mkdir(d .. "/yazı", "p")
  local buf = open(write(d .. "/yazı/a.md", "bir\niki\n"))
  api.nvim_win_set_cursor(0, { 1, 0 })
  api.nvim_buf_set_lines(buf, 1, 2, false, { "iki değişti" })
  c.insert(session(d .. "/-kitap ç.pdf"), req())
  eq(lines(buf), { "bir", "", "> alın tı", "", "— [-kitap ç, s. 3](../-kitap%20ç.pdf#page=3)", "", "iki değişti" })
  vim.cmd("silent undo")
  eq(lines(buf), { "bir", "iki değişti" }, "tek geri alma yalnız alıntıyı kaldırır")
  api.nvim_buf_set_lines(buf, 0, -1, false, { "bir", "", "iki" })
  api.nvim_win_set_cursor(0, { 2, 0 })
  c.insert(session(d .. "/yazı/a.pdf"), req())
  eq(lines(buf), { "bir", "", "> alın tı", "", "— [a, s. 3](a.pdf#page=3)", "", "iki" })
end)

test("tek eşleşme kullanılır, çoksa sorulur, yoksa uydurulmaz; gc listeyi açar", function()
  reset()
  local d = dir()
  local pdf = write(d .. "/k.pdf", "%PDF")
  write(d .. "/a.bib", "@a{bir, title={Bir}, file={k.pdf}}\n@a{iki, title={İki}, year=2001}")
  local buf = open(write(d .. "/y.typ", ""))
  local prompts = {}
  vim.ui.select = function(items, opts, cb)
    prompts[#prompts + 1] = { opts.prompt, vim.tbl_map(opts.format_item, items) }
    cb(items[#items])
  end
  c.insert(session(pdf), req())
  eq(lines(buf)[1], "#quote(block: true, attribution: [@bir[s. 3]])[alın tı]")
  eq(#prompts, 0)
  api.nvim_buf_set_lines(buf, 0, -1, false, { "" })
  c.insert(session(pdf), req(true))
  eq(prompts[1], { "Kaynak:", { "bir — Bir", "iki — İki (2001)" } })
  eq(lines(buf)[1], "#quote(block: true, attribution: [@iki[s. 3]])[alın tı]")
  write(d .. "/a.bib", "@a{bir, file={k.pdf}}\n@a{iki, file={" .. pdf .. "}}")
  api.nvim_buf_set_lines(buf, 0, -1, false, { "" })
  prompts = {}
  c.insert(session(pdf), req())
  eq(#prompts, 1, "iki eşleşme sorulur")
  write(d .. "/a.bib", "@a{alakasiz, title={Başka}}")
  api.nvim_buf_set_lines(buf, 0, -1, false, { "" })
  c.insert(session(pdf), req())
  eq(lines(buf)[1], '#quote(block: true, attribution: [#link("k.pdf#page=3")[k, s. 3]])[alın tı]')
end)

test("birden çok hedefte sorulur (son kullanılan önce); hedef yoksa ileti", function()
  reset()
  local d = dir()
  local s = session(d .. "/k.pdf")
  c.insert(s, req())
  assert(notices[#notices]:find("Açık Markdown", 1, true))
  local a = open(write(d .. "/a.md", ""))
  local b = open(write(d .. "/b.tex", ""))
  local shown
  vim.ui.select = function(items, _, cb)
    shown = items
    cb(a)
  end
  c.insert(s, req())
  eq(#shown, 2)
  assert(vim.tbl_contains(shown, b))
  eq(lines(a)[1], "> alın tı")
  eq(lines(b), { "" })
  s.cite_id = 2
  c.insert(s, req())
  eq(lines(a)[1], "> alın tı", "eski istek hiçbir şey eklemez")
end)

test("tırnak içindeki } kaydı erken kesmez", function()
  local e = c.parse('@article{k, title = "x } y", year = 2020, file = {kitap.pdf}}\n@book{sonraki, year = 2021}')
  eq(keys(e), { "k", "sonraki" })
  eq(e[1].fields.title, "x } y")
  eq(e[1].fields.year, "2020")
  eq(e[1].fields.file, "kitap.pdf")
  eq(e[2].fields.year, "2021")
  local e2 = c.parse('@article{k2, title = "x } @book{sahte, year=1}", year = 2022}')
  eq(keys(e2), { "k2" })
  eq(e2[1].fields.year, "2022")
  local e3 = c.parse('@article{k3, title = "a \\" } b", year = 2023}')
  eq(keys(e3), { "k3" })
  eq(e3[1].fields.year, "2023")
end)

test("çok sayıda kapanmamış @a{ tarama bütçesiyle hızlı biter", function()
  local t0 = uv.hrtime()
  eq(c.parse(string.rep("@a{", 20000)), {})
  local ms = (uv.hrtime() - t0) / 1e6
  assert(ms < 1000, "çok uzun sürdü: " .. ms .. " ms")
end)

for _, t in ipairs(tests) do
  local good, err = pcall(t.fn)
  if good then
    passed = passed + 1
    print("PASS: " .. t.name)
  else
    failed = failed + 1
    print("FAIL: " .. t.name .. "\n  " .. tostring(err))
  end
end
print(string.format("\nSonuç: %d geçti, %d kaldı", passed, failed))
if failed > 0 then os.exit(1) end
