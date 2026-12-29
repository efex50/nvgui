-- Örnek eklenti: bu dizini runtimepath'e ekleyin, sonra :CanvasDemo.
--   :CanvasDemo            üreticiyi başlatır
--   :CanvasDemoSay <metin> ileti yollar
--   :CanvasDemoStats       istek/yanıt
local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h")
local demo

local function current()
  if demo and vim.api.nvim_buf_is_valid(demo.buf) then
    return demo
  end
  vim.notify("önce :CanvasDemo", vim.log.levels.WARN)
end

vim.api.nvim_create_user_command("CanvasDemo", function()
  local ok, result = pcall(function()
    return require("nvgui").canvas({
      script = here .. "/producer.py",
      name = "sayaç",
      on_error = function(state, info)
        vim.notify("sayaç üreticisi: " .. state .. " " .. tostring(info.error or info.code))
      end,
    })
  end)
  if not ok then
    vim.notify(tostring(result), vim.log.levels.ERROR)
    return
  end
  demo = result
  demo:on("message", function(data)
    vim.notify(data)
  end)
end, {})

vim.api.nvim_create_user_command("CanvasDemoSay", function(cmd)
  local canvas = current()
  if canvas then
    canvas:send(cmd.args)
  end
end, { nargs = "+" })

vim.api.nvim_create_user_command("CanvasDemoStats", function()
  local canvas = current()
  if canvas then
    canvas:request("stats", function(err, data)
      vim.notify(err and ("istek başarısız: " .. err) or data)
    end, { timeout = 3000 })
  end
end, {})
