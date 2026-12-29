local uv = vim.uv
local M = {}
local dir = vim.fn.stdpath("state") .. "/nvgui/workspaces"
local trust = dir .. "/trust.json"

local function path(name)
  assert(type(name) == "string" and name:match("^[%w_-]+$") and name ~= "trust", "geçersiz çalışma alanı adı")
  return dir .. "/" .. name .. ".json"
end

-- Lua tablolarında anahtar sırası sabit değildir. Aynı içerik aynı özeti vermeli.
local function encode(value)
  if type(value) ~= "table" then return vim.json.encode(value) end
  local parts = {}
  if vim.islist(value) then
    for i, v in ipairs(value) do parts[i] = encode(v) end
    return "[" .. table.concat(parts, ",") .. "]"
  end
  for _, k in ipairs(vim.fn.sort(vim.tbl_keys(value))) do
    parts[#parts + 1] = vim.json.encode(k) .. ":" .. encode(value[k])
  end
  return "{" .. table.concat(parts, ",") .. "}"
end

local function read(file)
  local lstat = uv.fs_lstat(file)
  assert(lstat and lstat.type == "file" and lstat.size < 8388608, "çalışma alanı okunamadı")
  local fd = assert(uv.fs_open(file, "r", 0))
  local ok, data = pcall(function()
    local fstat = uv.fs_fstat(fd)
    assert(
      fstat and fstat.type == "file" and fstat.size < 8388608 and fstat.ino == lstat.ino and fstat.dev == lstat.dev,
      "çalışma alanı okunamadı"
    )
    return assert(uv.fs_read(fd, fstat.size, 0))
  end)
  local closed, close_err = uv.fs_close(fd)
  assert(ok, data)
  assert(closed, close_err)
  return data
end

local function write(file, data)
  assert(#data < 8388608, "çalışma alanı çok büyük")
  vim.fn.mkdir(dir, "p", 448)
  local dstat = uv.fs_lstat(dir)
  assert(dstat and dstat.type == "directory", "çalışma alanı dizini geçersiz")
  if dstat.mode % 512 ~= 448 then assert(uv.fs_chmod(dir, 448)) end
  local fd, temp = assert(uv.fs_mkstemp(dir .. "/.yeni-XXXXXX"))
  local ok, err = pcall(function()
    assert(uv.fs_fchmod(fd, 384))
    assert(uv.fs_write(fd, data, 0) == #data, "eksik yazma")
    assert(uv.fs_fsync(fd))
  end)
  local done, why = uv.fs_close(fd)
  if ok and done then done, why = uv.fs_rename(temp, file) end
  if not ok or not done then
    assert(uv.fs_unlink(temp))
    error(err or why)
  end
end

local function hashes()
  if not uv.fs_lstat(trust) then return vim.empty_dict() end
  local ok, data = pcall(function() return vim.json.decode(read(trust)) end)
  if ok and type(data) == "table" and not vim.islist(data) then return data end
  vim.notify("nvgui: güven kaydı okunamadı, onay gerekli", vim.log.levels.WARN)
  return vim.empty_dict()
end

function M.trust(name, digest)
  local map = hashes()
  map[name] = digest
  write(trust, next(map) == nil and "{}" or encode(map))
end

function M.save(name, layout)
  local data = encode(layout)
  write(path(name), data)
  M.trust(name, vim.fn.sha256(data))
end

function M.read(name)
  local data = read(path(name))
  local digest = vim.fn.sha256(data)
  return vim.json.decode(data), digest, hashes()[name] == digest
end

function M.delete(name)
  assert(uv.fs_unlink(path(name)))
  M.trust(name, nil)
end

function M.list()
  local names = {}
  if vim.fn.isdirectory(dir) == 1 then
    for file, kind in vim.fs.dir(dir) do
      local name = file:match("^([%w_-]+)%.json$")
      if kind == "file" and name and name ~= "trust" then table.insert(names, name) end
    end
  end
  table.sort(names)
  return names
end

return M
