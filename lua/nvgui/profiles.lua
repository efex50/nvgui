local M = {}
local profiles = {}

function M.env(raw)
  if raw == nil then return end
  assert(type(raw) == "table", "env tablo olmalı")
  local env = vim.empty_dict()
  for key, value in pairs(raw) do
    assert(type(key) == "string" and key:match("^[A-Za-z_][A-Za-z0-9_]*$"), "geçersiz env anahtarı")
    assert(value == false or type(value) == "string" and not value:find("%z"), "geçersiz env değeri")
    env[key] = value
  end
  return env
end

function M.setup(raw)
  local lifecycle = require("nvgui.lifecycle")
  assert(type(raw) == "table", "profiles tablo olmalı")
  local next_profiles = {}
  for name, p in pairs(raw) do
    assert(type(name) == "string" and name:match("^[%w_-]+$") and type(p) == "table", "geçersiz profil")
    assert(p.cwd == nil or type(p.cwd) == "string" and not p.cwd:find("%z"), "geçersiz cwd")
    next_profiles[name] = {
      argv = lifecycle.validate_argv(p.argv), cwd = p.cwd, env = M.env(p.env),
      placement = lifecycle.validate_placement(p.placement), profile = name, name = name,
    }
  end
  profiles = next_profiles
end

function M.complete(lead)
  local names = {}
  for name in pairs(profiles) do
    if vim.startswith("@" .. name, lead) then table.insert(names, "@" .. name) end
  end
  table.sort(names)
  return names
end

function M.resolve(name, extra)
  local opts = vim.deepcopy(assert(profiles[name], "başlatma profili tanımlı değil"))
  opts.extra = vim.deepcopy(extra or {})
  vim.list_extend(opts.argv, opts.extra)
  return opts
end

-- Kabuk genişletmesi yapmadan yalnızca tırnakları ve kaçışları çöz.
local function parse(raw)
  local out, word, quote, closed_quote = {}, nil, nil, false
  local i = 1
  while i <= #raw do
    local c = raw:sub(i, i)
    local next_char = raw:sub(i + 1, i + 1)
    local esc = quote == '"' and '^[\\"]$' or '^[%s\\"\']$'
    if c == "\\" and quote ~= "'" and next_char:match(esc) then
      word, closed_quote = (word or "") .. next_char, false
      i = i + 1
    elseif quote and c == quote then
      quote, closed_quote = nil, true
    elseif not quote and (c == '"' or c == "'") and (not word or word:sub(-1) == "=" or closed_quote) then
      word, quote, closed_quote = word or "", c, false
    elseif not quote and c:match("%s") then
      if word then table.insert(out, word) end
      word, closed_quote = nil, false
    else
      word, closed_quote = (word or "") .. c, false
    end
    i = i + 1
  end
  assert(not quote, "kapanmamış tırnak")
  if word then table.insert(out, word) end
  return out
end

function M.run(argv, raw)
  if raw then argv = parse(raw:match("^%S+%s+(.*)$") or "") end
  local opts = { argv = argv }
  if argv[1] and argv[1]:sub(1, 1) == "@" then
    opts = M.resolve(table.remove(argv, 1):sub(2), argv)
  end
  return require("nvgui.wayland").spawn(opts)
end

return M
