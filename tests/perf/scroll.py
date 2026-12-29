"""Sürekli kaydırmada (her 16 ms'de <C-e>) nvgui CPU'su ve kare aralığı."""
import os
import sys
import time

from perf import OUT, Usage, connect, frame_times, lua, save

MEASURE = 6.0
sock, nvgui_pid, nvim_pid, log = sys.argv[1:]
rpc = connect(sock)
path = f"{OUT}/kaydir.lua"
with open(path, "w") as f:
    for i in range(20000):
        f.write(f'local degisken_{i} = {{ ad = "satir {i}", deger = {i} * 3 }} -- açıklama 漢字 {i}\n')
rpc.call("nvim_command", [f"edit {path} | syntax on | vsplit | split"])
time.sleep(0.8)
lua(
    rpc,
    """
_G.timer = vim.uv.new_timer()
_G.timer:start(0, 16, vim.schedule_wrap(function()
  for _, win in ipairs(vim.api.nvim_list_wins()) do
    vim.api.nvim_win_call(win, function() vim.cmd('normal! \\5') end)
  end
end))
""",
)
time.sleep(1.0)
start, usage = os.path.getsize(log), Usage({"nvgui": int(nvgui_pid), "nvim": int(nvim_pid)})
time.sleep(MEASURE)
used, end = usage.result(), os.path.getsize(log)
lua(rpc, "_G.timer:stop() _G.timer:close()")
frames = frame_times(log, start, end)
cpu_ms = used["nvgui"]["cpu_percent"] / 100 * MEASURE * 1000
save(
    "scroll",
    {
        "olcum_sn": MEASURE,
        "kare_araligi_ms": frames,
        "kare_basina_nvgui_cpu_ms": round(cpu_ms / frames["n"], 3) if frames else None,
        "surecler": used,
    },
)
