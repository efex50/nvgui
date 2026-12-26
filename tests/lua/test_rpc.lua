-- Gerçek `nvim --embed` (`jobstart(..., { rpc = true })`) kanalıyla msgpack-RPC testleri.
local nvgui = require("nvgui")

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

local function assert_int(v, msg)
  assert_eq(type(v), "number", (msg or "değer") .. " sayı olmalı")
  assert_eq(math.floor(v), v, (msg or "değer") .. " tamsayı olmalı")
  assert_true(v > 0, (msg or "değer") .. " pozitif olmalı")
end

local root = vim.fn.getcwd()

-- ---------------------------------------------------------------------------
-- 1. Doğrudan `jobstart({"nvim", "--embed"}, {rpc = true})` kanalı testi
-- ---------------------------------------------------------------------------
do
  local child = vim.fn.jobstart({
    "nvim",
    "--clean",
    "--headless",
    "--embed",
    "-u",
    "NONE",
  }, { rpc = true })
  assert_true(child > 0, "jobstart(rpc=true) başarısız")

  local ok, err = pcall(function()
    local snap = nvgui._attach(child, { test = "jobstart" })
    assert_eq(snap.protocol_version, 1)
    assert_eq(type(snap.uis), "table")
    assert_eq(type(snap.surfaces), "table")

    vim.cmd("new")
    local c = nvgui.canvas({ argv = { "nvgui-canvas-triangle" }, name = "rpc-tri", placement = "vsplit" })
    c:send("\0\1\2rpc\255")
    c:pan(16, 32):zoom(2.0)

    local w = nvgui.spawn({ argv = { "foot" }, placement = "split", focus = true })
    w:focus()

    c:close()
    w:close()
    vim.wait(100, function()
      return not vim.api.nvim_buf_is_valid(c.buf) and not vim.api.nvim_buf_is_valid(w.buf)
    end, 5)

    -- Kanal hâlâ sağlıklı ve RPC yanıt veriyor.
    local api_info = vim.fn.rpcrequest(child, "nvim_get_api_info")
    assert_eq(type(api_info[1]), "number")
    assert_true(nvgui._detach(child))
  end)

  pcall(vim.fn.jobstop, child)
  pcall(nvgui._detach, child)
  if not ok then
    error("jobstart RPC testi başarısız: " .. tostring(err))
  end
  print("PASS: gerçek nvim --embed jobstart(rpc=true) kanalı")
end

-- ---------------------------------------------------------------------------
-- 2. Gerçek msgpack-RPC tel doğrulaması: çocuk `nvim --embed` + Unix soket GUI
-- ---------------------------------------------------------------------------
do
  local sock_path = vim.fn.tempname() .. ".sock"
  local server = vim.uv.new_pipe(false)
  local events = {}
  local clients = {}
  local gui_client = nil

  local function cleanup(child)
    if child and child > 0 then
      pcall(vim.fn.jobstop, child)
    end
    for _, cl in ipairs(clients) do
      pcall(function()
        cl:close()
      end)
    end
    pcall(function()
      server:close()
    end)
    pcall(vim.fn.delete, sock_path)
  end

  local bind_ok, bind_err = server:bind(sock_path)
  assert_true(bind_ok, "unix soket bind başarısız: " .. tostring(bind_err))

  local listen_ok, listen_err = server:listen(8, function(err)
    if err then
      return
    end
    local client = vim.uv.new_pipe(false)
    clients[#clients + 1] = client
    gui_client = client
    server:accept(client)
    local unpacker = vim.mpack.Unpacker()
    local buf = ""
    client:read_start(function(rerr, chunk)
      if rerr or not chunk then
        pcall(function()
          client:close()
        end)
        return
      end
      buf = buf .. chunk
      while #buf > 0 do
        local pos_ok, frame, next_pos = pcall(unpacker, buf)
        if not pos_ok or frame == nil then
          break
        end
        buf = buf:sub(next_pos)
        if type(frame) == "table" and frame[1] == 2 and frame[2] == "nvgui" then
          local params = frame[3]
          if type(params) == "table" then
            events[#events + 1] = { kind = params[1], payload = params[2] }
          end
        end
      end
    end)
  end)
  assert_true(listen_ok, "unix soket listen başarısız: " .. tostring(listen_err))

  local child = vim.fn.jobstart({
    "nvim",
    "--clean",
    "--headless",
    "--embed",
    "-u",
    "NONE",
    "--cmd",
    "set rtp+=" .. root,
  }, { rpc = true })
  assert_true(child > 0, "çocuk nvim --embed başlatılamadı")

  local function find_event(kind, pred)
    for i = 1, #events do
      local ev = events[i]
      if ev.kind == kind and (not pred or pred(ev.payload)) then
        return ev
      end
    end
    return nil
  end

  local function wait_event(kind, pred, msg)
    local ok = vim.wait(2000, function()
      return find_event(kind, pred) ~= nil
    end, 10)
    assert_true(ok, msg or ("olay gelmedi: " .. kind))
    return find_event(kind, pred)
  end

  local ok, err = pcall(function()
    local snap = vim.fn.rpcrequest(child, "nvim_exec_lua", [[
      local sock = ...
      local chan = vim.fn.sockconnect("pipe", sock, { rpc = true })
      assert(chan > 0, "sockconnect başarısız")
      _G.gui_chan = chan
      local nvgui = require("nvgui")
      return nvgui._attach(chan, { role = "test-gui" })
    ]], { sock_path })

    assert_eq(snap.protocol_version, 1)
    wait_event("win_buf", nil, "başlangıç snapshot win_buf")

    -- İkinci bir gerçek RPC bağlantısıyla UI attach/detach yap (kendi gui_chan'imiz değil).
    -- Böylece child gerçek UIEnter / UILeave üretir ve redraw akışı test runner'ı etkilemez.
    local ui_srv = vim.fn.rpcrequest(child, "nvim_exec_lua", [[
      return vim.fn.serverstart()
    ]], {})
    local ui_client = vim.uv.new_pipe(false)
    clients[#clients + 1] = ui_client
    local ui_connected = false
    ui_client:connect(ui_srv, function(cerr)
      assert(not cerr, "ui_client bağlanamadı: " .. tostring(cerr))
      ui_connected = true
    end)
    assert_true(vim.wait(1000, function()
      return ui_connected
    end, 5), "ui_client bağlantı zaman aşımı")
    ui_client:read_start(function() end)
    ui_client:write(vim.mpack.encode({ 0, 1, "nvim_ui_attach", { 80, 24, { ext_multigrid = true } } }))

    local ui_enter = wait_event("ui_enter", nil, "gerçek UIEnter -> ui_enter")
    assert_int(ui_enter.payload.chan, "ui_enter chan")

    ui_client:write(vim.mpack.encode({ 0, 2, "nvim_ui_detach", {} }))
    local ui_leave = wait_event("ui_leave", function(p)
      return p.chan == ui_enter.payload.chan
    end, "gerçek UILeave -> ui_leave")
    assert_int(ui_leave.payload.chan, "ui_leave chan")
    ui_client:close()

    -- GUI'nin kendi kanalından UI attach/detach yapıldığında ui_enter/ui_leave üretilmemeli!
    -- Ancak `_attach` dönüşündeki `uis` listesinde bu kanal yer almalı.
    assert_true(gui_client ~= nil, "gui_client bağlanmış olmalı")
    local before_self_ui = #events
    gui_client:write(vim.mpack.encode({ 0, 10, "nvim_ui_attach", { 80, 24, { ext_multigrid = true } } }))
    local res_with_ui = vim.fn.rpcrequest(child, "nvim_exec_lua", [[
      vim.wait(100, function() return #vim.api.nvim_list_uis() > 0 end, 5)
      local nvgui = require("nvgui")
      return nvgui._attach(_G.gui_chan, { role = "test-gui" })
    ]], {})
    assert_eq(#res_with_ui.uis, 1, "_attach uis listesinde bağlı UI kanalı olmalı")
    assert_int(res_with_ui.uis[1], "uis[1]")
    gui_client:write(vim.mpack.encode({ 0, 11, "nvim_ui_detach", {} }))
    vim.fn.rpcrequest(child, "nvim_exec_lua", [[
      vim.wait(100, function() return #vim.api.nvim_list_uis() == 0 end, 5)
    ]], {})
    vim.wait(100, function()
      return false
    end, 10)
    local self_ui_events = 0
    for i = before_self_ui + 1, #events do
      if events[i].kind == "ui_enter" or events[i].kind == "ui_leave" then
        self_ui_events = self_ui_events + 1
      end
    end
    assert_eq(self_ui_events, 0, "kendi kanalı için ui_enter/ui_leave gitmemeli")

    -- Canvas + ikili mesaj + viewport + wayland focus + :bw
    local ids = vim.fn.rpcrequest(child, "nvim_exec_lua", [[
      local nvgui = require("nvgui")
      local c = nvgui.canvas({ argv = { "nvgui-canvas-triangle" }, name = "wire", placement = "vsplit" })
      c:send("\0\1\2wire\255")
      c:pan(12, 34):zoom(2.0)
      local w = nvgui.spawn({ argv = { "zathura", "doc.pdf" }, placement = "split", focus = true })
      local c_buf, c_win, w_buf = c.buf, c.win, w.buf
      vim.cmd("bwipeout! " .. c_buf)
      return { c_buf = c_buf, c_win = c_win, w_buf = w_buf }
    ]], {})

    local cc = wait_event("create_canvas", function(p)
      return p.buf == ids.c_buf
    end, "create_canvas")
    assert_int(cc.payload.buf, "create_canvas buf")

    local cm = wait_event("canvas_message", function(p)
      return p.buf == ids.c_buf
    end, "canvas_message")
    assert_eq(cm.payload.data, "\0\1\2wire\255", "ikili mesaj telde korunmalı")

    local vp = wait_event("viewport", function(p)
      return p.win == ids.c_win and p.zoom == 2.0
    end, "viewport")
    assert_int(vp.payload.win, "viewport win")
    assert_eq(vp.payload.scroll_x, 12)
    assert_eq(vp.payload.scroll_y, 34)

    local fo = wait_event("focus", function(p)
      return p.buf == ids.w_buf
    end, "focus")
    assert_int(fo.payload.buf, "focus buf")

    local bw = wait_event("buf_wiped", function(p)
      return p.buf == ids.c_buf
    end, "buf_wiped")
    assert_int(bw.payload.buf, "buf_wiped buf")
  end)

  cleanup(child)
  if not ok then
    error("tel doğrulama RPC testi başarısız: " .. tostring(err))
  end
  print("PASS: gerçek msgpack-RPC tel doğrulaması (ui_enter/ui_leave, canvas, binary, viewport, focus, :bw)")
end
