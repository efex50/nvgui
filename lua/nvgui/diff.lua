-- İki git sürümündeki resmi ya da PDF'i `nvgui-diff` canvas'ında karşılaştırır.
local api, uv = vim.api, vim.uv
local panel = require("nvgui.panel")
local M = {}

local EXTS = { png = true, jpg = true, jpeg = true, webp = true, gif = true, svg = true, pdf = true }
local MAX_BYTES = 512 * 1024 * 1024
M._max_bytes = MAX_BYTES
local TIMEOUT_MS = 15000

local function warn(msg)
  -- Tek satır: çok satırlı ileti ENTER istemi doğurur.
  vim.notify("nvgui diff: " .. msg:gsub("%s+", " "), vim.log.levels.WARN)
end

local function ext_of(path)
  return (path:match("%.([%w]+)$") or ""):lower()
end

--- Git'i kabuk, pager ve çağıranın GIT_* ortamı olmadan çalıştırır.
local function git(dir, args, extra_env)
  local env = vim.fn.environ()
  for name in pairs(env) do
    if name:match("^GIT_") then
      env[name] = nil
    end
  end
  env.GIT_NO_LAZY_FETCH = "1"
  if extra_env then
    for name, value in pairs(extra_env) do
      env[name] = value
    end
  end
  local argv = { "git", "-C", dir, "--no-pager", "--literal-pathspecs", "-c", "core.fsmonitor=false" }
  local out = vim.system(vim.list_extend(argv, args), { env = env, clear_env = true, timeout = TIMEOUT_MS }):wait()
  if out.code ~= 0 then
    return nil, vim.trim(out.stderr or ""), out.code
  end
  return out.stdout or "", nil, 0
end

--- Depo kökü ve köke göre yol. Silinmiş dosyanın klasörü de silinmiş olabilir.
local function locate(path)
  local dir, rest = vim.fs.dirname(path), vim.fs.basename(path)
  while not uv.fs_stat(dir) do
    rest = vim.fs.basename(dir) .. "/" .. rest
    dir = vim.fs.dirname(dir)
  end
  local out, err = git(dir, { "rev-parse", "--show-toplevel", "--show-prefix" })
  if not out then
    return nil, nil, err
  end
  local root, prefix = out:match("^(.-)\n(.-)\n$")
  if not root then
    return nil, nil, "git deposu bulunamadı"
  end
  return root, prefix .. rest
end

--- Depoda tanımlı clean/process/required filtrelerini boşaltan ortam değişkenlerini üretir.
local function no_filter_env(root)
  local out, _, code = git(root, { "config", "--null", "--name-only", "--get-regexp", "^filter\\..*\\.(clean|process|required)$" })
  if not out then
    return code == 1 and {} or nil
  end
  local seen, env, n = {}, {}, 0
  for _, key in ipairs(vim.split(out, "\0", { plain = true, trimempty = true })) do
    local drv = key:match("^filter%.(.+)%.[^.]+$")
    if drv and not seen[drv] then
      seen[drv] = true
      for _, pair in ipairs({
        { "clean", "" },
        { "process", "" },
        { "required", "false" },
      }) do
        env["GIT_CONFIG_KEY_" .. n] = "filter." .. drv .. "." .. pair[1]
        env["GIT_CONFIG_VALUE_" .. n] = pair[2]
        n = n + 1
      end
    end
  end
  if n > 0 then
    env.GIT_CONFIG_COUNT = tostring(n)
  end
  return env
end

--- Sürümler arasında yeniden adlandırıldıysa {eski, yeni} adlarını bulur.
local function names(root, rel, from, to)
  local extra
  if not to then
    extra = no_filter_env(root)
    if not extra then
      return rel, rel
    end
  end
  local args = { "diff", "--no-ext-diff", "--no-textconv", "--ignore-submodules=all", "--name-status", "-z", "-M", "--diff-filter=R", from }
  if to then
    args[#args + 1] = to
  end
  args[#args + 1] = "--"
  local out = git(root, args, extra) or ""
  local fields = vim.split(out, "\0", { plain = true, trimempty = true })
  for i = 1, #fields - 2, 3 do
    local old, new = fields[i + 1], fields[i + 2]
    if new == rel or old == rel then
      return old, new
    end
  end
  return rel, rel
end

local function write(path, data)
  local fd = assert(uv.fs_open(path, "w", tonumber("600", 8)))
  local pos = 0
  while pos < #data do
    local n, err = uv.fs_write(fd, pos == 0 and data or data:sub(pos + 1), pos)
    if not n or n <= 0 then
      uv.fs_close(fd)
      error(err or "geçici dosya yazılamadı")
    end
    pos = pos + n
  end
  uv.fs_close(fd)
end

local function lfs(data)
  return data:sub(1, 200):find("^version https://git%-lfs%.github%.com/spec/v1") ~= nil
end

--- Bir tarafın içeriği: { path } | { missing } | { submodule = özet }.
local function side(root, rel, commit, label, tmp, slot)
  if not commit then
    local path = root .. "/" .. rel
    local st = uv.fs_lstat(path)
    if not st then
      return { missing = true }
    end
    if st.type == "directory" then
      local head = git(path, { "rev-parse", "--show-toplevel", "HEAD" })
      local top, id = (head or ""):match("^(.-)\n(%x+)")
      if top and top ~= root then
        return { submodule = id }
      end
      return nil, rel .. " bir klasör"
    end
    if st.type ~= "file" then
      return nil, rel .. " düzenli bir dosya değil"
    end
    local f = io.open(path, "rb")
    local first = f and f:read(200) or ""
    if f then
      f:close()
    end
    if lfs(first) then
      return nil, label .. ": Git LFS işaretçisi, gerçek dosya indirilmemiş (git lfs pull)"
    end
    return { path = path }
  end

  local entry, err = git(root, { "ls-tree", "-z", "-l", "--full-tree", commit, "--", rel })
  if not entry then
    return nil, err
  end
  local mode, kind, id, size = entry:match("^(%d+) (%a+) (%x+)%s+([%d-]+)\t")
  if not mode then
    return { missing = true }
  end
  if kind == "commit" then
    return { submodule = id }
  end
  if kind ~= "blob" or mode == "120000" then
    return nil, label .. ": " .. rel .. " düzenli bir dosya değil"
  end
  local bytes = tonumber(size)
  if bytes and bytes > (M._max_bytes or MAX_BYTES) then
    return nil, label .. ": dosya boyut sınırını aşıyor (en fazla 512 MiB)"
  end
  local data, show_err = git(root, { "show", "--no-ext-diff", "--no-textconv", commit .. ":" .. rel, "--" })
  if not data then
    return nil, show_err
  end
  if lfs(data) then
    return nil, label .. ": Git LFS işaretçisi, karşılaştırılacak içerik depoda değil"
  end
  local path = tmp .. "/" .. slot .. "." .. ext_of(rel)
  write(path, data)
  return { path = path }
end

local function current_path()
  local win = api.nvim_get_current_win()
  local path = require("nvgui.image").path(win) or require("nvgui.pdf").path(win)
  if path then
    return path
  end
  local name = api.nvim_buf_get_name(0)
  if name ~= "" and not name:match("^%a[%w+.-]*://") then
    return name
  end
end

--- `[rev1] [rev2] [dosya]`; son sözcük var olan ya da desteklenen uzantılı bir dosyaysa dosyadır.
local function parse(args)
  local revs = vim.list_slice(args)
  local path
  local last = revs[#revs]
  if last and (#revs == 3 or EXTS[ext_of(last)] or uv.fs_stat(vim.fn.fnamemodify(last, ":p"))) then
    path = table.remove(revs)
  end
  if #revs > 2 then
    return nil
  end
  return revs[1] or "HEAD", revs[2], path or current_path()
end

local function winbar(status, labels)
  local views = { "yan yana", "kaydırıcı", "fark" }
  local parts = { ("%d %s"):format(status.view, views[status.view] or "?") }
  parts[#parts + 1] = ("%%%.2f değişti"):format(status.percent)
  if status.view == 3 then
    parts[#parts + 1] = "eşik " .. status.threshold
  end
  if status.pages > 1 then
    parts[#parts + 1] = ("sayfa %d/%d"):format(status.page, status.pages)
  end
  if status.missing ~= vim.NIL and status.missing then
    parts[#parts + 1] = (status.missing == "old" and labels[1] or labels[2]) .. ": bu sürümde yok"
  end
  if status.error ~= vim.NIL and status.error then
    parts[#parts + 1] = status.error
  end
  parts[#parts + 1] = labels[1] .. " ↔ " .. labels[2]
  return " " .. (table.concat(parts, " · "):gsub("%%", "%%%%"):gsub("%c", " "))
end

local function show(old, new, labels, name, tmp)
  local gui = require("nvgui")
  local ok, cv = pcall(gui.canvas, {
    argv = { "nvgui-diff", old, new },
    placement = "tab",
    name = "diff " .. name,
  })
  if not ok then
    vim.fn.delete(tmp, "rf")
    return warn("Panel açılamadı")
  end
  local win = cv.win
  local shown_error
  local map = panel.bind(cv, function()
    vim.fn.delete(tmp, "rf")
  end)
  -- Kapatma tuşları açtığımız sekmeyi de geri alır.
  local function close()
    cv:close()
    if api.nvim_win_is_valid(win) and #api.nvim_list_tabpages() > 1 then
      pcall(api.nvim_win_close, win, true)
    end
  end
  map("q", close)
  map("<Esc>", close)
  panel.drag(cv, true)

  local function send(key)
    return function()
      for _ = 1, vim.v.count1 do
        cv:send(key)
      end
    end
  end
  for _, key in ipairs({ "1", "2", "3" }) do
    map(key, function()
      cv:send(key)
    end)
  end
  for lhs, key in pairs({
    ["<Tab>"] = "Tab", h = "h", j = "j", k = "k", l = "l", J = "J", K = "K",
    ["<Left>"] = "Left", ["<Right>"] = "Right", ["<Up>"] = "Up", ["<Down>"] = "Down",
    ["+"] = "+", ["-"] = "-", z = "z", Z = "Z", ["0"] = "0", ["="] = "0",
    ["<C-ScrollWheelUp>"] = "z", ["<C-ScrollWheelDown>"] = "Z",
    ["<ScrollWheelUp>"] = "Up", ["<ScrollWheelDown>"] = "Down",
    ["<ScrollWheelLeft>"] = "Left", ["<ScrollWheelRight>"] = "Right",
  }) do
    map(lhs, send(key))
  end
  -- Canvas'ın GPU kaydırması iki bölmeyi birlikte kaydırır; eşleşmeyi bozmasın.
  for _, lhs in ipairs({ "i", "<CR>", "gg", "G", "<Home>", "<End>", "<C-d>", "<C-u>", "<C-f>", "<C-b>", "<PageUp>", "<PageDown>" }) do
    map(lhs, function() end)
  end

  cv:on("message", function(data)
    local valid, status = pcall(vim.json.decode, data)
    if valid and type(status) == "table" and type(status.view) == "number"
      and api.nvim_win_is_valid(win) and api.nvim_win_get_buf(win) == cv.buf then
      vim.wo[win][0].winbar = winbar(status, labels)
      if type(status.error) == "string" and status.error ~= shown_error then
        shown_error = status.error
        warn(status.error)
      end
    end
  end)
  return cv
end

function M.open(args)
  local gui = require("nvgui")
  if not gui.is_attached() then
    return warn("GUI bağlı değil")
  end
  if vim.fn.executable("git") ~= 1 then
    return warn("git bulunamadı")
  end
  local from, to, path = parse(args or {})
  if not from then
    return warn("kullanım: :Nvgui diff [rev1] [rev2] [dosya]")
  end
  if not path then
    return warn("Karşılaştırılacak dosya yok")
  end
  -- expand() yerine fnamemodify: addaki ters tırnak kabukta çalışmasın.
  path = vim.fs.normalize(vim.fn.fnamemodify(path, ":p"), { expand_env = false })
  local root, rel, err = locate(path)
  if not root then
    return warn(err)
  end

  local commits = {}
  for i, rev in ipairs({ from, to }) do
    local out = git(root, { "rev-parse", "--verify", "--quiet", "--end-of-options", rev .. "^{commit}" })
    if not out then
      return warn("Sürüm bulunamadı: " .. rev)
    end
    commits[i] = vim.trim(out)
  end
  local old_rel, new_rel = names(root, rel, commits[1], commits[2])
  if not EXTS[ext_of(old_rel)] and not EXTS[ext_of(new_rel)] then
    return warn("Desteklenmeyen tür: " .. vim.fs.basename(rel))
  end
  local labels = { from, to or "çalışma ağacı" }
  if old_rel ~= new_rel then
    labels[1], labels[2] = labels[1] .. ":" .. old_rel, labels[2] .. ":" .. new_rel
  end

  local tmp = vim.fn.tempname() .. "-nvgui-diff"
  assert(uv.fs_mkdir(tmp, tonumber("700", 8)))
  local ok, old, old_err = pcall(side, root, old_rel, commits[1], from, tmp, "old")
  local ok2, new, new_err
  if ok and old then
    ok2, new, new_err = pcall(side, root, new_rel, commits[2], to or "çalışma ağacı", tmp, "new")
  end
  local function fail(msg)
    vim.fn.delete(tmp, "rf")
    warn(msg)
  end
  if not ok or not old then
    return fail(not ok and tostring(old) or old_err)
  end
  if not ok2 or not new then
    return fail(not ok2 and tostring(new) or new_err)
  end
  if old.submodule or new.submodule then
    local function short(s)
      return s.submodule and s.submodule:sub(1, 10) or "yok"
    end
    return fail(("Alt modül %s: %s → %s"):format(rel, short(old), short(new)))
  end
  if old.missing and new.missing then
    return fail(rel .. " iki sürümde de yok")
  end
  return show(old.path or "-", new.path or "-", labels, vim.fs.basename(new_rel), tmp)
end

return M
