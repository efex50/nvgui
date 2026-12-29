-- `lua/nvgui/jupyter.lua`: hücreler, çıktı eşlemesi, `.ipynb` ve (varsa) gerçek çekirdek.
local jupyter = require("nvgui.jupyter")

local tests = {}
local function test(name, fn, needs_kernel)
  tests[#tests + 1] = { name = name, fn = fn, needs_kernel = needs_kernel }
end

local function eq(actual, expected, msg)
  if not vim.deep_equal(actual, expected) then
    error(string.format("%s: beklenen=%s gelen=%s", msg or "eşitlik", vim.inspect(expected), vim.inspect(actual)), 2)
  end
end

local function ok(cond, msg)
  if not cond then
    error(msg or "koşul sağlanmadı", 2)
  end
end

local notices = {}
vim.notify = function(msg)
  notices[#notices + 1] = tostring(msg)
end

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h")
local root = vim.fn.tempname() .. " jp `x` 'ğ'"
vim.fn.mkdir(root, "p")

local kernel_python = vim.env.NVGUI_JUPYTER_PYTHON or (here .. "/target/tmp/jvenv/bin/python")
if vim.fn.executable(kernel_python) == 0 then
  kernel_python = vim.fn.exepath("python3")
end
local has_kernel = vim.fn.executable(kernel_python) == 1
  and vim.system({ kernel_python, "-c", "import ipykernel, matplotlib, pandas, nbformat" }):wait(20000).code == 0

local function reset()
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    pcall(vim.api.nvim_buf_delete, b, { force = true })
  end
  vim.cmd("silent! only!")
  notices = {}
end

local function buffer(lines)
  vim.cmd("enew!")
  local buf = vim.api.nvim_get_current_buf()
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  return buf
end

--- Çıktı extmark'ları: satır -> birleştirilmiş metin.
local function outputs(buf)
  local ns = vim.api.nvim_get_namespaces().nvgui_jupyter_output
  local out = {}
  for _, m in ipairs(vim.api.nvim_buf_get_extmarks(buf, ns, 0, -1, { details = true })) do
    local parts = {}
    for _, line in ipairs(m[4].virt_lines) do
      parts[#parts + 1] = line[1][1]
    end
    out[m[2] + 1] = table.concat(parts, "\n")
  end
  return out
end

local function wait(pred, ms, msg)
  ok(vim.wait(ms or 20000, pred, 20), msg or ("zaman aşımı: " .. vim.inspect(notices)))
end

test("temizleme: ANSI, \\r ilerleme çubuğu, geri silme", function()
  eq(jupyter.clean("\27[0;31mHata\27[0m\r\n%10\r%50\r%100\nab\8c\1"), "Hata\n%100\nac")
end)

test("hücre ayrıştırma", function()
  local buf = buffer({ "import os", "", "# %% bir", "x = 1", "", "# %% [markdown]", "# not", "#%%", "y" })
  local cells = jupyter.cells(buf)
  eq(#cells, 4)
  eq({ cells[1].first, cells[1].source }, { 0, "import os" })
  eq({ cells[2].first, cells[2].bottom, cells[2].source }, { 2, 3, "x = 1" })
  eq(cells[3].code, false)
  eq({ cells[4].first, cells[4].source }, { 7, "y" })
  eq(#jupyter.cells(buffer({ "" })), 0)
end)

-- Girdiyi dosyaya yazan sahte köprü: iletiler elle enjekte edilir.
local function fake()
  local path = root .. "/sahte python"
  local log = root .. "/istekler"
  vim.fn.writefile({ "#!/bin/sh", "exec cat > '" .. log:gsub("'", "'\\''") .. "'" }, path)
  vim.fn.setfperm(path, "rwxr-xr-x")
  jupyter.setup({ python = path, max_lines = 6 })
  return log
end

local CELLS = { "# %% a", "print(1)", "# %% b", "print(2)", "# %% c", "print(3)" }

test("çıktı eşlemesi: eski ileti, taşınan ve silinen hücre", function()
  fake()
  local buf = buffer(CELLS)
  vim.api.nvim_win_set_cursor(0, { 2, 0 })
  vim.cmd("Nvgui jupyter run")
  local session = jupyter.get(buf)
  local old = session.seq
  vim.cmd("Nvgui jupyter run")
  local new = session.seq
  jupyter._on_event(session, { ev = "stream", id = old, name = "stdout", text = "ESKİ\n" })
  jupyter._on_event(session, { ev = "stream", id = new, name = "stdout", text = "yeni-a\n" })
  jupyter._on_event(session, { ev = "done", id = new, status = "ok", count = 2 })
  vim.wait(100)
  eq(outputs(buf), { [2] = "── Çıktı [2]\nyeni-a" })

  vim.api.nvim_win_set_cursor(0, { 3, 0 })
  vim.cmd("Nvgui jupyter run")
  jupyter._on_event(session, { ev = "stream", id = session.seq, name = "stdout", text = "çıktı-b\n" })
  vim.wait(100)

  -- a hücresi en sona: dd + p.
  vim.cmd("1,2delete")
  vim.cmd("$put")
  jupyter.reposition(buf)
  local out = outputs(buf)
  ok(out[6] and out[6]:find("yeni-a", 1, true), vim.inspect(out))
  ok(out[2] and out[2]:find("çıktı-b", 1, true), vim.inspect(out))
  -- :move
  vim.cmd("1,2move $")
  jupyter.reposition(buf)
  out = outputs(buf)
  ok(out[4]:find("yeni-a", 1, true) and out[6]:find("çıktı-b", 1, true), vim.inspect(out))
  -- Hücre düzenlenince çıktı onda kalır.
  vim.api.nvim_buf_set_lines(buf, 3, 4, false, { "print(11)" })
  jupyter.reposition(buf)
  ok(outputs(buf)[4]:find("yeni-a", 1, true), vim.inspect(outputs(buf)))
  -- Silinen hücrenin çıktısı görünmez, geri alınınca döner.
  vim.cmd("let &undolevels = &undolevels")
  vim.cmd("5,6delete")
  jupyter.reposition(buf)
  eq(vim.tbl_count(outputs(buf)), 1)
  vim.cmd("undo")
  jupyter.reposition(buf)
  eq(vim.tbl_count(outputs(buf)), 2)
end)

test("uzun çıktı kısalır, output tümünü açar; restart sonrası ileti yok sayılır", function()
  local log = fake()
  local buf = buffer(CELLS)
  vim.cmd("Nvgui jupyter run_all")
  local session = jupyter.get(buf)
  local text = {}
  for i = 1, 50 do
    text[i] = "satır " .. i
  end
  jupyter._on_event(session, { ev = "stream", id = 1, name = "stdout", text = table.concat(text, "\n") })
  vim.wait(100)
  local shown = outputs(buf)[2]
  ok(shown:find("44 satır daha", 1, true) and shown:find("satır 50", 1, true), shown)
  ok(not shown:find("satır 20", 1, true), shown)
  vim.api.nvim_win_set_cursor(0, { 2, 0 })
  vim.cmd("Nvgui jupyter output")
  eq(vim.api.nvim_buf_line_count(0), 50)
  vim.cmd("close")
  vim.cmd("Nvgui jupyter restart")
  jupyter._on_event(session, { ev = "stream", id = 2, name = "stdout", text = "GEÇ\n" })
  vim.wait(100)
  ok(not outputs(buf)[4]:find("GEÇ", 1, true))
  ok(outputs(buf)[4]:find("iptal", 1, true), outputs(buf)[4])
  wait(function()
    local f = io.open(log)
    local all = f and f:read("*a") or ""
    return select(2, all:gsub('"execute"', "")) == 3 and all:find('"restart"', 1, true) ~= nil
  end, 3000)
  vim.cmd("Nvgui jupyter stop")
end)

test("eksik bağımlılık ve eksik Python açık ileti verir", function()
  jupyter.setup({ python = "/yok/python" })
  buffer(CELLS)
  vim.cmd("Nvgui jupyter run")
  ok(notices[1] and notices[1]:find("Python bulunamadı", 1, true), vim.inspect(notices))
  local bare = root .. "/çıplak"
  vim.system({ "python3", "-m", "venv", "--without-pip", bare }):wait(30000)
  jupyter.setup({ python = bare .. "/bin/python" })
  notices = {}
  vim.cmd("Nvgui jupyter run")
  wait(function()
    return #notices > 0
  end, 10000)
  ok(notices[1]:find("-m pip install jupyter_client ipykernel", 1, true), notices[1])
  eq(#notices, 1, vim.inspect(notices))
end)

local NOTEBOOK = [==[{
 "cells": [
  {
   "cell_type": "markdown",
   "id": "aaaa1111",
   "metadata": {"tags": ["x"]},
   "attachments": {"r.png": {"image/png": "AAAA"}},
   "source": ["# Başlık\n", "\n", "%% değil\n", "![r](attachment:r.png)"]
  },
  {
   "cell_type": "code",
   "id": "bbbb2222",
   "execution_count": 7,
   "metadata": {},
   "outputs": [{"name": "stdout", "output_type": "stream", "text": ["1\n"]}],
   "source": ["x = 1.0\n", "# %% işaretçi değil\n", "print(x)\n"],
   "ek_alan": {"bos": {}, "liste": [], "yok": null, "kesir": 1.0}
  },
  {
   "cell_type": "raw",
   "id": "cccc3333",
   "metadata": {},
   "source": "ham"
  }
 ],
 "metadata": {"kernelspec": {"name": "python3", "display_name": "Python 3"}, "ozel": 123456789012345678},
 "nbformat": 4,
 "nbformat_minor": 5,
 "ust_ek": true
}
]==]

local function write_file(path, text)
  local f = assert(io.open(path, "w"))
  f:write(text)
  f:close()
end

local function read_file(path)
  local f = assert(io.open(path))
  local text = f:read("*a")
  f:close()
  return text
end

--- JSON'u Python ile karşılaştırılabilir kanonik biçime getirir.
local function canon(path)
  return vim.system({
    "python3",
    "-c",
    "import json,sys\nprint(json.dumps(json.load(open(sys.argv[1])),sort_keys=True))",
    path,
  }, { text = true }):wait(10000).stdout
end

test(".ipynb gidiş dönüş: değişmeden kaydetmek hiçbir alanı bozmaz", function()
  jupyter.setup({ python = "python3" })
  local path = root .. "/-defter 'ü' `id`.ipynb"
  write_file(path, NOTEBOOK)
  local before = canon(path)
  vim.cmd("edit " .. vim.fn.fnameescape(path))
  eq(vim.bo.filetype, "python")
  local lines = vim.api.nvim_buf_get_lines(0, 0, -1, false)
  eq(lines[1], "# %% [markdown]")
  eq(lines[2], "# # Başlık")
  eq(#jupyter.cells(0), 3, table.concat(lines, "\n"))
  ok(not vim.bo.modified)
  vim.cmd("write")
  eq(canon(path), before)
  ok(read_file(path):find("123456789012345678", 1, true))
  if has_kernel then
    -- Şemada olmayan sınama alanları atılınca defter geçerli olmalı.
    local check = "import nbformat,json,sys\nn=json.load(open(sys.argv[1]));n.pop('ust_ek')\n"
      .. "[c.pop('ek_alan', None) for c in n['cells']]\nnbformat.validate(nbformat.from_dict(n))"
    local result = vim.system({ kernel_python, "-c", check, path }, { text = true }):wait(20000)
    eq(result.code, 0, result.stderr)
  end
end)

test(".ipynb: düzenleme, taşıma ve yeni hücre üst veri ile çıktıyı korur", function()
  jupyter.setup({ python = "python3" })
  local path = root .. "/d.ipynb"
  write_file(path, NOTEBOOK)
  vim.cmd("edit " .. vim.fn.fnameescape(path))
  local buf = vim.api.nvim_get_current_buf()
  vim.cmd([[silent %s/^print(x)$/print(x + 1)/]])
  -- raw hücre en başa.
  vim.cmd("$-1,$move 0")
  vim.cmd("$put ='# %% yeni hücre'")
  vim.cmd("$put ='z = 3'")
  vim.cmd("write")
  local nb = vim.json.decode(read_file(path))
  eq(vim.tbl_map(function(c)
    return c.cell_type
  end, nb.cells), { "raw", "markdown", "code", "code" })
  eq(nb.cells[1].id, "cccc3333")
  eq(nb.cells[2].attachments["r.png"]["image/png"], "AAAA")
  eq(nb.cells[3].id, "bbbb2222")
  eq(nb.cells[3].execution_count, 7)
  eq(nb.cells[3].outputs[1].text, { "1\n" })
  eq(table.concat(nb.cells[3].source), "x = 1.0\n# %% işaretçi değil\nprint(x + 1)\n")
  eq(nb.cells[4].metadata.title, "yeni hücre")
  ok(#nb.cells[4].id == 8 and nb.cells[4].outputs ~= nil)
  eq(nb.ust_ek, true)
  -- İkinci kayıt da çalışır (diskteki son hal izlenir).
  vim.api.nvim_buf_set_lines(buf, -1, -1, false, { "w = 4" })
  vim.cmd("write")
  ok(not vim.bo.modified, vim.inspect(notices))
end)

test(".ipynb: bozuk ya da dışarıda değişen dosyanın üstüne yazılmaz", function()
  jupyter.setup({ python = "python3" })
  local path = root .. "/bozuk.ipynb"
  write_file(path, "{ bozuk\n")
  vim.cmd("edit " .. vim.fn.fnameescape(path))
  ok(not vim.bo.modifiable and vim.bo.readonly)
  eq(vim.api.nvim_get_current_line(), "{ bozuk")
  pcall(vim.cmd, "write!")
  eq(read_file(path), "{ bozuk\n")

  path = root .. "/dış.ipynb"
  write_file(path, NOTEBOOK)
  vim.cmd("edit " .. vim.fn.fnameescape(path))
  local changed = NOTEBOOK:gsub('"ust_ek": true', '"ust_ek": false')
  write_file(path, changed)
  vim.api.nvim_buf_set_lines(0, -1, -1, false, { "a = 1" })
  vim.cmd("silent! write")
  eq(read_file(path), changed)
  ok(vim.bo.modified)
  vim.cmd("silent write!")
  ok(read_file(path):find("a = 1", 1, true))
  -- Sonradan bozulan dosyaya zorla bile yazılmaz.
  write_file(path, "{")
  vim.api.nvim_buf_set_lines(0, -1, -1, false, { "b = 2" })
  vim.cmd("silent! write!")
  eq(read_file(path), "{")

  path = root .. "/yeni.ipynb"
  vim.cmd("edit! " .. vim.fn.fnameescape(path))
  vim.api.nvim_buf_set_lines(0, 0, -1, false, { "# %%", "print(1)" })
  vim.cmd("silent write")
  eq(vim.json.decode(read_file(path)).cells[1].source, { "print(1)" })
end)


local function run(buf, line, timeout)
  vim.api.nvim_win_set_cursor(0, { line, 0 })
  vim.cmd("Nvgui jupyter run")
  local session = jupyter.get(buf)
  wait(function()
    return next(session.byreq) == nil
  end, timeout or 60000)
  vim.wait(120)
  return session
end

local OUTPUTS = [==[{
 "cells": [
  {"cell_type": "code", "execution_count": 3, "id": "aaaa", "metadata": {},
   "outputs": [{"name": "stdout", "output_type": "stream", "text": ["eski akış\n"]},
    {"data": {"image/png": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "text/plain": ["<Figure>"]}, "metadata": {}, "output_type": "display_data"}],
   "source": ["print('bir')"]},
  {"cell_type": "code", "execution_count": 4, "id": "bbbb", "metadata": {},
   "outputs": [{"data": {"text/plain": ["'korunacak'"]}, "execution_count": 4, "metadata": {}, "output_type": "execute_result"}],
   "source": ["'iki'"]}
 ],
 "metadata": {},
 "nbformat": 4,
 "nbformat_minor": 5
}
]==]

test(".ipynb: dosyadaki çıktılar gösterilir, resim istenince açılır, aç→yaz aynı", function()
  jupyter.setup({ python = "python3", max_lines = 20 })
  local path = root .. "/eski.ipynb"
  write_file(path, OUTPUTS)
  local before = canon(path)
  vim.cmd("edit " .. vim.fn.fnameescape(path))
  local buf = vim.api.nvim_get_current_buf()
  local out = outputs(buf)
  ok(out[2] and out[2]:find("Çıktı [3]", 1, true) and out[2]:find("eski akış", 1, true), vim.inspect(out))
  ok(out[2]:find("[resim]", 1, true), out[2])
  ok(out[4]:find("'korunacak'", 1, true), vim.inspect(out))
  ok(not vim.bo.modified)
  vim.cmd("silent write")
  eq(canon(path), before)
  vim.api.nvim_win_set_cursor(0, { 2, 0 })
  vim.cmd("Nvgui jupyter output")
  local image = table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), "\n"):match("%[resim: (.-)%]")
  ok(image and vim.fn.getfsize(image) > 60, "resim dosyası yok")
  vim.cmd("close")
  -- Yeniden okuma kayıtları çoğaltmaz.
  vim.cmd("edit!")
  eq(vim.tbl_count(outputs(vim.api.nvim_get_current_buf())), 2)
end)

test("jup 1: iptal/ölen/çalışan hücrenin kısmi çıktısı kayıtlı çıktıyı ezmez", function()
  jupyter.setup({ python = "python3", max_lines = 6 })
  local path = root .. "/kismi.ipynb"
  write_file(path, OUTPUTS)
  vim.cmd("edit " .. vim.fn.fnameescape(path))
  local buf = vim.api.nvim_get_current_buf()
  local session = jupyter.get(buf)
  ok(session, "kayıtlı çıktı oturum açmalı")

  fake()
  vim.api.nvim_win_set_cursor(0, { 2, 0 })
  vim.cmd("Nvgui jupyter run")
  local id1 = session.seq
  local rec1 = session.byreq[id1]
  jupyter.setup({ python = "python3" })

  -- 1. hücre: stream geldi ama hâlâ running.
  jupyter._on_event(session, { ev = "stream", id = id1, name = "stdout", text = "kısmi-running\n" })
  ok(#rec1.nb > 0)
  vim.cmd("silent write")
  local nb = vim.json.decode(read_file(path))
  eq(nb.cells[1].execution_count, 3)
  eq(nb.cells[1].outputs[1].text, { "eski akış\n" })
  eq(#nb.cells[1].outputs, 2)
  eq(nb.cells[2].execution_count, 4)

  -- 1. hücre: fatal -> aborted.
  jupyter._on_event(session, { ev = "fatal", message = "koptu" })
  eq(rec1.state, "aborted")
  vim.cmd("silent write")
  nb = vim.json.decode(read_file(path))
  eq(nb.cells[1].execution_count, 3)
  eq(nb.cells[1].outputs[1].text, { "eski akış\n" })
  eq(#nb.cells[1].outputs, 2)

  -- 2. hücre: stream geldi sonra çekirdek öldü (dead).
  vim.api.nvim_win_set_cursor(0, { 4, 0 })
  vim.cmd("Nvgui jupyter run")
  local id2 = session.seq
  local rec2 = session.byreq[id2]
  jupyter._on_event(session, { ev = "stream", id = id2, name = "stdout", text = "kısmi-dead\n" })
  ok(#rec2.nb > 0)
  jupyter._on_event(session, { ev = "dead" })
  eq(rec2.state, "dead")
  vim.cmd("silent write")
  nb = vim.json.decode(read_file(path))
  eq(nb.cells[2].execution_count, 4)
  eq(nb.cells[2].outputs[1].data["text/plain"], { "'korunacak'" })
end)

test("jup 2: hücre başlığı türü ipynb.py ile uyumlu sınıflandırılır", function()
  local buf = buffer({
    "# %% deneme [raw]",
    "a = 1",
    "# %% [MARKDOWN]",
    "b = 2",
    "# %% [code] [markdown] notlar",
    "c = 3",
    "# %% [markdown] başlık",
    "# metin",
    "# %% [md]",
    "# kısa",
    "# %% [raw]",
    "# ham",
  })
  local cells = jupyter.cells(buf)
  eq(#cells, 6)
  eq(vim.tbl_map(function(cell)
    return cell.code
  end, cells), { true, true, true, false, false, false })
end)

test("jup 5b: E11 ve _on_event hatası aynı parçadaki done olayını düşürmez", function()
  local orig_jobstart = vim.fn.jobstart
  local orig_on_event = jupyter._on_event
  local orig_cmd = vim.cmd
  local sync = require("nvgui.sync")
  local image = require("nvgui.image")
  local orig_attached = sync.is_attached
  local orig_available = image.available
  local on_stdout
  local good, err = pcall(function()
    vim.fn.jobstart = function(cmd, opts)
      on_stdout = opts.on_stdout
      return orig_jobstart(cmd, opts)
    end
    fake()
    local buf = buffer(CELLS)
    vim.api.nvim_win_set_cursor(0, { 2, 0 })
    vim.cmd("Nvgui jupyter run")
    local session = jupyter.get(buf)
    local rec1 = session.byreq[session.seq]
    ok(on_stdout, "on_stdout yakalanamadı")

    -- 1) botright vsplit E11 verirse show_plot false döner, aynı parçadaki done işlenir.
    sync.is_attached = function()
      return true
    end
    image.available = function()
      return true
    end
    vim.cmd = function(cmd, ...)
      if cmd == "botright vsplit" then
        error("Vim:E11: Invalid in command-line window")
      end
      return orig_cmd(cmd, ...)
    end
    on_stdout(session.job, {
      vim.json.encode({ ev = "figure", id = session.seq, path = root .. "/yok.png", fid = "f1" }),
      vim.json.encode({ ev = "done", id = session.seq, status = "ok", count = 5 }),
      "",
    })
    vim.cmd = orig_cmd
    sync.is_attached = orig_attached
    image.available = orig_available
    eq(next(session.byreq), nil, "E11 sonrası done işlenmeli")
    eq(rec1.state, "ok")
    eq(rec1.count, 5)
    ok(rec1.chunks[1] and rec1.chunks[1].text:find("[grafik: ", 1, true), vim.inspect(rec1.chunks))

    -- 2) _on_event beklenmedik hata fırlatsa bile aynı parçadaki done işlenir.
    vim.api.nvim_win_set_cursor(0, { 4, 0 })
    vim.cmd("Nvgui jupyter run")
    local id2 = session.seq
    local rec2 = session.byreq[id2]
    local boom = true
    jupyter._on_event = function(s, msg)
      if boom then
        boom = false
        error("yapay olay hatası")
      end
      return orig_on_event(s, msg)
    end
    on_stdout(session.job, {
      vim.json.encode({ ev = "stream", id = id2, name = "stdout", text = "dusen\n" }),
      vim.json.encode({ ev = "done", id = id2, status = "ok", count = 9 }),
      "",
    })
    jupyter._on_event = orig_on_event
    eq(next(session.byreq), nil, "olay hatası sonrası done işlenmeli")
    eq(rec2.state, "ok")
    eq(rec2.count, 9)
    ok(table.concat(notices, "\n"):find("yapay olay hatası", 1, true) ~= nil, vim.inspect(notices))
  end)
  vim.fn.jobstart = orig_jobstart
  jupyter._on_event = orig_on_event
  vim.cmd = orig_cmd
  sync.is_attached = orig_attached
  image.available = orig_available
  if not good then
    error(err)
  end
end)

test("jup 6: yerinde düzenlenen hücrenin çıktısı aynı kodlu başka hücreye sıçramaz", function()
  fake()
  local buf = buffer({
    "# %% a",
    "print(1)",
    "# %% b",
    "print(1)",
  })
  vim.api.nvim_win_set_cursor(0, { 2, 0 })
  vim.cmd("Nvgui jupyter run")
  local session = jupyter.get(buf)
  jupyter._on_event(session, { ev = "stream", id = session.seq, name = "stdout", text = "cikti-1\n" })
  jupyter._on_event(session, { ev = "done", id = session.seq, status = "ok", count = 1 })
  wait(function()
    return outputs(buf)[2] and outputs(buf)[2]:find("cikti-1", 1, true)
  end, 2000)
  eq(outputs(buf)[4], nil)

  -- 1. hücre yerinde düzenlenince çıktı 2. hücreye (aynı eski kod) sıçramamalı.
  vim.api.nvim_buf_set_lines(buf, 1, 2, false, { "print(2)" })
  jupyter.reposition(buf)
  local out = outputs(buf)
  ok(out[2] and out[2]:find("cikti-1", 1, true), vim.inspect(out))
  eq(out[4], nil, vim.inspect(out))

  -- Boşaltılan hücrede çıktı takılı kalmamalı.
  vim.api.nvim_buf_set_lines(buf, 1, 2, false, {})
  jupyter.reposition(buf)
  eq(outputs(buf), {})
end)

test("jup 7: .ipynb içindeki # \\%% kaçışı M.cells'te açılır, düz .py'de korunur", function()
  jupyter.setup({ python = "python3" })
  local path = root .. "/kacis.ipynb"
  local nb = [==[{
 "cells": [
  {
   "cell_type": "code",
   "execution_count": null,
   "id": "eeee5555",
   "metadata": {},
   "outputs": [],
   "source": ["# %% bolum\n", "# \\%% bolum\n", "x = 1"]
  }
 ],
 "metadata": {},
 "nbformat": 4,
 "nbformat_minor": 5
}]==]
  write_file(path, nb)
  vim.cmd("edit " .. vim.fn.fnameescape(path))
  local buf = vim.api.nvim_get_current_buf()
  local lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
  eq(lines, { "# %%", "# \\%% bolum", "# \\\\%% bolum", "x = 1" })
  local cells = jupyter.cells(buf)
  eq(#cells, 1)
  eq(cells[1].source, "# %% bolum\n# \\%% bolum\nx = 1")

  -- Düz .py buffer'ında dokunulmamalı.
  local py = buffer({ "# %%", "# \\%% bolum", "# \\\\%% bolum" })
  eq(jupyter.cells(py)[1].source, "# \\%% bolum\n# \\\\%% bolum")
end)

test("jup 8: BufDelete/BufWipeout grafiği ertelenerek kapatır, E937 vermez ve autocmd birikmez", function()
  fake()
  local path = root .. "/oturum.py"
  write_file(path, table.concat(CELLS, "\n") .. "\n")
  vim.cmd("edit " .. vim.fn.fnameescape(path))
  local buf = vim.api.nvim_get_current_buf()
  vim.cmd("Nvgui jupyter run")
  local session = jupyter.get(buf)
  ok(session, "oturum açılmalı")
  eq(#vim.api.nvim_get_autocmds({ group = "nvgui_jupyter", buffer = buf }), 5)

  local plot_buf = vim.api.nvim_create_buf(false, true)
  local closed = 0
  local close_ok, close_err
  session.plot = {
    win = vim.api.nvim_get_current_win(),
    handle = {
      buf = plot_buf,
      close = function()
        closed = closed + 1
        close_ok, close_err = pcall(vim.api.nvim_buf_delete, plot_buf, { force = true })
      end,
    },
  }

  vim.v.errmsg = ""
  vim.cmd("bdelete! " .. buf)
  eq(jupyter.get(buf), nil)
  eq(#vim.api.nvim_get_autocmds({ group = "nvgui_jupyter", buffer = buf }), 0)
  eq(closed, 0, "handle:close ertelenmeli")
  wait(function()
    return closed == 1
  end, 2000)
  ok(close_ok, tostring(close_err))
  ok(not vim.api.nvim_buf_is_valid(plot_buf))
  ok(not vim.v.errmsg:find("E937", 1, true), vim.v.errmsg)

  -- Aynı buffer yeniden açılıp oturum kurulunca autocmd sayısı birikmemeli.
  vim.cmd("edit " .. vim.fn.fnameescape(path))
  eq(vim.api.nvim_get_current_buf(), buf)
  vim.cmd("Nvgui jupyter run")
  session = jupyter.get(buf)
  eq(#vim.api.nvim_get_autocmds({ group = "nvgui_jupyter", buffer = buf }), 5)

  -- BufWipeout sırasında da E937 oluşmamalı.
  local plot_buf2 = vim.api.nvim_create_buf(false, true)
  local wiped_closed = 0
  local wiped_ok, wiped_err
  session.plot = {
    win = vim.api.nvim_get_current_win(),
    handle = {
      buf = plot_buf2,
      close = function()
        wiped_closed = wiped_closed + 1
        wiped_ok, wiped_err = pcall(vim.api.nvim_buf_delete, plot_buf2, { force = true })
      end,
    },
  }
  vim.v.errmsg = ""
  vim.cmd("bwipeout! " .. buf)
  eq(jupyter.get(buf), nil)
  eq(wiped_closed, 0, "BufWipeout içinde handle:close ertelenmeli")
  wait(function()
    return wiped_closed == 1
  end, 2000)
  ok(wiped_ok, tostring(wiped_err))
  ok(not vim.api.nvim_buf_is_valid(plot_buf2))
  ok(not vim.v.errmsg:find("E937", 1, true), vim.v.errmsg)
end)

test(".ipynb gerçek çekirdek: çalıştırılan hücrenin çıktısı nbformat olarak yazılır", function()
  jupyter.setup({ python = kernel_python })
  local path = root .. "/calis.ipynb"
  write_file(path, OUTPUTS)
  vim.cmd("edit " .. vim.fn.fnameescape(path))
  local buf = vim.api.nvim_get_current_buf()
  -- İlk hücre değiştirilip çalıştırılır; ikincisi değiştirilir ama çalıştırılmaz.
  vim.api.nvim_buf_set_lines(buf, 1, 2, false, {
    "import sys, matplotlib.pyplot as plt",
    "from IPython.display import HTML, SVG, display",
    "print('a'); print('b'); print('hata akışı', file=sys.stderr)",
    "display(HTML('<b>x</b>'))",
    "display(SVG('<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"2\" height=\"2\"/>'))",
    "plt.plot([1, 2]); plt.show()",
    "41 + 1",
  })
  vim.api.nvim_buf_set_lines(buf, -2, -1, false, { "'iki değişti'", "# %%", "1/0" })
  vim.cmd("silent write")
  run(buf, 2)
  local session = jupyter.get(buf)
  vim.api.nvim_win_set_cursor(0, { vim.api.nvim_buf_line_count(buf), 0 })
  run(buf, vim.api.nvim_buf_line_count(buf))
  eq(next(session.byreq), nil)
  ok(vim.bo.modified, "yeni çıktı kaydedilmeyi beklemeli")
  vim.cmd("silent write")
  ok(not vim.bo.modified, vim.inspect(notices))
  local nb = vim.json.decode(read_file(path))
  local first = nb.cells[1]
  eq(first.execution_count, 1)
  local kinds = {}
  for _, o in ipairs(first.outputs) do
    local mimes = o.data and vim.tbl_keys(o.data) or {}
    table.sort(mimes)
    kinds[#kinds + 1] = o.output_type .. " " .. (o.name or table.concat(mimes, ","))
  end
  eq(kinds, {
    "stream stdout",
    "stream stderr",
    "display_data text/html,text/plain",
    "display_data image/svg+xml,text/plain",
    "display_data image/png,text/plain",
    "execute_result text/plain",
  })
  eq(table.concat(first.outputs[1].text), "a\nb\n")
  eq(first.outputs[6].execution_count, 1)
  eq(nb.cells[2].execution_count, 4)
  eq(nb.cells[2].outputs[1].data["text/plain"], { "'korunacak'" })
  eq({ nb.cells[3].outputs[1].output_type, nb.cells[3].outputs[1].ename }, { "error", "ZeroDivisionError" })
  eq(nb.cells[3].execution_count, 2)
  local check = "import nbformat,sys\nnbformat.validate(nbformat.read(sys.argv[1], 4))"
  local result = vim.system({ kernel_python, "-W", "error::UserWarning", "-c", check, path }, { text = true }):wait(20000)
  eq(result.code, 0, result.stderr)
  -- Kaydedilen dosya yeniden açılınca çıktılar görünür.
  vim.cmd("Nvgui jupyter stop")
  vim.cmd("edit!")
  ok(outputs(vim.api.nvim_get_current_buf())[8]:find("42", 1, true), vim.inspect(outputs(0)))
end, true)

test("gerçek çekirdek: çıktı, hata, pandas, matplotlib, pan/zoom, interrupt, restart", function()
  jupyter.setup({ python = kernel_python, max_lines = 40 })
  local buf = buffer({
    "# %%",
    "import os; kimlik = 41; print('pid', os.getpid())",
    "# %%",
    "1/0",
    "# %%",
    "import pandas as pd",
    "pd.DataFrame({'ad': ['elma', 'armut'], 'adet': [3, 10]})",
    "# %%",
    "import numpy as np, matplotlib.pyplot as plt",
    "x = np.linspace(0, 100, 20000)",
    "plt.plot(x, np.sin(x * 3))",
    "plt.show()",
    "# %%",
    "while True: pass",
    "# %%",
    "print(kimlik + 1)",
  })
  local session = run(buf, 2)
  local pid = tonumber(outputs(buf)[2]:match("pid (%d+)"))
  ok(pid, outputs(buf)[2])
  run(buf, 4)
  ok(outputs(buf)[4]:find("ZeroDivisionError", 1, true) and not outputs(buf)[4]:find("\27", 1, true), outputs(buf)[4])
  run(buf, 6)
  ok(outputs(buf)[7]:find("armut", 1, true) and outputs(buf)[7]:find("adet", 1, true), outputs(buf)[7])
  run(buf, 9)
  local shown = outputs(buf)[12]
  local path = shown:match("%[grafik: (.-)%]")
  ok(path and vim.fn.getfsize(path) > 1000, shown)

  -- Pan/zoom: eksen sınırları değişir ve veri yeniden çizilir.
  local function view(dx, dy, factor)
    session.limits = nil
    ok(jupyter.view(buf, dx, dy, factor))
    wait(function()
      return session.limits ~= nil and not session.view.busy
    end)
    return session.limits[1]
  end
  local whole = view(0, 0, 1)
  local zoomed = view(0, 0, 10)
  local width = whole.xlim[2] - whole.xlim[1]
  ok(math.abs((zoomed.xlim[2] - zoomed.xlim[1]) - width / 10) < 1e-6, vim.inspect({ whole, zoomed }))
  local panned = view(0.5, 0, 1)
  ok(math.abs(panned.xlim[1] - zoomed.xlim[1] - width / 20) < 1e-6, vim.inspect(panned))
  local back = view(nil)
  ok(math.abs(back.xlim[1] - whole.xlim[1]) < 1e-6, vim.inspect(back))

  -- Sonsuz döngü kesilir, durum korunur.
  vim.api.nvim_win_set_cursor(0, { 14, 0 })
  vim.cmd("Nvgui jupyter run")
  vim.wait(700)
  ok(next(session.byreq) ~= nil, "döngü sürmeli")
  vim.cmd("Nvgui jupyter interrupt")
  wait(function()
    return next(session.byreq) == nil
  end)
  vim.wait(120)
  ok(outputs(buf)[14]:find("KeyboardInterrupt", 1, true), outputs(buf)[14])
  run(buf, 16)
  ok(outputs(buf)[16]:find("42", 1, true), outputs(buf)[16])

  -- Restart durumu temizler.
  vim.cmd("Nvgui jupyter restart")
  session.ready = false
  wait(function()
    return session.ready
  end, 60000)
  run(buf, 16)
  ok(outputs(buf)[16]:find("NameError", 1, true), outputs(buf)[16])

  -- Hata sonrası kuyruktaki hücreler iptal olur, "çalışıyor" kalmaz.
  vim.cmd("Nvgui jupyter run_all")
  vim.wait(2000)
  vim.cmd("Nvgui jupyter interrupt")
  wait(function()
    return next(session.byreq) == nil
  end, 20000, "run_all sonrası bekleyen istek kaldı")
  vim.wait(120)
  ok(outputs(buf)[4]:find("ZeroDivisionError", 1, true), outputs(buf)[4])
  ok(outputs(buf)[16]:find("iptal", 1, true), outputs(buf)[16])
  run(buf, 2)

  -- stop çekirdeği öldürür.
  run(buf, 2)
  pid = tonumber(outputs(buf)[2]:match("pid (%d+)"))
  vim.cmd("Nvgui jupyter stop")
  wait(function()
    return vim.uv.kill(pid, 0) ~= 0
  end, 10000, "stop sonrası çekirdek yaşıyor")
end, true)

test("gerçek çekirdek: Neovim öldürülünce çekirdek de ölür", function()
  local marker = root .. "/pid"
  local script = root .. "/çocuk.lua"
  vim.fn.writefile({
    "local j = require('nvgui.jupyter')",
    "j.setup({ python = vim.env.KERNEL_PY })",
    "vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'import os, time', \"open(os.environ['MARK'], 'w').write(str(os.getpid()))\", 'time.sleep(120)' })",
    "vim.cmd('Nvgui jupyter run')",
    "vim.wait(60000)",
  }, script)
  local child = vim.system(
    { vim.v.progpath, "--clean", "-n", "--headless", "-u", "NONE", "--cmd", "set rtp+=" .. here, "-c", "runtime plugin/nvgui.lua", "-c", "luafile " .. vim.fn.fnameescape(script) },
    { env = { KERNEL_PY = kernel_python, MARK = marker } }
  )
  wait(function()
    return vim.fn.getfsize(marker) > 0
  end, 40000)
  local pid = tonumber(vim.fn.readfile(marker)[1])
  eq(vim.uv.kill(pid, 0), 0)
  child:kill("sigkill")
  wait(function()
    return vim.uv.kill(pid, 0) ~= 0
  end, 15000, "çekirdek sahipsiz kaldı")
end, true)

local failed, skipped = 0, 0
for _, t in ipairs(tests) do
  if t.needs_kernel and not has_kernel then
    skipped = skipped + 1
    print("ATLANDI (ipykernel/matplotlib/pandas yok; NVGUI_JUPYTER_PYTHON ile verin): " .. t.name)
  else
    reset()
    local good, err = pcall(t.fn)
    if good then
      print("OK: " .. t.name)
    else
      failed = failed + 1
      print("HATA: " .. t.name .. ": " .. tostring(err))
    end
  end
end
reset()
vim.fn.delete(root, "rf")
if failed > 0 then
  os.exit(1)
end
