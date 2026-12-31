-- Hücre tabanlı yerleşim yardımcıları (dış bağımlılık yok).
local M = {}

local unpack_fn = table.unpack or unpack
local floor = math.floor
local max = math.max
local min = math.min

local function round(n)
  return floor(n + 0.5)
end

local function clamp(v, lo, hi)
  if v < lo then
    return lo
  end
  if v > hi then
    return hi
  end
  return v
end

local function to_rect(area)
  if type(area) ~= "table" then
    error("nvgui.app.layout: alan pencere veya dikdörtgen tablosu olmalı", 3)
  end
  if type(area.size) == "function" then
    local rows, cols = area:size()
    return {
      row = 0,
      col = 0,
      rows = max(0, floor(tonumber(rows) or 0)),
      cols = max(0, floor(tonumber(cols) or 0)),
    }
  end
  return {
    row = floor(tonumber(area.row) or 0),
    col = floor(tonumber(area.col) or 0),
    rows = max(0, floor(tonumber(area.rows) or 0)),
    cols = max(0, floor(tonumber(area.cols) or 0)),
  }
end

local function distribute_remainders(indices, raw, sizes, maxs, target_sum)
  local sum_floor = 0
  local order = {}
  for k = 1, #indices do
    local i = indices[k]
    local f = floor(raw[i])
    sizes[i] = f
    sum_floor = sum_floor + f
    order[#order + 1] = { idx = i, frac = raw[i] - f }
  end
  local leftover = target_sum - sum_floor
  if leftover <= 0 then
    return
  end
  table.sort(order, function(a, b)
    if a.frac ~= b.frac then
      return a.frac > b.frac
    end
    return a.idx < b.idx
  end)
  for k = 1, #order do
    if leftover <= 0 then
      break
    end
    local i = order[k].idx
    if sizes[i] < maxs[i] then
      sizes[i] = sizes[i] + 1
      leftover = leftover - 1
    end
  end
end

local function split_sizes(total, specs, gap)
  local n = #specs
  if n == 0 then
    return {}
  end
  local g = max(0, floor(tonumber(gap) or 0))
  local avail = max(0, total - g * (n - 1))

  local sizes = {}
  local mins = {}
  local maxs = {}
  local locked = {}
  local percent_indices = {}
  local percent_raw = {}
  local flex_indices = {}
  local flex_weights = {}

  local used = 0

  for i = 1, n do
    local spec = specs[i] or {}
    local lo = spec.min ~= nil and max(0, floor(tonumber(spec.min) or 0)) or 0
    local hi = spec.max ~= nil and max(lo, floor(tonumber(spec.max) or 0)) or math.huge
    mins[i] = lo
    maxs[i] = hi

    if spec.size ~= nil then
      local wanted = clamp(round(tonumber(spec.size) or 0), lo, hi)
      local rem = max(0, avail - used)
      local v = max(lo, min(wanted, rem))
      sizes[i] = v
      locked[i] = true
      used = used + v
    elseif spec.percent ~= nil then
      percent_indices[#percent_indices + 1] = i
      percent_raw[i] = avail * (tonumber(spec.percent) or 0) / 100
    else
      local w = spec.flex ~= nil and (tonumber(spec.flex) or 0) or 1
      if w < 0 then
        w = 0
      end
      flex_indices[#flex_indices + 1] = i
      flex_weights[i] = w
    end
  end

  if #percent_indices > 0 then
    local free_pct = {}
    local sum_free_raw = 0
    local clamped_sum = 0
    for k = 1, #percent_indices do
      local i = percent_indices[k]
      local raw = percent_raw[i]
      if raw <= mins[i] then
        sizes[i] = mins[i]
        locked[i] = true
        clamped_sum = clamped_sum + mins[i]
      elseif raw >= maxs[i] then
        sizes[i] = maxs[i]
        locked[i] = true
        clamped_sum = clamped_sum + maxs[i]
      else
        free_pct[#free_pct + 1] = i
        sum_free_raw = sum_free_raw + raw
      end
    end
    if #free_pct > 0 then
      local target = round(sum_free_raw)
      if #flex_indices == 0 then
        local rem_for_pct = max(0, avail - used - clamped_sum)
        if target > rem_for_pct then
          target = rem_for_pct
        end
      end
      local min_sum = 0
      for k = 1, #free_pct do
        min_sum = min_sum + mins[free_pct[k]]
      end
      if target < min_sum then
        target = min_sum
      end
      distribute_remainders(free_pct, percent_raw, sizes, maxs, target)
      for k = 1, #free_pct do
        local i = free_pct[k]
        sizes[i] = clamp(sizes[i], mins[i], maxs[i])
        locked[i] = true
        used = used + sizes[i]
      end
    end
    used = used + clamped_sum
  end

  if #flex_indices > 0 then
    local frozen = {}
    local flex_rem = avail - used
    local raw_share = {}

    for k = 1, #flex_indices do
      local i = flex_indices[k]
      if flex_weights[i] == 0 then
        sizes[i] = mins[i]
        frozen[i] = true
        flex_rem = flex_rem - mins[i]
      end
    end

    while true do
      local active = {}
      local total_w = 0
      for k = 1, #flex_indices do
        local i = flex_indices[k]
        if not frozen[i] then
          active[#active + 1] = i
          total_w = total_w + flex_weights[i]
        end
      end
      if #active == 0 then
        break
      end
      if flex_rem <= 0 or total_w <= 0 then
        for k = 1, #active do
          local i = active[k]
          sizes[i] = mins[i]
          frozen[i] = true
        end
        break
      end

      local diff = 0
      local under = {}
      local over = {}
      for k = 1, #active do
        local i = active[k]
        local share = flex_rem * (flex_weights[i] / total_w)
        raw_share[i] = share
        local c = clamp(share, mins[i], maxs[i])
        diff = diff + (c - share)
        if share < mins[i] then
          under[#under + 1] = i
        elseif share > maxs[i] then
          over[#over + 1] = i
        end
      end

      if #under == 0 and #over == 0 then
        local target = max(0, round(flex_rem))
        distribute_remainders(active, raw_share, sizes, maxs, target)
        break
      elseif diff > 0 and #under > 0 then
        for k = 1, #under do
          local i = under[k]
          sizes[i] = mins[i]
          frozen[i] = true
          flex_rem = flex_rem - mins[i]
        end
      elseif diff < 0 and #over > 0 then
        for k = 1, #over do
          local i = over[k]
          sizes[i] = maxs[i]
          frozen[i] = true
          flex_rem = flex_rem - maxs[i]
        end
      else
        -- diff == 0 ama hem alt hem üst sınır ihlali var: ikisini birlikte dondur.
        for k = 1, #under do
          local i = under[k]
          sizes[i] = mins[i]
          frozen[i] = true
          flex_rem = flex_rem - mins[i]
        end
        for k = 1, #over do
          local i = over[k]
          sizes[i] = maxs[i]
          frozen[i] = true
          flex_rem = flex_rem - maxs[i]
        end
      end
    end
  end

  for i = 1, n do
    sizes[i] = max(0, floor(sizes[i] or 0))
  end

  -- Alan yetmiyorsa taşma olmaz: önce alt sınırın üstündeki pay, sonra alt sınırlar sondan kısılır.
  local over = -avail
  for i = 1, n do
    over = over + sizes[i]
  end
  for _, floors in ipairs({ mins, {} }) do
    for i = n, 1, -1 do
      if over <= 0 then
        return sizes
      end
      local cut = min(over, max(0, sizes[i] - (floors[i] or 0)))
      sizes[i] = sizes[i] - cut
      over = over - cut
    end
  end
  return sizes
end

function M.rows(area, specs, opts)
  local r = to_rect(area)
  local g = max(0, floor(tonumber(opts and opts.gap) or 0))
  local sizes = split_sizes(r.rows, specs or {}, g)
  local rects = {}
  local pos = r.row
  for i = 1, #sizes do
    rects[i] = { row = pos, col = r.col, rows = sizes[i], cols = r.cols }
    pos = pos + sizes[i] + g
  end
  return unpack_fn(rects)
end

function M.cols(area, specs, opts)
  local r = to_rect(area)
  local g = max(0, floor(tonumber(opts and opts.gap) or 0))
  local sizes = split_sizes(r.cols, specs or {}, g)
  local rects = {}
  local pos = r.col
  for i = 1, #sizes do
    rects[i] = { row = r.row, col = pos, rows = r.rows, cols = sizes[i] }
    pos = pos + sizes[i] + g
  end
  return unpack_fn(rects)
end

function M.center(area, rows, cols)
  local r = to_rect(area)
  local h = max(0, floor(tonumber(rows) or 0))
  local w = max(0, floor(tonumber(cols) or 0))
  return {
    row = r.row + floor((r.rows - h) / 2),
    col = r.col + floor((r.cols - w) / 2),
    rows = h,
    cols = w,
  }
end

function M.inset(rect, top, right, bottom, left)
  local r = to_rect(rect)
  local t = floor(tonumber(top) or 0)
  local ri = floor(right ~= nil and tonumber(right) or t)
  local b = floor(bottom ~= nil and tonumber(bottom) or t)
  local l = floor(left ~= nil and tonumber(left) or ri)
  return {
    row = r.row + t,
    col = r.col + l,
    rows = max(0, r.rows - t - b),
    cols = max(0, r.cols - l - ri),
  }
end

return M
