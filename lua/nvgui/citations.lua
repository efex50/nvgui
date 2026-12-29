-- PDF seçimini Markdown/Typst/LaTeX buffer'ına alıntı olarak aktarır. Kaynak anahtarı yalnızca kanıtla verilir.
local M = {}
local api, uv = vim.api, vim.uv

local MAX_BIB = 8 * 1024 * 1024
local KINDS = { markdown = "markdown", typst = "typst", tex = "tex", plaintex = "tex" }
local EXTS = { md = "markdown", markdown = "markdown", typ = "typst", tex = "tex" }

local function warn(msg)
  vim.notify("nvgui pdf: " .. msg, vim.log.levels.WARN)
end

-- ---------------------------------------------------------------- BibTeX ----

local function skip_space(s, i)
  return s:find("%S", i) or #s + 1
end

--- `{...}` ya da `(...)` sonunu bulur; iç içe süslü parantez ve `\{` kaçışı sayılır.
local function closing(s, i, close, budget)
  local depth, quoted = 0, false
  local j = i
  while true do
    local prev = j
    j = s:find('[\\{}%)"]', j)
    if not j then
      if budget then
        budget.left = budget.left - math.max(0, #s - prev + 1)
        if budget.left < 0 then return nil, true end
      end
      return
    end
    if budget then
      budget.left = budget.left - (j - prev + 1)
      if budget.left < 0 then return nil, true end
    end
    local c = s:sub(j, j)
    if c == "\\" then
      j = j + 1
    elseif c == "{" then
      depth = depth + 1
    elseif c == "}" then
      if depth == 0 then
        if close == "}" and not quoted then return j end
      else
        depth = depth - 1
      end
    elseif c == ")" and close == ")" and depth == 0 and not quoted then
      return j
    elseif c == '"' and close ~= '"' and depth == 0 then
      quoted = not quoted
    elseif c == '"' and close == '"' and depth == 0 then
      return j
    end
    j = j + 1
  end
end

local function value(s, i, strings)
  local out = {}
  while true do
    i = skip_space(s, i)
    local c = s:sub(i, i)
    if c == "{" or c == '"' then
      local j = closing(s, i + 1, c == "{" and "}" or '"')
      if not j then return nil end
      out[#out + 1] = s:sub(i + 1, j - 1)
      i = j + 1
    else
      local word = s:match("^[^%s,#{}()\"=]+", i)
      if not word then return nil end
      out[#out + 1] = strings[word:lower()] or word
      i = i + #word
    end
    i = skip_space(s, i)
    if s:sub(i, i) ~= "#" then return table.concat(out), i end
    i = i + 1
  end
end

--- BibTeX metnini `{ { type, key, fields } }` listesine çevirir. Bozuk kayıt atlanır.
function M.parse(text, strings)
  local entries = {}
  strings = strings or {}
  local budget = { left = math.max(65536, 4 * #text) }
  local pos = 1
  while true do
    local at = text:find("@", pos, true)
    if not at then break end
    -- `%` ile başlayan satır yorumdur.
    local line_start = at
    while line_start > 1 and text:sub(line_start - 1, line_start - 1) ~= "\n" do line_start = line_start - 1 end
    local kind, open = text:match("^(%a+)%s*()", at + 1)
    pos = at + 1
    local c = open and text:sub(open, open)
    if not text:sub(line_start, at - 1):match("^%s*%%") and (c == "{" or c == "(") then
      local close = c == "{" and "}" or ")"
      local stop, exhausted = closing(text, open + 1, close, budget)
      if exhausted then break end
      if stop then
        kind = kind:lower()
        local body = text:sub(open + 1, stop - 1)
        pos = stop + 1
        if kind == "string" then
          local name, i = body:match("^%s*([^%s=]+)%s*=()")
          if name then
            local v = value(body, i, strings)
            if v then strings[name:lower()] = v end
          end
        elseif kind ~= "comment" and kind ~= "preamble" then
          local key, i = body:match("^%s*([^%s,]+)%s*,()")
          if key then
            local fields = {}
            while i do
              local name, j = body:match("^[%s,]*([%w_%-:.]+)%s*=()", i)
              if not name then break end
              local v
              v, i = value(body, j, strings)
              if not v then break end
              fields[name:lower()] = v
            end
            entries[#entries + 1] = { type = kind, key = key, fields = fields }
          end
        end
      end
    end
  end
  return entries
end

local ACCENTS = {
  c = { c = "ç", C = "Ç", s = "ş", S = "Ş" },
  u = { g = "ğ", G = "Ğ" },
  [".{"] = {},
  ["."] = { I = "İ" },
  ['"'] = { o = "ö", O = "Ö", u = "ü", U = "Ü", a = "ä", A = "Ä", e = "ë", i = "ï" },
  ["'"] = { a = "á", e = "é", i = "í", o = "ó", u = "ú", c = "ć", n = "ń", E = "É" },
  ["`"] = { a = "à", e = "è", i = "ì", o = "ò", u = "ù" },
  ["^"] = { a = "â", e = "ê", i = "î", o = "ô", u = "û", A = "Â", I = "Î", U = "Û" },
  ["~"] = { n = "ñ", a = "ã", o = "õ" },
}

--- LaTeX aksanlarını ve süslü parantezleri çözer.
function M.plain(s)
  s = s:gsub("\\i(%A)", "i%1"):gsub("\\i$", "i")
  s = s:gsub("\\([cu\"'`%^~%.])%s*{?(%a)}?", function(a, l)
    return (ACCENTS[a] and ACCENTS[a][l]) or l
  end)
  s = s:gsub("\\([&%%$#_])", "%1"):gsub("[{}]", ""):gsub("~", " "):gsub("%s+", " ")
  return vim.trim(s)
end

local function normalize_title(s)
  s = vim.fn.tolower((M.plain(s):gsub("İ", "i")))
  -- `%p` yalnız ASCII: tipografik tire ve tırnaklar ayrıca atılır.
  for _, mark in ipairs({ "—", "–", "‐", "‘", "’", "“", "”", "…" }) do s = s:gsub(mark, " ") end
  s = s:gsub("[%p%s]+", " ")
  return vim.trim(s)
end

local function normalize_doi(s)
  s = vim.trim(M.plain(s):lower())
  s = s:gsub("^https?://[%w.]*doi%.org/", ""):gsub("^doi:%s*", "")
  return (s:gsub("[%.,;%)%]}>]+$", ""))
end

local function dois_in(text)
  local set = {}
  for doi in text:lower():gmatch("10%.%d%d%d%d%d?%d?%d?%d?%d?/[^%s\"<>]+") do
    set[normalize_doi(doi)] = true
  end
  return set
end

local function absolute(base, path)
  if path:sub(1, 1) ~= "/" then path = base .. "/" .. path end
  return vim.fs.normalize(path, { expand_env = false })
end

local function real(path)
  return uv.fs_realpath(path) or path
end

--- Zotero/JabRef `file` alanı: `açıklama:yol:tür;...` ya da düz yol.
local function file_matches(field, base, pdf)
  local want = real(pdf)
  for part in vim.gsplit(field, ";", { plain = true }) do
    local candidates = { part }
    for _, piece in ipairs(vim.split(part, ":", { plain = true })) do candidates[#candidates + 1] = piece end
    for _, c in ipairs(candidates) do
      c = vim.trim((c:gsub("\\([:;_&])", "%1")))
      if c:lower():match("%.pdf$") and real(absolute(base, c)) == want then return true end
    end
  end
  return false
end

--- En güçlü kanıt düzeyindeki eşleşmeler: dosya yolu, DOI, sonra tam başlık.
function M.match(entries, pdf, title, info)
  local dois = dois_in(info or "")
  local want = normalize_title(title or "")
  local by_file, by_doi, by_title = {}, {}, {}
  for _, e in ipairs(entries) do
    local f = e.fields
    if f.file and file_matches(f.file, e.dir, pdf) then by_file[#by_file + 1] = e end
    if f.doi and dois[normalize_doi(f.doi)] then by_doi[#by_doi + 1] = e end
    if want ~= "" and f.title and normalize_title(f.title) == want then by_title[#by_title + 1] = e end
  end
  if #by_file > 0 then return by_file end
  if #by_doi > 0 then return by_doi end
  return by_title
end

-- ------------------------------------------------------------- kaynaklar ----

local function read(path)
  local stat = uv.fs_stat(path)
  if not stat or stat.type ~= "file" then return end
  if stat.size > MAX_BIB then
    warn("BibTeX dosyası çok büyük: " .. vim.fs.basename(path))
    return
  end
  local f = io.open(path, "rb")
  if not f then return end
  local raw = f:read("*a")
  f:close()
  return raw
end

local function unquote(s)
  s = vim.trim(s)
  return (s:match('^"(.*)"$') or s:match("^'(.*)'$") or s)
end

local function declared(lines, ft)
  local out = {}
  local text = table.concat(lines, "\n")
  if ft == "typst" then
    for args in text:gmatch("#bibliography%s*(%b())") do
      for p in args:gmatch('"([^"]+%.bib)"') do out[#out + 1] = p end
    end
  elseif ft == "markdown" and lines[1] == "---" then
    local collecting = false
    for i = 2, #lines do
      local line = lines[i]
      if line == "---" or line == "..." then break end
      local rest = line:match("^bibliography:%s*(.-)%s*$")
      if rest then
        collecting = rest == ""
        local list = rest:match("^%[(.*)%]$")
        for _, p in ipairs(list and vim.split(list, ",") or { rest }) do
          if unquote(p) ~= "" then out[#out + 1] = unquote(p) end
        end
      elseif collecting then
        local item = line:match("^%s*%-%s+(.-)%s*$")
        if item then out[#out + 1] = unquote(item) else collecting = false end
      end
    end
  end
  return out
end

--- Hedef buffer için .bib kayıtları: bildirilenler, dizin ve proje köküne kadar üst dizinler.
function M.entries(target, ft)
  local name = api.nvim_buf_get_name(target)
  local dir = name ~= "" and vim.fs.dirname(name) or vim.fn.getcwd()
  local root = vim.fs.root(dir, { ".git", ".hg", "typst.toml", ".latexmkrc", "_quarto.yml" })
  local home = uv.os_homedir()
  local files, seen = {}, {}
  local function add(path)
    path = real(path)
    if not seen[path] then
      seen[path] = true
      files[#files + 1] = path
    end
  end
  for _, p in ipairs(declared(api.nvim_buf_get_lines(target, 0, -1, false), ft)) do
    if p:lower():match("%.bib$") then
      -- Typst'te `/` ile başlayan yol proje köküne göredir.
      if ft == "typst" and p:sub(1, 1) == "/" and not uv.fs_stat(p) then p = (root or dir) .. p end
      add(absolute(dir, p))
    end
  end
  local cur = dir
  for _ = 1, 16 do
    local found = {}
    local req = uv.fs_scandir(cur)
    while req do
      local n = uv.fs_scandir_next(req)
      if not n then break end
      if n:lower():match("%.bib$") then found[#found + 1] = cur .. "/" .. n end
    end
    table.sort(found)
    for _, p in ipairs(found) do add(p) end
    -- Kök belli değilse ev dizini ve üstü taranmaz.
    local parent = vim.fs.dirname(cur)
    if cur == root or cur == home or parent == cur or (not root and parent == home) then break end
    cur = parent
  end
  local out, keys, strings = {}, {}, {}
  for _, path in ipairs(files) do
    local raw = read(path)
    if raw then
      for _, e in ipairs(M.parse(raw, strings)) do
        if not keys[e.key] then
          keys[e.key] = true
          e.dir = vim.fs.dirname(path)
          out[#out + 1] = e
        end
      end
    end
  end
  return out
end

-- ----------------------------------------------------------------- biçim ----

--- Satır sonu tirelemesini birleştirir, satırları akıtır.
function M.flow(text)
  text = text:gsub("\r\n?", "\n")
  -- PDFium satır sonu tiresini U+0002 olarak verir; U+00AD yumuşak tiredir.
  text = text:gsub("\2%s*", ""):gsub("\194\173%s*", ""):gsub("\239\191\190%s*", "")
  text = text:gsub("([^%s%-])%-[ \t]*\n[ \t]*([%z\1-\127\194-\244][\128-\191]*)", function(a, b)
    if vim.fn.toupper(b) ~= b then return a .. b end
    return a .. "-" .. b
  end)
  return vim.trim((text:gsub("[%s%c]+", " ")))
end

local function relative(from_dir, to)
  local a = vim.split(from_dir, "/", { trimempty = true })
  local b = vim.split(to, "/", { trimempty = true })
  local i = 1
  while a[i] and b[i] and a[i] == b[i] and i < #b do i = i + 1 end
  local out = {}
  for _ = i, #a do out[#out + 1] = ".." end
  for j = i, #b do out[#out + 1] = b[j] end
  return table.concat(out, "/")
end

local function url(path)
  return (path:gsub('[%s%%#%?<>()%[%]"\'`\\]', function(c) return string.format("%%%02X", c:byte()) end))
end

local function md(s)
  return (s:gsub("[\\`%*_%[%]<>]", "\\%0"))
end

local function md_start(s)
  s = md(s)
  s = s:gsub("^([#%-%+=|])", "\\%1")
  return (s:gsub("^(%d+)([%.%)])", "%1\\%2"))
end

local function typ(s)
  s = s:gsub("[\\#%$%*_`<>@%[%]~/]", "\\%0")
  return (s:gsub("^([=%-%+])", "\\%1"))
end

local TEX = {
  ["\\"] = "\\textbackslash{}", ["{"] = "\\{", ["}"] = "\\}", ["$"] = "\\$", ["&"] = "\\&",
  ["#"] = "\\#", ["%"] = "\\%", ["_"] = "\\_", ["^"] = "\\textasciicircum{}", ["~"] = "\\textasciitilde{}",
}
local function tex(s)
  return (s:gsub("[\\{}%$&#%%_%^~]", TEX))
end

--- Alıntının satırları. `key` yoksa yalnız dosya bağlantısı yazılır.
function M.format(ft, o)
  local text = M.flow(o.text)
  local page = "s. " .. o.page
  if ft == "markdown" then
    local by = o.key and ("[@" .. o.key .. ", " .. page .. "]")
      or ("[" .. md(o.name) .. ", " .. page .. "](" .. url(o.path) .. "#page=" .. o.page .. ")")
    return { "> " .. md_start(text), "", "— " .. by }
  elseif ft == "typst" then
    local by = o.key and ("@" .. o.key .. "[" .. page .. "]")
    if o.key and not o.key:match("^[%w_%-:.]*[%w_]$") then by = "#cite(label(\"" .. o.key .. "\"), supplement: [" .. page .. "])" end
    by = by or ('#link("' .. url(o.path) .. "#page=" .. o.page .. '")[' .. typ(o.name) .. ", " .. page .. "]")
    return { "#quote(block: true, attribution: [" .. by .. "])[" .. typ(text) .. "]" }
  end
  local by = o.key and ("\\cite[s.~" .. o.page .. "]{" .. o.key .. "}")
    or ("\\href{" .. url(o.path):gsub("%%", "\\%%") .. "\\#page=" .. o.page .. "}{" .. tex(o.name) .. ", s.~" .. o.page .. "}")
  return { "\\begin{quote}", tex(text), "", "\\hfill--- " .. by, "\\end{quote}" }
end

-- ----------------------------------------------------------------- akış ----

local function filetype(buf)
  local ft = KINDS[vim.bo[buf].filetype]
  if ft then return ft end
  return EXTS[(api.nvim_buf_get_name(buf):match("%.([%a]+)$") or ""):lower()]
end

--- Aday hedefler, son kullanılan önce.
function M.targets()
  local out = {}
  for _, info in ipairs(vim.fn.getbufinfo({ buflisted = 1 })) do
    local buf = info.bufnr
    if info.loaded == 1 and vim.bo[buf].buftype == "" and vim.bo[buf].modifiable and filetype(buf) then
      out[#out + 1] = info
    end
  end
  table.sort(out, function(a, b)
    if a.lastused ~= b.lastused then return a.lastused > b.lastused end
    return a.bufnr > b.bufnr
  end)
  return vim.tbl_map(function(i) return i.bufnr end, out)
end

local function put(buf, lines)
  local win = vim.fn.win_findbuf(buf)[1]
  local row = win and api.nvim_win_get_cursor(win)[1] or api.nvim_buf_get_mark(buf, '"')[1]
  local count = api.nvim_buf_line_count(buf)
  row = math.max(1, math.min(row, count))
  local function line(n) return api.nvim_buf_get_lines(buf, n - 1, n, false)[1] or "" end
  local empty = line(row) == ""
  local block = vim.list_slice(lines)
  if not empty or (row > 1 and line(row - 1) ~= "") then table.insert(block, 1, "") end
  if row < count and line(row + 1) ~= "" then block[#block + 1] = "" end
  local from = empty and row - 1 or row
  -- Önceki düzenlemeyle aynı geri alma adımına katılmasın.
  api.nvim_buf_call(buf, function() vim.bo[buf].undolevels = vim.bo[buf].undolevels end)
  api.nvim_buf_set_lines(buf, from, row, false, block)
  if win then api.nvim_win_set_cursor(win, { from + #block, 0 }) end
end

--- `s`: PDF oturumu, `req`: `{ selection, manual, request }`.
function M.insert(s, req)
  local sel = req.selection
  local function fresh()
    return not s.closed and s.cite_id == req.request
  end
  local function with_target(buf)
    local ft = filetype(buf)
    local function finish(entry)
      if not fresh() or not api.nvim_buf_is_valid(buf) then return end
      local name = api.nvim_buf_get_name(buf)
      local path = name ~= "" and relative(vim.fs.dirname(name), s.path) or s.path
      local title = vim.trim((s.meta and s.meta.title or ""):gsub("%c", " "))
      put(buf, M.format(ft, {
        text = sel.text,
        page = sel.page,
        path = path,
        name = title ~= "" and title or vim.fn.fnamemodify(s.path, ":t:r"),
        key = entry and entry.key,
      }))
      vim.notify("nvgui pdf: alıntı eklendi" .. (entry and (" (@" .. entry.key .. ")") or " (dosya bağlantısı)"))
    end
    local entries = M.entries(buf, ft)
    local found = req.manual and entries or M.match(entries, s.path, s.meta and s.meta.title, s.info)
    if #found == 0 then
      if req.manual then return warn("BibTeX kaydı bulunamadı") end
      return finish(nil)
    end
    if #found == 1 and not req.manual then return finish(found[1]) end
    vim.ui.select(found, {
      prompt = "Kaynak:",
      format_item = function(e)
        local f = e.fields
        return e.key .. " — " .. M.plain(f.title or "(başlıksız)") .. (f.year and (" (" .. f.year .. ")") or "")
      end,
    }, function(choice)
      if choice then finish(choice) end
    end)
  end
  local targets = M.targets()
  if #targets == 0 then return warn("Açık Markdown, Typst ya da LaTeX dosyası yok") end
  if #targets == 1 then return with_target(targets[1]) end
  vim.ui.select(targets, {
    prompt = "Alıntı hedefi:",
    format_item = function(b)
      local n = api.nvim_buf_get_name(b)
      return n == "" and ("[adsız " .. b .. "]") or vim.fn.fnamemodify(n, ":~:.")
    end,
  }, function(choice)
    if choice and fresh() and api.nvim_buf_is_valid(choice) then with_target(choice) end
  end)
end

return M
