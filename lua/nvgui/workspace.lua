local api, fn = vim.api, vim.fn
local lifecycle = require("nvgui.lifecycle")
local store = require("nvgui.workspace_store")
local M = { list = store.list, delete = store.delete }
local serial = 0

local function contents(win)
  local buf = api.nvim_win_get_buf(win)
  local entry = lifecycle.get(buf)
  if entry then
    local video = require("nvgui.video").current()
    if video and video.surface and video.surface.buf == buf then
      return {kind = "video", path = video.player._resume.path or video.path}
    end
    if entry.host then
      return {kind = "remote", host = entry.host, argv = entry.argv, cwd = entry.remote_cwd}
    end
    if entry.kind == "wayland" then
      if entry.profile then return {kind = "wayland", profile = entry.profile, extra = entry.extra} end
      return {kind = "wayland", argv = entry.argv, cwd = entry.cwd}
    end
    local typ = vim.b[buf].nvgui_typst_path
    if typ then return {kind = "typst", path = typ} end
    if entry.argv[1] == "nvgui-canvas-triangle" and #entry.argv == 1 then return {kind = "triangle"} end
    return require("nvgui.image").workspace(win) or require("nvgui.pdf").workspace(win)
  end
  local music = require("nvgui.music").workspace(buf)
  if music then return {kind = "music", path = music} end
  local path = api.nvim_buf_get_name(buf)
  if vim.bo[buf].buftype == "" and path:sub(1,1) == "/" then
    return {kind = "file", path = path, cursor = api.nvim_win_get_cursor(win)}
  end
end

local function snapshot(layout, tab)
  local kind, children = unpack(layout)
  if kind == "leaf" then
    local win = children
    local local_dir = fn.haslocaldir(win, tab) == 1 and fn.getcwd(win, tab) or nil
    return {kind = kind, dir = local_dir, item = contents(win)}, api.nvim_win_get_width(win), api.nvim_win_get_height(win)
  end
  local node, width, height = {kind = kind, children = {}}, 0, 0
  for i, child in ipairs(children) do
    local part, w, h = snapshot(child, tab)
    part.weight = kind == "row" and w or h
    node.children[i] = part
    if kind == "row" then
      width, height = width + w + 1, math.max(height, h)
    else
      width, height = math.max(width, w), height + h + 1
    end
  end
  return node, width - (kind == "row" and 1 or 0), height - (kind == "col" and 1 or 0)
end

function M.save(name)
  local data = {version = 1, cwd = fn.getcwd(-1, -1), tabs = {}}
  local current = api.nvim_get_current_tabpage()
  for i, tab in ipairs(api.nvim_list_tabpages()) do
    -- Sekme çubuğunun yüksekliği gizli sekmelerde geç uygulanır.
    api.nvim_set_current_tabpage(tab)
    local dir = fn.haslocaldir(-1, i) == 1 and fn.getcwd(-1, i) or nil
    data.tabs[i] = {dir = dir, layout = snapshot(fn.winlayout(i), i)}
  end
  api.nvim_set_current_tabpage(current)
  store.save(name, data)
end

local function valid_path(path)
  return type(path) == "string" and path:sub(1,1) == "/" and not path:find("[%z\r\n]")
end

local function validate(node, depth)
  assert(depth <= 64 and type(node) == "table", "geçersiz pencere ağacı")
  if depth > 0 then assert(type(node.weight) == "number" and node.weight > 0 and node.weight < 1e6, "geçersiz oran") end
  if node.kind == "leaf" then
    assert(not node.item or type(node.item) == "table", "geçersiz pencere")
    return
  end
  assert((node.kind == "row" or node.kind == "col") and vim.islist(node.children) and #node.children >= 2, "geçersiz bölme")
  for _, child in ipairs(node.children) do validate(child, depth + 1) end
end

local function build(node, win, leaves, splits)
  if node.kind == "leaf" then
    table.insert(leaves, {win = win, node = node})
    return
  end
  local windows = {win}
  for i = 2, #node.children do
    windows[i] = api.nvim_open_win(api.nvim_create_buf(true, false), false, {
      win = windows[i-1], split = node.kind == "row" and "right" or "below",
    })
  end
  table.insert(splits, {node = node, windows = windows})
  for i, child in ipairs(node.children) do build(child, windows[i], leaves, splits) end
end

local function resize(node, windows)
  local horizontal = node.kind == "row"
  local get = horizontal and api.nvim_win_get_width or api.nvim_win_get_height
  local set = horizontal and api.nvim_win_set_width or api.nvim_win_set_height
  local total, available = 0, 0
  for i, child in ipairs(node.children) do
    total, available = total + child.weight, available + get(windows[i])
  end
  for i = 1, #windows - 1 do
    local weight = node.children[i].weight
    local size = math.max(1, math.floor(weight * available / total + 0.5))
    set(windows[i], size)
    available, total = available - size, total - weight
  end
end

local function plain_file(path)
  assert(valid_path(path) and (vim.uv.fs_stat(path) or {}).type == "file", "dosya bulunamadı")
  local buf = fn.bufadd(path)
  assert(buf > 0 and vim.bo[buf].buftype == "", "dosya açılamadı")
  vim.bo[buf].buflisted = true
  if not api.nvim_buf_is_loaded(buf) then
    vim.bo[buf].modeline = false
    fn.bufload(buf)
  end
  assert(api.nvim_buf_is_loaded(buf), "dosya okunamadı")
  return buf
end

local function launch(win, item)
  assert(api.nvim_win_is_valid(win) and require("nvgui.sync").is_attached(), "GUI bağlı değil")
  api.nvim_set_current_win(win)
  local kind, path = item.kind, item.path
  if kind == "wayland" then
    local opts
    if item.profile then
      assert(not item.extra or vim.islist(item.extra), "geçersiz argüman")
      opts = require("nvgui.profiles").resolve(item.profile, item.extra)
    else
      opts = {argv = lifecycle.validate_argv(item.argv), cwd = item.cwd}
    end
    assert(not opts.cwd or fn.isdirectory(vim.fn.fnamemodify(opts.cwd, ":p")) == 1, "dizin bulunamadı")
    opts.placement = "current"
    return require("nvgui.wayland").spawn(opts)
  elseif kind == "remote" then
    return require("nvgui.remote").open({host = item.host, argv = item.argv, cwd = item.cwd, placement = "current"})
  elseif kind == "triangle" then
    return require("nvgui.canvas").new({argv = {"nvgui-canvas-triangle"}, name = "triangle", placement = "current"})
  end
  local url = kind == "video" and type(path) == "string" and path:match("^https?://")
  assert(url or valid_path(path) and fn.filereadable(path) == 1, "dosya bulunamadı")
  if kind == "image" or kind == "pdf" then
    local zoom = tonumber(item.zoom) or 1
    local restore = {page = tonumber(item.page) or 1, zoom = zoom}
    assert(require("nvgui." .. kind).attach(win, path, {zoom = zoom, restore = restore}))
  elseif kind == "typst" then
    assert(require("nvgui.typst").open(plain_file(path), {placement = "current"}))
  elseif kind == "video" then
    assert(require("nvgui.video").open({path}, {placement = "current"}))
  elseif kind == "music" then
    api.nvim_win_set_buf(win, assert(require("nvgui.music").open({path}, {open_window = false})))
  else
    error("bilinmeyen uygulama")
  end
end

local function change_dir(cmd, path)
  if not path then return end
  assert(valid_path(path) and fn.isdirectory(path) == 1, "dizin bulunamadı")
  api.nvim_cmd({cmd = cmd, args = {path}, magic = {file = false, bar = false}, mods = {noautocmd = true}}, {})
end

local function restore(data, apps, splits, attempt)
  vim.cmd("tabnew")
  vim.cmd("tabonly")
  for _, entry in ipairs(lifecycle.list()) do lifecycle.close(entry.buf) end
  require("nvgui.music").close()
  local leaves = {}
  -- Sekme çubuğu yüksekliği değiştirir; bölmeden önce bütün sekmeler açılır.
  for _ = 2, #data.tabs do vim.cmd("tabnew") end
  for i, tab in ipairs(data.tabs) do
    api.nvim_set_current_tabpage(api.nvim_list_tabpages()[i])
    -- `:cd` devralınan sekme ve pencere dizinlerini de siler.
    attempt(change_dir, "cd", data.cwd)
    attempt(change_dir, "tcd", tab.dir)
    build(tab.layout, api.nvim_get_current_win(), leaves, splits)
  end
  for _, leaf in ipairs(leaves) do
    local win, node = leaf.win, leaf.node
    api.nvim_set_current_win(win)
    attempt(change_dir, "lcd", node.dir)
    local item = node.item
    if item and item.kind == "file" then
      attempt(function()
        -- Dosya açılışında modeline ve BufReadCmd dahil hiçbir otomatik komut çalıştırma.
        local ignore = vim.o.eventignore
        vim.o.eventignore = "all"
        local ok, why = pcall(function() api.nvim_win_set_buf(win, plain_file(item.path)) end)
        vim.o.eventignore = ignore
        assert(ok, why)
        -- Açılış olayları susturuldu (görüntüleyiciye yönlenmesin); renklendirme için tür ayrıca kurulur.
        local buf = api.nvim_win_get_buf(win)
        if vim.bo[buf].filetype == "" then
          local filetype = vim.filetype.match({ buf = buf })
          if filetype then vim.bo[buf].filetype = filetype end
        end
        api.nvim_win_set_cursor(win, item.cursor)
      end)
    elseif item then
      table.insert(apps, {win = win, buf = api.nvim_win_get_buf(win), item = item})
    end
  end
  require("nvgui.sync").sync_wins()
end

function M.load(name)
  for _, buf in ipairs(api.nvim_list_bufs()) do
    local buftype = vim.bo[buf].buftype
    -- Uçbirim ve geçici buffer'lar silinmez, yalnızca gizlenir; kaybolacak verileri yoktur.
    assert(not (vim.bo[buf].modified and (buftype == "" or buftype == "acwrite")), "kaydedilmemiş değişiklik var")
  end
  local data, digest, trusted = store.read(name)
  assert(data.version == 1 and vim.islist(data.tabs) and #data.tabs > 0, "geçersiz çalışma alanı")
  for _, tab in ipairs(data.tabs) do validate(tab.layout, 0) end
  serial = serial + 1
  local id, apps, skipped = serial, {}, 0
  local function attempt(f, ...)
    local ok = pcall(f, ...)
    if not ok then skipped = skipped + 1 end
  end
  local equal, auto, models = vim.o.equalalways, vim.o.autochdir, vim.o.modelines
  vim.o.equalalways, vim.o.autochdir, vim.o.modelines = false, false, 0
  local splits = {}
  local ok, err = pcall(restore, data, apps, splits, attempt)
  vim.o.equalalways, vim.o.autochdir, vim.o.modelines = equal, auto, models
  assert(ok, err)
  -- 'equalalways' geri açılınca pencereler eşitlenir; oranlar bundan sonra uygulanır.
  for _, split in ipairs(splits) do
    api.nvim_set_current_win(split.windows[1])
    resize(split.node, split.windows)
  end
  api.nvim_set_current_tabpage(api.nvim_list_tabpages()[1])
  local function finish(choice)
    if serial ~= id then return end
    if choice == 3 then store.trust(name, digest) end
    for _, app in ipairs(apps) do
      if choice == 2 or choice == 3 then
        attempt(function()
          assert(api.nvim_win_get_buf(app.win) == app.buf and not vim.bo[app.buf].modified)
          launch(app.win, app.item)
        end)
      else
        skipped = skipped + 1
      end
    end
    require("nvgui.sync").sync_wins()
    vim.notify(("nvgui: %d sekme yüklendi, %d öğe atlandı"):format(#data.tabs, skipped))
  end
  if trusted or #apps == 0 then return finish(2) end
  local commands = {}
  for _, app in ipairs(apps) do
    local item = app.item
    commands[#commands+1] = vim.json.encode({item.kind, item.profile and ("@" .. tostring(item.profile)) or item.argv or item.path, item.extra or item.cwd, item.host})
  end
  vim.ui.select({"Çalıştırma", "Bir kez çalıştır", "Güven ve çalıştır"}, {
    prompt = "Güvenilmeyen çalışma alanı · " .. table.concat(commands, " · "),
  }, function(_, index) finish(index) end)
end

local actions = {"save", "load", "list", "delete"}
function M.complete(lead, index, action)
  local items = index == 3 and actions or index == 4 and action ~= "list" and M.list() or {}
  return vim.tbl_filter(function(x) return vim.startswith(x, lead) end, items)
end

function M.command(action, name)
  if action == "list" then
    local names = M.list()
    vim.notify(#names == 0 and "nvgui: kayıtlı çalışma alanı yok" or "nvgui çalışma alanları: " .. table.concat(names, ", "))
    return names
  end
  assert(vim.tbl_contains(actions, action), "workspace save|load|list|delete <ad>")
  return M[action](name)
end

return M
