-- canvas({ script = }), request() ve hata kancası.
local nvgui = require("nvgui")

local sent = {}
vim.rpcnotify = function(_, _, kind, payload)
  sent[#sent + 1] = { kind = kind, payload = vim.deepcopy(payload) }
  return 1
end
nvgui._attach(5, {})

local function check(cond, msg)
  if not cond then
    error(msg or "koşul sağlanmadı", 2)
  end
end

local function fails(fn, text)
  local ok, err = pcall(fn)
  check(not ok and tostring(err):find(text, 1, true), "beklenen hata: " .. text .. ", gelen: " .. tostring(err))
end

local function wait(pred, msg)
  check(vim.wait(1000, pred, 5), msg)
end

local function last(kind)
  for i = #sent, 1, -1 do
    if sent[i].kind == kind then
      return sent[i].payload
    end
  end
end

local dir = vim.fn.tempname()
vim.fn.mkdir(dir, "p")
local failures = 0
local function test(name, fn)
  local ok, err = pcall(fn)
  if ok then
    print("PASS: " .. name)
  else
    failures = failures + 1
    print("FAIL: " .. name .. "\n  " .. tostring(err))
  end
end

test("script: tuhaf dosya adları argv öğesi olarak gider, SDK PYTHONPATH'te", function()
  for _, name in ipairs({ "boş luk.py", "tırnak'\".py", "`id`.py", "-baş.py", "$HOME.py" }) do
    local path = dir .. "/" .. name
    vim.fn.writefile({ "" }, path)
    local canvas = nvgui.canvas({ script = path, args = { "--a b" }, placement = "current" })
    local argv = last("create_canvas").argv
    check(argv[1] == "env" and argv[2]:find("^PYTHONPATH=") and argv[3] == "python3", vim.inspect(argv))
    check(argv[4] == path and argv[5] == "--a b", "yol değişti: " .. vim.inspect(argv))
    local sdk = argv[2]:match("^PYTHONPATH=([^:]+)")
    check(vim.fn.filereadable(sdk .. "/nvgui_canvas/__init__.py") == 1, "SDK bulunamadı: " .. sdk)
    check(canvas.name == name, canvas.name)
    canvas:close()
  end
  -- Göreli ve `-` ile başlayan yol mutlak yola çevrilir.
  local old = vim.fn.getcwd()
  vim.cmd.cd(dir)
  local canvas = nvgui.canvas({ script = "-baş.py" })
  check(last("create_canvas").argv[4] == vim.fn.fnamemodify(dir .. "/-baş.py", ":p"))
  canvas:close()
  vim.cmd.cd(old)
end)

test("script: geçersiz seçenekler", function()
  local path = dir .. "/a.py"
  vim.fn.writefile({ "" }, path)
  fails(function()
    nvgui.canvas({ script = dir .. "/yok.py" })
  end, "okunamıyor")
  fails(function()
    nvgui.canvas({ script = path, argv = { "x" } })
  end, "birlikte")
  fails(function()
    nvgui.canvas({ script = path, python = "yok-böyle-python" })
  end, "Python bulunamadı")
  fails(function()
    nvgui.canvas({ script = path, on_error = 1 })
  end, "on_error")
  fails(function()
    nvgui.canvas({ script = "" })
  end, "script")
end)

local function new_canvas()
  return nvgui.canvas({ argv = { "üretici" }, placement = "current" })
end

test("request: yanıt tam bir kez, message dinleyicisine düşmez", function()
  local canvas = new_canvas()
  local messages, replies = {}, {}
  canvas:on("message", function(d)
    messages[#messages + 1] = d
  end)
  canvas:request("soru\0ikili", function(err, data)
    replies[#replies + 1] = { err, data }
  end)
  local payload = last("canvas_message").data
  local id, body = payload:match("nvgui%-req:(%d+)\n(.*)$")
  check(payload:byte(1) == 0 and body == "soru\0ikili", vim.inspect(payload))
  nvgui._on_message(canvas.buf, "\0nvgui-res:" .. id .. "\ncevap\nsatır")
  nvgui._on_message(canvas.buf, "\0nvgui-res:" .. id .. "\nyinelenen")
  nvgui._on_message(canvas.buf, "düz")
  wait(function()
    return #replies == 1
  end, "yanıt gelmedi")
  vim.wait(30)
  check(#replies == 1 and replies[1][1] == nil and replies[1][2] == "cevap\nsatır", vim.inspect(replies))
  check(#messages == 1 and messages[1] == "düz", vim.inspect(messages))
  canvas:close()
end)

test("request: zaman aşımı; geç yanıt yok sayılır; yeni istek karışmaz", function()
  local canvas = new_canvas()
  local first, second = {}, {}
  canvas:request("1", function(err, data)
    first[#first + 1] = err or data
  end, { timeout = 30 })
  local old = last("canvas_message").data:match("req:(%d+)")
  wait(function()
    return #first == 1
  end, "zaman aşımı gelmedi")
  check(first[1] == "zaman aşımı")
  canvas:request("2", function(err, data)
    second[#second + 1] = err or data
  end)
  local new = last("canvas_message").data:match("req:(%d+)")
  nvgui._on_message(canvas.buf, "\0nvgui-res:" .. old .. "\neski")
  nvgui._on_message(canvas.buf, "\0nvgui-res:" .. new .. "\nyeni")
  wait(function()
    return #second == 1
  end)
  vim.wait(30)
  check(#first == 1 and second[1] == "yeni", vim.inspect({ first, second }))
  fails(function()
    canvas:request("x", function() end, { timeout = 0 })
  end, "timeout")
  fails(function()
    canvas:request("x")
  end, "geri çağrı")
  canvas:close()
end)

test("request: üretici ölünce ve buffer silinince bekleyenler hata alır", function()
  local got = {}
  local function cb(err)
    got[#got + 1] = err
  end
  local canvas = new_canvas()
  canvas:request("a", cb)
  nvgui._on_state(canvas.buf, "Disconnected", { exited = true, code = 0 })
  wait(function()
    return #got == 1
  end)
  canvas:request("b", cb)
  wait(function()
    return #got == 2
  end)
  check(got[2] == "üretici çalışmıyor", got[2])
  local other = new_canvas()
  other:request("c", cb)
  other:close()
  wait(function()
    return #got == 3
  end)
  check(got[3] ~= nil)
  canvas:close()
end)

test("on_error: başarısızlık ve sıfır olmayan çıkış; temiz çıkışta susar", function()
  local errors = {}
  local function run(state, info)
    local canvas = nvgui.canvas({
      argv = { "p" },
      placement = "current",
      on_error = function(s, i)
        errors[#errors + 1] = s .. ":" .. tostring(i.error or i.code)
      end,
    })
    nvgui._on_state(canvas.buf, state, info)
    canvas:close()
  end
  run("Failed", { error = "bozuk" })
  run("Disconnected", { exited = true, code = 3 })
  run("Disconnected", { exited = true, code = 0 })
  run("Disconnected", { exited = true })
  run("Ready", {})
  check(vim.deep_equal(errors, { "Failed:bozuk", "Disconnected:3" }), vim.inspect(errors))
end)

vim.fn.delete(dir, "rf")
if failures > 0 then
  vim.cmd("cquit 1")
end
