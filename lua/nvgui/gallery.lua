-- Dizin ve sıralama ayrı Lua ortamında. Ana döngüye yalnızca üç yol döner.
local M = {}

local function scan(dir, current, delta, wrap, extensions)
  local function key(name)
    return name:lower():gsub("%d+", function(s)
      local digits = s:gsub("^0+", "")
      return string.format("%03d%s", #digits, digits)
    end)
  end
  local function before(a, b)
    if a.key == b.key then return a.name < b.name end
    return a.key < b.key
  end
  local req, err = vim.uv.fs_scandir(dir)
  if not req then return nil, err end
  local files = {}
  while true do
    local name, kind = vim.uv.fs_scandir_next(req)
    if not name then break end
    local ext = name:match("%.([%w]+)$")
    if ext and extensions:find(" " .. ext:lower() .. " ", 1, true) then
      if kind == "link" or not kind then
        local stat = vim.uv.fs_stat(dir .. name)
        kind = stat and stat.type
      end
      if kind == "file" then
        files[#files + 1] = { key = key(name), name = name }
      end
    end
  end
  local n = #files
  if n == 0 then return nil, "dizinde resim yok" end
  table.sort(files, before)
  local pivot = { key = key(current), name = current }
  local i = 1
  while files[i] and before(files[i], pivot) do i = i + 1 end
  if not files[i] or files[i].name ~= current then
    if delta == 0 then return nil, "resim dizinde bulunamadı" end
    if delta > 0 then i = i - 1 end
  end
  local function index(j)
    if wrap then return (j - 1) % n + 1 end
    return math.max(1, math.min(n, j))
  end
  i = index(i + delta)
  return dir .. files[i].name, i .. "/" .. n, dir .. files[index(i - 1)].name, dir .. files[index(i + 1)].name
end

function M.move(s, delta, wrap, extensions, done)
  if s.closed or s.dead then return end
  s.delta = (s.delta or 0) + delta
  if s.scanning then return end
  local id, step = s.last_id, s.delta
  s.delta, s.scanning = 0, true
  local dir, name = s.path:match("^(.*[/])([^/]+)$")
  local work = vim.uv.new_work(scan, vim.schedule_wrap(function(path, label, prev, next_path)
    if s.closed or s.dead or s.last_id ~= id then return end
    s.scanning = nil
    if path then done(path, label, prev, next_path)
    elseif step ~= 0 then vim.notify("nvgui image: " .. label, vim.log.levels.WARN) end
    if s.delta ~= 0 then M.move(s, 0, wrap, extensions, done) end
  end))
  work:queue(dir, name, step, wrap, " " .. table.concat(vim.tbl_keys(extensions), " ") .. " ")
end

return M
