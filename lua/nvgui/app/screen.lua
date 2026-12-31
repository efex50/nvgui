-- Kompozisyon, yer tutucu kodlama, stil çözümleme ve fark tabanlı ANSI çizici.
local M = {}

local floor = math.floor
local max = math.max
local min = math.min

local function utf8_encode(cp)
  if cp < 0x80 then
    return string.char(cp)
  elseif cp < 0x800 then
    return string.char(0xC0 + floor(cp / 64), 0x80 + (cp % 64))
  elseif cp < 0x10000 then
    return string.char(
      0xE0 + floor(cp / 4096),
      0x80 + (floor(cp / 64) % 64),
      0x80 + (cp % 64)
    )
  else
    return string.char(
      0xF0 + floor(cp / 262144),
      0x80 + (floor(cp / 4096) % 64),
      0x80 + (floor(cp / 64) % 64),
      0x80 + (cp % 64)
    )
  end
end

local PH_PREFIX = utf8_encode(0x10EEEE)
local D_STR = {}
for n = 0, 111 do
  D_STR[n] = utf8_encode(0x0300 + n)
end

local REPLACEMENT = utf8_encode(0xFFFD)

local BORDERS = {
  single = { tl = "┌", h = "─", tr = "┐", v = "│", bl = "└", br = "┘" },
  rounded = { tl = "╭", h = "─", tr = "╮", v = "│", bl = "╰", br = "╯" },
}

--- Yüzey yer tutucu hücresi: U+10EEEE, D(id), D(satır), D(sütun div 112), D(sütun mod 112).
function M.placeholder(id, row, col)
  if id < 1 or id > 111 or row < 0 or row >= 112 or col < 0 or col >= 112 * 112 then
    return nil
  end
  return PH_PREFIX .. D_STR[id] .. D_STR[row] .. D_STR[floor(col / 112)] .. D_STR[col % 112]
end

local function decode_next_utf8(s, pos)
  local b1 = s:byte(pos)
  if b1 < 0x80 then
    return b1, 1
  elseif b1 >= 0xC2 and b1 <= 0xDF then
    local b2 = s:byte(pos + 1)
    if b2 and b2 >= 0x80 and b2 <= 0xBF then
      return (b1 - 0xC0) * 64 + (b2 - 0x80), 2
    end
  elseif b1 >= 0xE0 and b1 <= 0xEF then
    local b2, b3 = s:byte(pos + 1, pos + 2)
    if b2 and b3 and b2 >= 0x80 and b2 <= 0xBF and b3 >= 0x80 and b3 <= 0xBF then
      local cp = (b1 - 0xE0) * 4096 + (b2 - 0x80) * 64 + (b3 - 0x80)
      if cp >= 0x800 and (cp < 0xD800 or cp > 0xDFFF) then
        return cp, 3
      end
    end
  elseif b1 >= 0xF0 and b1 <= 0xF4 then
    local b2, b3, b4 = s:byte(pos + 1, pos + 3)
    if b2 and b3 and b4 and b2 >= 0x80 and b2 <= 0xBF and b3 >= 0x80 and b3 <= 0xBF and b4 >= 0x80 and b4 <= 0xBF then
      local cp = (b1 - 0xF0) * 262144 + (b2 - 0x80) * 4096 + (b3 - 0x80) * 64 + (b4 - 0x80)
      if cp >= 0x10000 and cp <= 0x10FFFF then
        return cp, 4
      end
    end
  end
  return nil, 1
end

--- Denetim karakterlerini (ESC dahil), geçersiz UTF-8 baytlarını ve U+10EEEE'yi zararsızlaştırır.
function M.sanitize_text(raw)
  local s = tostring(raw or "")
  if s == "" then
    return ""
  end
  -- Hızlı yol: yalnız yazdırılabilir ASCII.
  if not s:find("[%z\1-\31\127-\255]") then
    return s
  end
  local out = {}
  local pos = 1
  local len = #s
  while pos <= len do
    local cp, used = decode_next_utf8(s, pos)
    if not cp then
      out[#out + 1] = REPLACEMENT
    elseif cp < 0x20 or (cp >= 0x7F and cp <= 0x9F) or cp == 0x2028 or cp == 0x2029 then
      out[#out + 1] = " "
    elseif cp == 0x10EEEE then
      out[#out + 1] = REPLACEMENT
    else
      out[#out + 1] = s:sub(pos, pos + used - 1)
    end
    pos = pos + used
  end
  return table.concat(out)
end

--- Zararsızlaştırılmış metni `{ ch = string, width = 1 | 2 }` küme dizisine böler.
function M.split_clusters(raw)
  local clean = M.sanitize_text(raw)
  if clean == "" then
    return {}
  end
  local clusters = {}
  if not clean:find("[\128-\255]") then
    for i = 1, #clean do
      clusters[i] = { ch = clean:sub(i, i), width = 1 }
    end
    return clusters
  end
  local parts = vim.fn.split(clean, "\\zs")
  for i = 1, #parts do
    local ch = parts[i]
    if ch ~= "" then
      local w = vim.api.nvim_strwidth(ch)
      if w > 2 then
        -- Tek başına ZWJ gibi biçim karakterleri genişlik bozmasın.
        clusters[#clusters + 1] = { ch = " ", width = 1 }
      elseif w == 2 then
        clusters[#clusters + 1] = { ch = ch, width = 2 }
      else
        -- Başta tek başına duran birleşen işaret önceki hücreyi yutmasın.
        if ch:byte(1) >= 0x80 and vim.fn.strdisplaywidth("a" .. ch) == 1 then
          clusters[#clusters + 1] = { ch = " " .. ch, width = 1 }
        else
          clusters[#clusters + 1] = { ch = ch, width = 1 }
        end
      end
    end
  end
  return clusters
end

local function parse_hex_color(v)
  if type(v) ~= "string" then
    return nil
  end
  local r, g, b = v:match("^#(%x%x)(%x%x)(%x%x)$")
  if not r then
    return nil
  end
  return string.format("#%s%s%s", r:lower(), g:lower(), b:lower())
end

local function hex_to_rgb_params(hex)
  local r = tonumber(hex:sub(2, 3), 16)
  local g = tonumber(hex:sub(4, 5), 16)
  local b = tonumber(hex:sub(6, 7), 16)
  return r, g, b
end

local function build_sgr(st)
  if not st then
    return ""
  end
  local parts = {}
  if st.bold then
    parts[#parts + 1] = "1"
  end
  if st.italic then
    parts[#parts + 1] = "3"
  end
  if st.underline then
    parts[#parts + 1] = "4"
  end
  if st.reverse then
    parts[#parts + 1] = "7"
  end
  if st.fg then
    local r, g, b = hex_to_rgb_params(st.fg)
    parts[#parts + 1] = string.format("38;2;%d;%d;%d", r, g, b)
  end
  if st.bg then
    local r, g, b = hex_to_rgb_params(st.bg)
    parts[#parts + 1] = string.format("48;2;%d;%d;%d", r, g, b)
  end
  if #parts == 0 then
    return ""
  end
  return "\27[0;" .. table.concat(parts, ";") .. "m"
end

local function make_style_resolver()
  local hl_cache = {}
  local sgr_to_id = { [""] = 1 }
  local id_to_sgr = { [1] = "" }

  local function resolve_hl(name)
    local cached = hl_cache[name]
    if cached ~= nil then
      return cached ~= false and cached or nil
    end
    local ok, hl = pcall(vim.api.nvim_get_hl, 0, { name = name, link = false })
    if not ok or type(hl) ~= "table" then
      hl_cache[name] = false
      return nil
    end
    local st = {
      fg = type(hl.fg) == "number" and string.format("#%06x", hl.fg) or nil,
      bg = type(hl.bg) == "number" and string.format("#%06x", hl.bg) or nil,
      bold = hl.bold == true,
      italic = hl.italic == true,
      underline = hl.underline == true,
      reverse = hl.reverse == true,
    }
    hl_cache[name] = st
    return st
  end

  local function resolve_bg(win_bg)
    if type(win_bg) == "string" then
      local hex = parse_hex_color(win_bg)
      if hex then
        return hex
      end
      local hl = resolve_hl(win_bg)
      return hl and hl.bg or nil
    elseif type(win_bg) == "table" then
      return parse_hex_color(win_bg.bg)
    end
    return nil
  end

  local function intern(style, base_bg)
    local st = nil
    local bg = resolve_bg(base_bg)
    if type(style) == "string" then
      local hl = resolve_hl(style)
      if hl then
        st = {
          fg = hl.fg,
          bg = hl.bg or bg,
          bold = hl.bold,
          italic = hl.italic,
          underline = hl.underline,
          reverse = hl.reverse,
        }
      elseif bg then
        st = { bg = bg }
      end
    elseif type(style) == "table" then
      st = {
        fg = parse_hex_color(style.fg),
        bg = parse_hex_color(style.bg) or bg,
        bold = style.bold == true,
        italic = style.italic == true,
        underline = style.underline == true,
        reverse = style.reverse == true,
      }
    elseif bg then
      st = { bg = bg }
    end

    local sgr = build_sgr(st)
    local id = sgr_to_id[sgr]
    if not id then
      id = #id_to_sgr + 1
      sgr_to_id[sgr] = id
      id_to_sgr[id] = sgr
    end
    return id, sgr
  end

  return intern, id_to_sgr
end

--- Pencere zemininin gerçek rengi; belirlenemezse nil.
function M.background(win_bg)
  local group = type(win_bg) == "string" and win_bg or nil
  local hex = parse_hex_color(type(win_bg) == "table" and win_bg.bg or group)
  if hex then
    return hex
  end
  for _, name in ipairs({ group or "Normal", "Normal" }) do
    local ok, hl = pcall(vim.api.nvim_get_hl, 0, { name = name, link = false })
    if ok and type(hl.bg) == "number" then
      return string.format("#%06x", hl.bg)
    end
  end
  return nil
end

local Screen = {}
Screen.__index = Screen

function M.new(rows, cols, mouse)
  return setmetatable({
    rows = max(1, floor(tonumber(rows) or 1)),
    cols = max(1, floor(tonumber(cols) or 1)),
    mouse = mouse ~= false,
    _initialized = false,
    _force_full = true,
    _prev = nil,
    _hit = nil,
  }, Screen)
end

function Screen:set_size(rows, cols)
  local r = max(1, floor(tonumber(rows) or 1))
  local c = max(1, floor(tonumber(cols) or 1))
  if r ~= self.rows or c ~= self.cols then
    self.rows = r
    self.cols = c
    self._prev = nil
    self._force_full = true
    return true
  end
  return false
end

function Screen:invalidate_frame()
  self._force_full = true
end

function Screen:hit_test(row, col)
  local hit = self._hit
  if not hit or row < 0 or row >= self.rows or col < 0 or col >= self.cols then
    return nil
  end
  return hit[row * self.cols + col + 1]
end

local function intersect_rect(r0, c0, r1, c1, cr0, cc0, cr1, cc1)
  local ar0 = max(r0, cr0)
  local ac0 = max(c0, cc0)
  local ar1 = min(r1, cr1)
  local ac1 = min(c1, cc1)
  if ar0 > ar1 or ac0 > ac1 then
    return nil
  end
  return ar0, ac0, ar1, ac1
end

local function sort_children(children)
  local list = {}
  for i = 1, #children do
    local ch = children[i]
    if not ch.hidden and not ch._closed and not ch._removed then
      list[#list + 1] = ch
    end
  end
  table.sort(list, function(a, b)
    local za = a.z or 0
    local zb = b.z or 0
    if za ~= zb then
      return za < zb
    end
    return (a._order or 0) < (b._order or 0)
  end)
  return list
end

function Screen:compose(root, focused, gui_active)
  local rows, cols = self.rows, self.cols
  local total = rows * cols
  local intern_style, id_to_sgr = make_style_resolver()

  local ch_buf = {}
  local st_buf = {}
  local w_buf = {}
  local own_buf = {}
  local hit_buf = {}
  local next_layer = 0

  for i = 1, total do
    ch_buf[i] = " "
    st_buf[i] = 1
    w_buf[i] = 1
    own_buf[i] = 0
    hit_buf[i] = root
  end

  local function clear_wide_partner(r, c)
    local idx = r * cols + c + 1
    local w = w_buf[idx]
    local own = own_buf[idx]
    if w == 2 and c + 1 < cols then
      local ridx = idx + 1
      if w_buf[ridx] == 0 and own_buf[ridx] == own then
        ch_buf[ridx] = " "
        w_buf[ridx] = 1
      end
    elseif w == 0 and c > 0 then
      local lidx = idx - 1
      if w_buf[lidx] == 2 and own_buf[lidx] == own then
        ch_buf[lidx] = " "
        w_buf[lidx] = 1
      end
    end
  end

  local function put_cell(r, c, text, style_id, width, layer, hit_win)
    if r < 0 or r >= rows or c < 0 or c >= cols then
      return
    end
    clear_wide_partner(r, c)
    local idx = r * cols + c + 1
    ch_buf[idx] = text
    st_buf[idx] = style_id
    w_buf[idx] = width
    own_buf[idx] = layer
    hit_buf[idx] = hit_win
  end

  local function paint_text_line(sr, start_sc, text, style_id, cr0, cc0, cr1, cc1, layer, hit_win)
    if sr < cr0 or sr > cr1 then
      return
    end
    local clusters = M.split_clusters(text)
    local sc = start_sc
    for i = 1, #clusters do
      local cl = clusters[i]
      if cl.width == 2 then
        if sc >= cc0 and sc + 1 <= cc1 then
          put_cell(sr, sc, cl.ch, style_id, 2, layer, hit_win)
          put_cell(sr, sc + 1, "", style_id, 0, layer, hit_win)
        elseif sc >= cc0 and sc <= cc1 then
          put_cell(sr, sc, " ", style_id, 1, layer, hit_win)
        elseif sc + 1 >= cc0 and sc + 1 <= cc1 then
          put_cell(sr, sc + 1, " ", style_id, 1, layer, hit_win)
        end
        sc = sc + 2
      else
        if sc >= cc0 and sc <= cc1 then
          put_cell(sr, sc, cl.ch, style_id, 1, layer, hit_win)
        end
        sc = sc + 1
      end
      if sc > cc1 then
        break
      end
    end
  end

  local focused_cursor = nil

  local function paint_surface(surf, parent_win, p_ir, p_ic, cr0, cc0, cr1, cc1)
    local sr0 = p_ir + surf.row
    local sc0 = p_ic + surf.col
    local sr1 = sr0 + surf.rows - 1
    local sc1 = sc0 + surf.cols - 1
    local vr0, vc0, vr1, vc1 = intersect_rect(sr0, sc0, sr1, sc1, cr0, cc0, cr1, cc1)
    if not vr0 then
      return
    end

    next_layer = next_layer + 1
    local layer = next_layer
    local src_buf = gui_active and surf:_source_buf() or nil
    local use_ph = src_buf ~= nil and surf.id ~= nil and surf.id >= 1 and surf.id <= 111
      and surf.rows >= 1 and surf.cols >= 1
    local bg_id = intern_style(nil, parent_win.bg)

    if use_ph then
      for r = vr0, vr1 do
        local lr = r - sr0
        for c = vc0, vc1 do
          local lc = c - sc0
          local ph = M.placeholder(surf.id, lr, lc)
          if ph then
            put_cell(r, c, ph, bg_id, 1, layer, parent_win)
          else
            put_cell(r, c, " ", bg_id, 1, layer, parent_win)
          end
        end
      end
    else
      for r = vr0, vr1 do
        for c = vc0, vc1 do
          put_cell(r, c, " ", bg_id, 1, layer, parent_win)
        end
      end
      local alt = surf.alt
      if type(alt) == "string" and alt ~= "" and surf.rows > 0 and surf.cols > 0 then
        local lines = vim.split(alt, "\n", { plain = true })
        local start_r = sr0 + floor((surf.rows - #lines) / 2)
        for i = 1, #lines do
          local line = lines[i]
          local clusters = M.split_clusters(line)
          local lw = 0
          for k = 1, #clusters do
            lw = lw + clusters[k].width
          end
          local start_c = sc0 + floor((surf.cols - lw) / 2)
          paint_text_line(start_r + i - 1, start_c, line, bg_id, vr0, vc0, vr1, vc1, layer, parent_win)
        end
      end
    end
  end

  local function paint_window(win, p_ir, p_ic, cr0, cc0, cr1, cc1)
    local wr0 = p_ir + win.row
    local wc0 = p_ic + win.col
    local wr1 = wr0 + win.rows - 1
    local wc1 = wc0 + win.cols - 1
    local vr0, vc0, vr1, vc1 = intersect_rect(wr0, wc0, wr1, wc1, cr0, cc0, cr1, cc1)
    if not vr0 then
      return
    end

    next_layer = next_layer + 1
    local layer = next_layer
    local base_id = intern_style(nil, win.bg)

    -- Pencere opaktır: kendi boşlukları dahil altındaki her şeyi örter.
    for r = vr0, vr1 do
      for c = vc0, vc1 do
        put_cell(r, c, " ", base_id, 1, layer, win)
      end
    end

    local b = win.border and BORDERS[win.border] or nil
    if b then
      local style_id = base_id
      for c = wc0, wc1 do
        if c >= vc0 and c <= vc1 then
          if wr0 >= vr0 and wr0 <= vr1 then
            local ch = (c == wc0) and b.tl or ((c == wc1) and b.tr or b.h)
            put_cell(wr0, c, ch, style_id, 1, layer, win)
          end
          if wr1 > wr0 and wr1 >= vr0 and wr1 <= vr1 then
            local ch = (c == wc0) and b.bl or ((c == wc1) and b.br or b.h)
            put_cell(wr1, c, ch, style_id, 1, layer, win)
          end
        end
      end
      for r = wr0 + 1, wr1 - 1 do
        if r >= vr0 and r <= vr1 then
          if wc0 >= vc0 and wc0 <= vc1 then
            put_cell(r, wc0, b.v, style_id, 1, layer, win)
          end
          if wc1 > wc0 and wc1 >= vc0 and wc1 <= vc1 then
            put_cell(r, wc1, b.v, style_id, 1, layer, win)
          end
        end
      end
      if type(win.title) == "string" and win.title ~= "" and wr0 >= vr0 and wr0 <= vr1 and win.cols >= 3 then
        local t_min = max(wc0 + 1, vc0)
        local t_max = min(wc1 - 1, vc1)
        if t_min <= t_max then
          local label = win.cols >= 5 and (" " .. win.title .. " ") or win.title
          paint_text_line(wr0, wc0 + 1, label, style_id, wr0, t_min, wr0, t_max, layer, win)
        end
      end
    end

    local inset = b and 1 or 0
    local ir0 = wr0 + inset
    local ic0 = wc0 + inset
    local inner_rows, inner_cols = win:size()
    local ir1 = ir0 + inner_rows - 1
    local ic1 = ic0 + inner_cols - 1
    local iv0, jv0, iv1, jv1 = intersect_rect(ir0, ic0, ir1, ic1, vr0, vc0, vr1, vc1)

    if iv0 then
      win._abs_inner_row = ir0
      win._abs_inner_col = ic0

      local cells = win._cells
      local style_cache = {}
      local function cell_style_id(raw_style)
        if raw_style == nil then
          return base_id
        end
        local sid = style_cache[raw_style]
        if not sid then
          sid = intern_style(raw_style, win.bg)
          style_cache[raw_style] = sid
        end
        return sid
      end

      for r = iv0, iv1 do
        local lr = r - ir0
        local row_cells = cells[lr + 1]
        if row_cells then
          for lc = 0, inner_cols - 1 do
            local cell = row_cells[lc + 1]
            if cell then
              local sc = ic0 + lc
              local sid = cell_style_id(cell.style)
              if cell.width == 2 then
                if sc >= jv0 and sc + 1 <= jv1 then
                  put_cell(r, sc, cell.ch, sid, 2, layer, win)
                  put_cell(r, sc + 1, "", sid, 0, layer, win)
                elseif sc >= jv0 and sc <= jv1 then
                  put_cell(r, sc, " ", sid, 1, layer, win)
                elseif sc + 1 >= jv0 and sc + 1 <= jv1 then
                  put_cell(r, sc + 1, " ", sid, 1, layer, win)
                end
              elseif cell.width == 1 then
                if sc >= jv0 and sc <= jv1 then
                  put_cell(r, sc, cell.ch, sid, 1, layer, win)
                end
              end
            end
          end
        end
      end

      if focused == win and win._show_cursor then
        local cr = ir0 + win._cursor_row
        local cc = ic0 + win._cursor_col
        if cr >= iv0 and cr <= iv1 and cc >= jv0 and cc <= jv1 then
          focused_cursor = { row = cr, col = cc, layer = layer }
        end
      end

      local children = sort_children(win._children)
      for i = 1, #children do
        local child = children[i]
        if child._is_surface then
          paint_surface(child, win, ir0, ic0, iv0, jv0, iv1, jv1)
        else
          paint_window(child, ir0, ic0, iv0, jv0, iv1, jv1)
        end
      end
    end
  end

  paint_window(root, 0, 0, 0, 0, rows - 1, cols - 1)

  if focused_cursor then
    local idx = focused_cursor.row * cols + focused_cursor.col + 1
    if own_buf[idx] ~= focused_cursor.layer then
      focused_cursor = nil
    end
  end

  local frame = {
    rows = rows,
    cols = cols,
    ch = ch_buf,
    sgr = {},
    w = w_buf,
  }
  for i = 1, total do
    frame.sgr[i] = id_to_sgr[st_buf[i]] or ""
  end

  self._hit = hit_buf
  return frame, focused_cursor
end

function Screen:render(root, focused, gui_active)
  local frame, cursor = self:compose(root, focused, gui_active)
  local prev = self._prev
  local full = self._force_full or not prev or prev.rows ~= frame.rows or prev.cols ~= frame.cols
  local init = not self._initialized
  local parts = { "\27[?2026h" }

  if init then
    self._initialized = true
    parts[#parts + 1] = "\27[?1049h\27[?25l\27[?7l\27[?2004h"
    if self.mouse then
      parts[#parts + 1] = "\27[?1002h\27[?1006h"
    end
    parts[#parts + 1] = "\27[0m\27[2J"
  elseif full then
    parts[#parts + 1] = "\27[?25l\27[?7l\27[0m\27[2J"
  else
    parts[#parts + 1] = "\27[?25l"
  end

  local cur_r, cur_c = -1, -1
  local cur_sgr = ""
  local changed = init or full
  local rows, cols = frame.rows, frame.cols
  local ch_buf, sgr_buf, w_buf = frame.ch, frame.sgr, frame.w
  local p_ch = prev and prev.ch
  local p_sgr = prev and prev.sgr
  local p_w = prev and prev.w

  for r = 0, rows - 1 do
    local base = r * cols
    for c = 0, cols - 1 do
      local idx = base + c + 1
      local w = w_buf[idx]
      if w ~= 0 then
        local ch = ch_buf[idx]
        local sgr = sgr_buf[idx]
        local diff = full
          or p_ch[idx] ~= ch
          or p_sgr[idx] ~= sgr
          or p_w[idx] ~= w
        if not diff and w == 2 and c + 1 < cols then
          local ridx = idx + 1
          diff = p_ch[ridx] ~= ch_buf[ridx] or p_sgr[ridx] ~= sgr_buf[ridx] or p_w[ridx] ~= w_buf[ridx]
        end
        if diff then
          changed = true
          if r ~= cur_r or c ~= cur_c then
            parts[#parts + 1] = string.format("\27[%d;%dH", r + 1, c + 1)
          end
          if sgr ~= cur_sgr then
            parts[#parts + 1] = (sgr == "") and "\27[0m" or sgr
            cur_sgr = sgr
          end
          parts[#parts + 1] = ch
          cur_r = r
          cur_c = c + w
        end
      end
    end
  end

  if cur_sgr ~= "" then
    parts[#parts + 1] = "\27[0m"
  end

  local prev_cursor = self._prev_cursor
  local cursor_changed = (prev_cursor == nil) ~= (cursor == nil)
    or (prev_cursor and cursor and (prev_cursor.row ~= cursor.row or prev_cursor.col ~= cursor.col))
  if cursor then
    if changed or cursor_changed then
      parts[#parts + 1] = string.format("\27[%d;%dH\27[?25h", cursor.row + 1, cursor.col + 1)
      changed = true
    end
  elseif cursor_changed then
    changed = true
  end

  self._prev = frame
  self._prev_cursor = cursor
  self._force_full = false

  if not changed then
    return nil
  end
  parts[#parts + 1] = "\27[?2026l"
  return table.concat(parts)
end

function Screen:teardown_seq()
  if not self._initialized then
    return nil
  end
  self._initialized = false
  self._prev = nil
  local seq = "\27[?2004l\27[?7h\27[?25h\27[0m\27[?1049l"
  if self.mouse then
    seq = "\27[?1002l\27[?1006l" .. seq
  end
  return seq
end

return M
