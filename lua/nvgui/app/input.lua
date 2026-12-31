-- Akışlı terminal girdi çözücüsü (UTF-8, CSI, CSI-u, SS3, SGR fare, bracketed paste).
local bit = bit or require("bit")

local M = {}

local function utf8_seq_len(b)
  if b >= 0xC2 and b <= 0xDF then
    return 2
  elseif b >= 0xE0 and b <= 0xEF then
    return 3
  elseif b >= 0xF0 and b <= 0xF4 then
    return 4
  end
  return nil
end

local function decode_utf8_at(s, pos)
  local b1 = s:byte(pos)
  if not b1 then
    return nil, 0, "eof"
  end
  if b1 < 0x80 then
    return b1, 1, "ok"
  end
  local need = utf8_seq_len(b1)
  if not need then
    return nil, 1, "invalid"
  end
  if pos + need - 1 > #s then
    return nil, 0, "incomplete"
  end
  local cp
  if need == 2 then
    local b2 = s:byte(pos + 1)
    if b2 < 0x80 or b2 > 0xBF then
      return nil, 1, "invalid"
    end
    cp = (b1 - 0xC0) * 64 + (b2 - 0x80)
  elseif need == 3 then
    local b2, b3 = s:byte(pos + 1, pos + 2)
    if b2 < 0x80 or b2 > 0xBF or b3 < 0x80 or b3 > 0xBF then
      return nil, 1, "invalid"
    end
    cp = (b1 - 0xE0) * 4096 + (b2 - 0x80) * 64 + (b3 - 0x80)
    if cp < 0x800 or (cp >= 0xD800 and cp <= 0xDFFF) then
      return nil, 1, "invalid"
    end
  else
    local b2, b3, b4 = s:byte(pos + 1, pos + 3)
    if b2 < 0x80 or b2 > 0xBF or b3 < 0x80 or b3 > 0xBF or b4 < 0x80 or b4 > 0xBF then
      return nil, 1, "invalid"
    end
    cp = (b1 - 0xF0) * 262144 + (b2 - 0x80) * 4096 + (b3 - 0x80) * 64 + (b4 - 0x80)
    if cp < 0x10000 or cp > 0x10FFFF then
      return nil, 1, "invalid"
    end
  end
  return cp, need, "ok"
end

local function utf8_encode(cp)
  if cp < 0x80 then
    return string.char(cp)
  elseif cp < 0x800 then
    return string.char(0xC0 + math.floor(cp / 64), 0x80 + (cp % 64))
  elseif cp < 0x10000 then
    return string.char(
      0xE0 + math.floor(cp / 4096),
      0x80 + (math.floor(cp / 64) % 64),
      0x80 + (cp % 64)
    )
  else
    return string.char(
      0xF0 + math.floor(cp / 262144),
      0x80 + (math.floor(cp / 4096) % 64),
      0x80 + (math.floor(cp / 64) % 64),
      0x80 + (cp % 64)
    )
  end
end

local SPECIAL_ALIASES = {
  space = "Space",
  tab = "Tab",
  cr = "CR",
  enter = "CR",
  ["return"] = "CR",
  esc = "Esc",
  escape = "Esc",
  bs = "BS",
  backspace = "BS",
  del = "Del",
  delete = "Del",
  insert = "Insert",
  ins = "Insert",
  home = "Home",
  ["end"] = "End",
  pageup = "PageUp",
  pagedown = "PageDown",
  up = "Up",
  down = "Down",
  left = "Left",
  right = "Right",
  lt = "<",
  bar = "|",
  bslash = "\\",
}

for i = 1, 12 do
  SPECIAL_ALIASES["f" .. i] = "F" .. i
end

local function is_single_codepoint(s)
  local _, used, status = decode_utf8_at(s, 1)
  return status == "ok" and used == #s
end

local function format_key(base, mods)
  local c = mods and mods.ctrl
  local m = mods and mods.alt
  local s = mods and mods.shift

  if base == "<lt>" then
    base = "<"
  end

  if not c and not m and not s then
    if base == " " then
      return "<Space>"
    elseif base == "\t" then
      return "<Tab>"
    elseif base == "\r" or base == "\n" then
      return "<CR>"
    elseif base == "\27" then
      return "<Esc>"
    elseif base == "\8" or base == "\127" then
      return "<BS>"
    end
    if not is_single_codepoint(base) then
      local canon = SPECIAL_ALIASES[base:lower()]
      if canon then
        return canon == "<" and "<" or ("<" .. canon .. ">")
      end
      return "<" .. base .. ">"
    end
    return base
  end

  local prefix = ""
  if c then
    prefix = prefix .. "C-"
  end
  if m then
    prefix = prefix .. "M-"
  end
  if s then
    prefix = prefix .. "S-"
  end

  local key_name = base
  if base == " " then
    key_name = "Space"
  elseif base == "\t" then
    key_name = "Tab"
  elseif base == "\r" or base == "\n" then
    key_name = "CR"
  elseif base == "\27" then
    key_name = "Esc"
  elseif base == "\8" or base == "\127" then
    key_name = "BS"
  elseif base == "<" then
    key_name = "lt"
  elseif base == "@" and c and not m and not s then
    key_name = "Space"
  elseif not is_single_codepoint(base) then
    key_name = SPECIAL_ALIASES[base:lower()] or base
  elseif c and base:match("^[A-Z]$") and not s then
    key_name = base:lower()
  end

  return "<" .. prefix .. key_name .. ">"
end

function M.normalize_key(lhs)
  if type(lhs) ~= "string" or lhs == "" then
    return nil
  end
  if is_single_codepoint(lhs) then
    return format_key(lhs)
  end
  local inner = lhs:match("^<(.+)>$")
  if not inner then
    return lhs
  end
  local mods = {}
  local rest = inner
  while true do
    local mod, tail = rest:match("^([CcMmAaSsDd])%-(.+)$")
    if not mod then
      break
    end
    local ml = mod:lower()
    if ml == "c" then
      mods.ctrl = true
    elseif ml == "m" or ml == "a" then
      mods.alt = true
    elseif ml == "s" then
      mods.shift = true
    end
    rest = tail
  end
  local canon = SPECIAL_ALIASES[rest:lower()]
  if canon then
    if canon == "<" and not mods.ctrl and not mods.alt and not mods.shift then
      return "<"
    end
    return format_key(canon, mods)
  end
  if #rest == 1 and rest:match("^[A-Z]$") and mods.shift and not mods.ctrl and not mods.alt then
    return rest
  end
  if #rest == 1 and rest:match("^[A-Z]$") and mods.ctrl then
    rest = rest:lower()
  end
  return format_key(rest, mods)
end

local function parse_mods(mod_val)
  local m = (mod_val or 1) - 1
  if m < 0 then
    m = 0
  end
  return {
    shift = bit.band(m, 1) ~= 0,
    alt = bit.band(m, 2) ~= 0,
    ctrl = bit.band(m, 4) ~= 0,
  }
end

local CODEPOINT_KEYS = {
  [9] = "Tab",
  [13] = "CR",
  [27] = "Esc",
  [32] = "Space",
  [127] = "BS",
  [8] = "BS",
  [57344] = "Esc",
  [57358] = "CapsLock",
  [57364] = "F1",
  [57365] = "F2",
  [57366] = "F3",
  [57367] = "F4",
  [57368] = "F5",
  [57369] = "F6",
  [57370] = "F7",
  [57371] = "F8",
  [57372] = "F9",
  [57373] = "F10",
  [57374] = "F11",
  [57375] = "F12",
}

local function key_from_codepoint(cp, mods)
  local special = CODEPOINT_KEYS[cp]
  if special then
    local key = format_key(special, mods)
    local text = nil
    if not mods.ctrl and not mods.alt then
      if cp == 32 then
        text = " "
      elseif cp == 9 and not mods.shift then
        text = "\t"
      end
    end
    return key, text
  end
  if cp < 32 or cp > 0x10FFFF or (cp >= 0xD800 and cp <= 0xDFFF) then
    return nil, nil
  end
  local ch = utf8_encode(cp)
  if mods.shift and not mods.ctrl and not mods.alt then
    if cp >= 97 and cp <= 122 then
      local upper = string.char(cp - 32)
      return upper, upper
    end
    if cp >= 33 and cp <= 126 then
      return ch, ch
    end
  end
  local key = format_key(ch, mods)
  local text = (not mods.ctrl and not mods.alt) and ch or nil
  return key, text
end

local CSI_FINAL_KEYS = {
  A = "Up",
  B = "Down",
  C = "Right",
  D = "Left",
  H = "Home",
  F = "End",
  P = "F1",
  Q = "F2",
  R = "F3",
  S = "F4",
}

local CSI_TILDE_KEYS = {
  [1] = "Home",
  [2] = "Insert",
  [3] = "Del",
  [4] = "End",
  [5] = "PageUp",
  [6] = "PageDown",
  [7] = "Home",
  [8] = "End",
  [11] = "F1",
  [12] = "F2",
  [13] = "F3",
  [14] = "F4",
  [15] = "F5",
  [17] = "F6",
  [18] = "F7",
  [19] = "F8",
  [20] = "F9",
  [21] = "F10",
  [23] = "F11",
  [24] = "F12",
}

local SS3_KEYS = {
  P = "F1",
  Q = "F2",
  R = "F3",
  S = "F4",
  A = "Up",
  B = "Down",
  C = "Right",
  D = "Left",
  H = "Home",
  F = "End",
}

local PASTE_END = "\27[201~"

local function partial_suffix_len(s, start_pos, marker)
  local avail = #s - start_pos + 1
  local max_len = math.min(avail, #marker - 1)
  for len = max_len, 1, -1 do
    if s:sub(#s - len + 1) == marker:sub(1, len) then
      return len
    end
  end
  return 0
end

local Decoder = {}
Decoder.__index = Decoder

function Decoder:_cancel_esc_timer()
  if self._esc_timer then
    pcall(function()
      self._esc_timer:stop()
    end)
  end
end

function Decoder:_arm_esc_timer()
  if not self._esc_timeout_ms or self._esc_timeout_ms <= 0 then
    return
  end
  if not self._esc_timer and vim.uv and vim.uv.new_timer then
    self._esc_timer = vim.uv.new_timer()
  end
  if self._esc_timer then
    self._esc_timer:stop()
    self._esc_timer:start(self._esc_timeout_ms, 0, function()
      vim.schedule(function()
        if not self._closed then
          self:flush_esc()
        end
      end)
    end)
  end
end

function Decoder:_emit(event, payload)
  if self._emit_fn then
    self._emit_fn(event, payload)
  end
end

function Decoder:_dispatch_mouse(params, final)
  local cb_s, cx_s, cy_s = params:match("^<(%d+);(%d+);(%d+)$")
  if not cb_s then
    return
  end
  local cb = tonumber(cb_s)
  local col = tonumber(cx_s) - 1
  local row = tonumber(cy_s) - 1
  if row < 0 then
    row = 0
  end
  if col < 0 then
    col = 0
  end

  local motion = bit.band(cb, 32) ~= 0
  local wheel = bit.band(cb, 64) ~= 0
  local low = bit.band(cb, 3)

  local kind, button, dy
  if wheel then
    kind = "wheel"
    if low == 0 then
      button, dy = "up", -1
    elseif low == 1 then
      button, dy = "down", 1
    elseif low == 2 then
      button, dy = "left", 0
    else
      button, dy = "right", 0
    end
  elseif motion then
    kind = "drag"
    button = low == 0 and "left" or (low == 1 and "middle" or (low == 2 and "right" or "none"))
  else
    kind = (final == "m") and "release" or "press"
    button = low == 0 and "left" or (low == 1 and "middle" or (low == 2 and "right" or "none"))
  end

  self:_emit("mouse", {
    kind = kind,
    button = button,
    row = row,
    col = col,
    dy = dy,
  })
end

function Decoder:_dispatch_csi(params, final)
  if params == "200" and final == "~" then
    self._in_paste = true
    self._paste_chunks = {}
    return
  end
  if params == "201" and final == "~" then
    return
  end
  if params:sub(1, 1) == "<" and (final == "M" or final == "m") then
    self:_dispatch_mouse(params, final)
    return
  end
  if final == "u" then
    local cp_part, mod_part = params:match("^([%d:]+);?([%d:]*)")
    local cp_s = cp_part and cp_part:match("^(%d+)")
    if not cp_s then
      return
    end
    local mod_s, ev_s = mod_part:match("^(%d*):?(%d*)$")
    if ev_s == "3" then
      return
    end
    local cp = tonumber(cp_s)
    local mods = parse_mods(tonumber(mod_s))
    local key, text = key_from_codepoint(cp, mods)
    if key then
      self:_emit("key", { key = key, text = text })
    end
    return
  end
  if final == "Z" then
    self:_emit("key", { key = "<S-Tab>" })
    return
  end
  local base_key = CSI_FINAL_KEYS[final]
  if base_key then
    local mod_s = params:match("^%d+;(%d+)")
    local mods = mod_s and parse_mods(tonumber(mod_s)) or {}
    self:_emit("key", { key = format_key(base_key, mods) })
    return
  end
  if final == "~" then
    local n1, n2, n3 = params:match("^(%d+);?(%d*);?(%d*)$")
    local num = tonumber(n1)
    if num == 27 and n2 ~= "" and n3 ~= "" then
      local mods = parse_mods(tonumber(n2))
      local key, text = key_from_codepoint(tonumber(n3), mods)
      if key then
        self:_emit("key", { key = key, text = text })
      end
      return
    end
    local tilde = num and CSI_TILDE_KEYS[num]
    if tilde then
      local mods = (n2 and n2 ~= "") and parse_mods(tonumber(n2)) or {}
      self:_emit("key", { key = format_key(tilde, mods) })
    end
  end
end

function Decoder:_drain(flush_esc)
  local s = self._buf
  local pos = 1
  local len = #s

  while pos <= len do
    if self._in_paste then
      local found = s:find(PASTE_END, pos, true)
      if found then
        if found > pos then
          self._paste_chunks[#self._paste_chunks + 1] = s:sub(pos, found - 1)
        end
        local text = table.concat(self._paste_chunks)
        self._paste_chunks = {}
        self._in_paste = false
        pos = found + #PASTE_END
        self:_emit("paste", { text = text })
      else
        local keep = partial_suffix_len(s, pos, PASTE_END)
        local emit_end = len - keep
        if emit_end >= pos then
          self._paste_chunks[#self._paste_chunks + 1] = s:sub(pos, emit_end)
        end
        pos = len - keep + 1
        break
      end
    else
      local b = s:byte(pos)
      if b == 0x1B then
        if pos == len then
          if flush_esc then
            pos = pos + 1
            self:_emit("key", { key = "<Esc>" })
          else
            self:_arm_esc_timer()
            break
          end
        else
          local b2 = s:byte(pos + 1)
          if b2 == 0x5B then
            local scan = pos + 2
            local complete = false
            local bad = false
            while scan <= len do
              local sb = s:byte(scan)
              if sb >= 0x40 and sb <= 0x7E then
                complete = true
                break
              elseif (sb >= 0x20 and sb <= 0x3F) then
                scan = scan + 1
              else
                bad = true
                break
              end
            end
            if not complete then
              if bad or (len - pos) > 1024 then
                pos = pos + 1
                self:_emit("key", { key = "<Esc>" })
              else
                break
              end
            else
              local params = s:sub(pos + 2, scan - 1)
              local final = s:sub(scan, scan)
              pos = scan + 1
              self:_dispatch_csi(params, final)
            end
          elseif b2 == 0x4F then
            if pos + 2 > len then
              break
            end
            local b3 = s:sub(pos + 2, pos + 2)
            local ss3 = SS3_KEYS[b3]
            pos = pos + 3
            if ss3 then
              self:_emit("key", { key = "<" .. ss3 .. ">" })
            end
          elseif b2 == 0x1B then
            pos = pos + 1
            self:_emit("key", { key = "<Esc>" })
          elseif b2 == 0x0D or b2 == 0x0A then
            pos = pos + 2
            self:_emit("key", { key = "<M-CR>" })
          elseif b2 == 0x09 then
            pos = pos + 2
            self:_emit("key", { key = "<M-Tab>" })
          elseif b2 == 0x08 or b2 == 0x7F then
            pos = pos + 2
            self:_emit("key", { key = "<M-BS>" })
          elseif b2 == 0x00 then
            pos = pos + 2
            self:_emit("key", { key = "<C-M-Space>" })
          elseif b2 >= 0x01 and b2 <= 0x1A then
            pos = pos + 2
            self:_emit("key", { key = "<C-M-" .. string.char(b2 + 96) .. ">" })
          elseif b2 == 0x20 then
            pos = pos + 2
            self:_emit("key", { key = "<M-Space>" })
          else
            local cp, used, status = decode_utf8_at(s, pos + 1)
            if status == "incomplete" then
              break
            elseif status == "ok" and cp >= 0x20 then
              local ch = s:sub(pos + 1, pos + used)
              pos = pos + 1 + used
              self:_emit("key", { key = format_key(ch, { alt = true }) })
            else
              pos = pos + 1
              self:_emit("key", { key = "<Esc>" })
            end
          end
        end
      elseif b == 0x09 then
        pos = pos + 1
        self:_emit("key", { key = "<Tab>", text = "\t" })
      elseif b == 0x0D or b == 0x0A then
        pos = pos + 1
        self:_emit("key", { key = "<CR>" })
      elseif b == 0x08 or b == 0x7F then
        pos = pos + 1
        self:_emit("key", { key = "<BS>" })
      elseif b == 0x00 then
        pos = pos + 1
        self:_emit("key", { key = "<C-Space>" })
      elseif b >= 0x01 and b <= 0x1A then
        pos = pos + 1
        self:_emit("key", { key = "<C-" .. string.char(b + 96) .. ">" })
      elseif b == 0x1C then
        pos = pos + 1
        self:_emit("key", { key = "<C-\\>" })
      elseif b == 0x1D then
        pos = pos + 1
        self:_emit("key", { key = "<C-]>" })
      elseif b == 0x1E then
        pos = pos + 1
        self:_emit("key", { key = "<C-^>" })
      elseif b == 0x1F then
        pos = pos + 1
        self:_emit("key", { key = "<C-_>" })
      elseif b == 0x20 then
        pos = pos + 1
        self:_emit("key", { key = "<Space>", text = " " })
      elseif b >= 0x21 and b <= 0x7E then
        local ch = s:sub(pos, pos)
        pos = pos + 1
        self:_emit("key", { key = ch, text = ch })
      else
        local cp, used, status = decode_utf8_at(s, pos)
        if status == "incomplete" then
          break
        elseif status == "ok" and cp then
          local ch = s:sub(pos, pos + used - 1)
          pos = pos + used
          self:_emit("key", { key = ch, text = ch })
        else
          pos = pos + 1
        end
      end
    end
  end

  if pos > len then
    self._buf = ""
  elseif pos > 1 then
    self._buf = s:sub(pos)
  end
end

function Decoder:feed(data)
  if self._closed or type(data) ~= "string" or data == "" then
    return
  end
  self:_cancel_esc_timer()
  self._buf = self._buf .. data
  self:_drain(false)
end

function Decoder:flush_esc()
  if self._closed or self._in_paste or self._buf == "" then
    return
  end
  if self._buf == "\27" then
    self:_cancel_esc_timer()
    self:_drain(true)
  end
end

function Decoder:close()
  if self._closed then
    return
  end
  self._closed = true
  self:_cancel_esc_timer()
  if self._esc_timer then
    pcall(function()
      self._esc_timer:close()
    end)
    self._esc_timer = nil
  end
  self._buf = ""
  self._paste_chunks = {}
end

function M.new(opts)
  opts = opts or {}
  return setmetatable({
    _emit_fn = opts.emit,
    _esc_timeout_ms = opts.esc_timeout_ms ~= nil and opts.esc_timeout_ms or 50,
    _buf = "",
    _in_paste = false,
    _paste_chunks = {},
    _esc_timer = nil,
    _closed = false,
  }, Decoder)
end

return M
