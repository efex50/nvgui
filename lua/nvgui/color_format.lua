local M = {}

local function clamp(v)
  return math.max(0, math.min(1, v))
end

local function hsv(r, g, b, a)
  local v = math.max(r, g, b)
  local d = v - math.min(r, g, b)
  local h = 0
  if d > 0 then
    if v == r then h = (g - b) / d
    elseif v == g then h = 2 + (b - r) / d
    else h = 4 + (r - g) / d end
  end
  return { (h / 6) % 1, v > 0 and d / v or 0, v, a or 1 }
end

local function rgb(c)
  local function channel(n)
    local k = (n + c[1] * 6) % 6
    return c[3] * (1 - c[2] * clamp(math.min(k, 4 - k)))
  end
  return { channel(5), channel(3), channel(1), c[4] }
end

local function decimal(n)
  return (("%.4f"):format(n):gsub("0+$", ""):gsub("%.$", ""))
end

local function hex(raw)
  local prefix, digits = raw:match("^(.-)(%x+)$")
  if not digits or (prefix ~= "#" and prefix:lower() ~= "0x") then return end
  local short = #digits < 5
  if short and prefix ~= "#" then return end
  if not ({ [3]=true, [4]=true, [6]=true, [8]=true })[#digits] then return end
  local rgba = {}
  for d in digits:gmatch(short and "%x" or "%x%x") do
    rgba[#rgba + 1] = tonumber(d, 16) / (short and 15 or 255)
  end
  local upper = digits:find("[A-F]") and not digits:find("[a-f]")
  return hsv(unpack(rgba)), function(c)
    local bytes = {}
    local compact = short
    for i, v in ipairs(rgb(c)) do
      local b = math.floor(v * 255 + 0.5)
      if i <= 3 or rgba[4] or (prefix == "#" and b < 255) then
        bytes[i] = (upper and "%02X" or "%02x"):format(b)
        compact = compact and b % 17 == 0
      end
    end
    if compact then
      for i, b in ipairs(bytes) do bytes[i] = b:sub(1, 1) end
    end
    return prefix .. table.concat(bytes)
  end, prefix ~= "#" and not rgba[4]
end

local scales = { deg = 360, grad = 400, turn = 1, rad = math.pi * 2, [""] = 360 }
local function functional(raw)
  local name, left, body, right = raw:match("^(%a+)(%(%s*)(.-)(%s*%))$")
  if not name then return end
  local kind = name:lower()
  if not ({ rgb=true, rgba=true, hsl=true, hsla=true })[kind] then return end
  local quote, inner = body:match([[^(['"])(#%x+)%1$]])
  if quote and kind == "rgb" then
    local c, encode = hex(inner)
    if not c then return end
    return c, function(value) return name .. left .. quote .. encode(value) .. quote .. right end
  end
  local hsl = kind:sub(1, 1) == "h"
  local vals, units, sep = {}, {}, {}
  local comma = body:find(",", 1, true)
  while body ~= "" do
    local i = #vals + 1
    local n, unit, rest = body:match("^([+-]?[%d.]+)([%%%a]*)(.*)$")
    n = tonumber(n)
    if i > 4 or not n or math.abs(n) == math.huge then return end
    units[i] = unit
    if hsl and i == 1 then
      if not scales[unit] then return end
      vals[i] = n / scales[unit] % 1
    elseif unit == "%" then
      vals[i] = clamp(n / 100)
    elseif unit == "" and (not hsl or i == 4) then
      vals[i] = clamp(n / (i == 4 and 1 or 255))
    else
      return
    end
    if rest == "" then break end
    sep[i], body = rest:match(comma and "^(%s*,%s*)(.+)$" or (i == 3 and "^(%s*/%s*)(.+)$" or "^(%s+)(.+)$"))
    if not body then return end
  end
  if #vals < 3 then return end
  local color
  if hsl then
    local h, s, l, a = unpack(vals)
    local v = l + s * math.min(l, 1 - l)
    color = { h, v == 0 and 0 or 2 * (1 - l / v), v, a or 1 }
  else
    color = hsv(unpack(vals))
  end
  return color, function(c)
    local out = rgb(c)
    if hsl then
      local l = c[3] * (1 - c[2] / 2)
      out = { c[1] * scales[units[1]], (l == 0 or l == 1) and 0 or (c[3] - l) / math.min(l, 1 - l), l, c[4] }
    end
    local alpha = vals[4] or c[4] < 1
    local label = name
    if alpha and comma and #name == 3 then label = name .. (name:match("%u$") and "A" or "a") end
    local parts = {}
    for i = 1, alpha and 4 or 3 do
      local unit = units[i] or ""
      local x = out[i]
      if unit == "%" then x = x * 100
      elseif i < 4 and not hsl then x = math.floor(x * 255 + 0.5) end
      parts[i] = decimal(x) .. unit .. (i == 3 and alpha and (sep[3] or (comma and sep[2] or " / ")) or sep[i] or "")
    end
    return label .. left .. table.concat(parts) .. right
  end
end

--- Sütun ve bitiş nvim_buf_set_text gibi bayt cinsinden, sıfır tabanlıdır.
function M.find(line, col)
  for _, pattern in ipairs({ "%f[%a]%a+%b()", "#%x+%f[^%w_]", "%f[%w_]0[xX]%x+" }) do
    local pos = 1
    while true do
      local a, b = line:find(pattern, pos)
      if not a or a > col + 1 then break end
      if col < b then
        local raw = line:sub(a, b)
        local parser = raw:sub(-1) == ")" and functional or hex
        local value, encode, alpha_locked = parser(raw)
        if value then
          local initial = vim.deepcopy(value)
          return {
            start = a - 1, finish = b, raw = raw, value = value,
            alpha_locked = alpha_locked or false,
            format = function(c)
              if vim.deep_equal(initial, c) then return raw end
              return encode(c)
            end,
          }
        end
      end
      pos = a + 1
    end
  end
end

return M
