-- Gerçek proxy, video oturumu, tuşlar ve disk. Yalnız GUI'nin RPC sınırını canlandır.
local uv = vim.uv
local root = vim.fn.getcwd() .. "/target/tmp"
vim.fn.mkdir(root, "p")
local dir = assert(uv.fs_mkdtemp(root .. "/video-XXXXXX"))
vim.env.XDG_STATE_HOME = dir
local gui = require("nvgui")
local video = require("nvgui.video")
local commands = require("nvgui.commands")
local messages, sent = {}, {}
vim.notify = function(s) messages[#messages+1] = s end
vim.rpcnotify = function(chan, _, kind, data)
  assert(chan == 43)
  if kind == "canvas_message" then sent[#sent+1] = vim.json.decode(data.data) end
  return 1
end
assert(gui.get_config().video.backend == "mpv" and not package.loaded["nvgui.ffvideo"])
assert(not video.open({ "test" }) and messages[#messages]:find("GUI bağlı değil"))
assert(not pcall(gui.setup, {video = {backend = "yanlış"}}))
assert(not pcall(gui.setup, {video = {hwaccel = true}}))
assert(vim.tbl_contains(commands.complete("--b", "Nvgui video --b"), "--backend=ffmpeg"))
gui._attach(43, {canvas=true})
assert(not commands.execute({"video", "--backend=x", "film"}))
local saved = vim.env.PATH
vim.env.PATH = dir
assert(not video.open({"x"}, {backend="ffmpeg"}) and messages[#messages]:find("ffmpeg bulunamadı"))
assert(uv.fs_symlink("/bin/true", dir .. "/ffmpeg"))
assert(not video.open({"x"}, {backend="ffmpeg"}) and messages[#messages]:find("ffprobe bulunamadı"))
vim.env.PATH = saved
if vim.fn.executable("ffprobe") == 0 then assert(uv.fs_symlink("/bin/true", dir .. "/ffprobe")) end
vim.env.PATH = dir .. ":" .. saved
local name = "-İzle ' \" `touch kabuk` [x],;.mkv"
vim.api.nvim_set_current_dir(dir)
vim.fn.writefile({"film"}, name)
local path = dir .. "/" .. name
local s = assert(commands.execute({"video","--backend=ffmpeg",name,"b.mkv","c.mkv"}))
assert(gui.get_config().video.backend == "mpv")
local function send(kind, value, id, seq)
  local last = sent[#sent] or {}
  assert(gui._on_message(s.surface.buf, vim.json.encode({
    v=1,id=id or last.id,seq=seq or last.seq,kind=kind,value=value,
  })))
end
local function ready()
  send("ready",123,0,0)
  assert(s.mpv_state == "calisiyor" and s.surface.kind == "canvas")
end
local function key(k)
  vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes(k,true,false,true),"tx",false)
end
local function cmd() return sent[#sent].cmd end
local info = {duration=42, tracks={
  {type="audio",id=1,title="bir",lang="tr"}, {type="audio",id=2,title="iki",lang="en"},
  {type="sub",id=1,title="yazı",lang="tr"},
},chapters={{time=0,title="A"},{time=10,title="B"}}}
local function clock(t,seq) send("clock",{pos=t,pause=false,drops=3},nil,seq) end
ready()
assert(cmd().open.path == path and #s.playlist == 3 and not uv.fs_stat(dir .. "/kabuk"))
local p = s.player
assert(p._resume.path == path)
gui._on_message(s.surface.buf, "{")
send("info",{tracks={1},duration=20,chapters={}})
send("clock",{pos=42,pause="evet",drops=0})
send("bilinmeyen",true)
assert(s.duration == 0 and s.time_pos == 0)
send("info",info)
clock(12)
assert(s.duration == 42 and s.chapter == 1 and s.aid == 1 and vim.wo.winbar:find("00:12"))
local count
assert(p:command({"get_property","frame-drop-count"},function(e,x) assert(not e) count=x end))
assert(count == 3)
key("a") assert(cmd().audio == 2 and s.aid == 2)
key("J") assert(cmd().subtitle == 1 and s.sid == 1)
key("v") assert(cmd().subtitle == 0)
key("v") assert(cmd().subtitle == 1)
assert(p:set("chapter",1) and cmd().seek.pos == 10 and not cmd().seek.relative)
key("h") assert(cmd().seek.pos == -5 and cmd().seek.relative)
clock(3,sent[#sent-1].seq) assert(s.time_pos == 12)
key("m") assert(cmd().gain == 0 and s.mute)
key("m") assert(cmd().gain == 100)
assert(p:set("volume",130) and cmd().gain == 130 and not p:set("volume",131))
assert(p:set("speed",0.25) and p:set("speed",4) and not p:set("speed",4.1))
key(".") assert(cmd().step == 1 and s.paused)
key(",") assert(cmd().step == -1)
key("<Space>") assert(cmd().pause == false)
vim.cmd("tabnew") assert(s.paused)
vim.cmd("tabclose") assert(not s.paused)
key("f") assert(s.fullscreen and #vim.api.nvim_list_tabpages() == 2)
key("f") assert(not s.fullscreen and #vim.api.nvim_list_tabpages() == 1)
key("s") assert(s.shuffle and s.playlist[p.index].filename == path)
key("s") assert(not s.shuffle and p.index == 1)
key("n") assert(cmd().open.path == dir .. "/b.mkv")
key("p") assert(cmd().open.path == path)
local old = sent[#sent]
key("r") send("ended",true)
assert(cmd().open.path == path and sent[#sent].id > old.id and cmd().open.pos == 0)
send("error","eski",old.id,old.seq) assert(not s.failed)
key("r") key("p") assert(cmd().open.path == dir .. "/c.mkv")
send("ended",true) assert(cmd().open.path == path)
key("r") send("error","bozuk") assert(s.failed == name and cmd().open.path == dir .. "/b.mkv")
send("info",info) assert(not s.failed)
send("ended",true) assert(cmd().open.path == dir .. "/c.mkv")
send("ended",true) assert(s.ended and vim.wo.winbar:find("bitti"))
key("<Space>") assert(not s.ended and sent[#sent-1].cmd.seek.pos == 0 and cmd().pause == false)
local state = vim.fn.stdpath("state") .. "/nvgui/video-pos.json"
assert(vim.startswith(state,dir .. "/"))
local rows = {}
for i=1,500 do rows[i]={path="/"..i,pos=i} end
vim.fn.mkdir(vim.fs.dirname(state),"p")
vim.fn.writefile({vim.json.encode(rows)},state)
local inode = uv.fs_stat(state).ino
send("info",info) clock(18)
local buf=s.surface.buf
vim.cmd("bwipeout! "..buf)
assert(not video.current() and p.state=="kapali" and not vim.api.nvim_buf_is_valid(buf))
p:close()
local data=vim.json.decode(vim.fn.readfile(state)[1])
assert(#data==500 and data[1].pos==18 and data[1].path==dir.."/c.mkv" and uv.fs_stat(state).ino~=inode)
gui.setup({video={backend="ffmpeg",hwaccel="auto"}})
s=assert(video.open({"c.mkv"}))
ready()
assert(cmd().open.pos==18 and s.surface.argv[3]=="auto")
buf=s.surface.buf
gui._on_state(buf,"Failed",{code=1})
assert(not video.current() and not vim.api.nvim_buf_is_valid(buf))
s=assert(video.open({"https://example.invalid/video.mkv"}))
ready()
assert(cmd().open.path=="https://example.invalid/video.mkv")
local group=s.augroup
vim.api.nvim_exec_autocmds("VimLeavePre",{group=group})
assert(not video.current() and s.closed)
assert(not pcall(vim.api.nvim_get_autocmds,{group=group}))
-- Bulgu 4: elle duraklatma n/p ve sekme geçişlerinde korunur.
vim.fn.writefile({ "film" }, "a.mkv")
vim.fn.writefile({ "film" }, "b.mkv")
s = assert(video.open({ "a.mkv", "b.mkv" }, { backend = "ffmpeg" }))
ready()
send("info", info)
key("<Space>")
assert(s.paused and s.user_paused and cmd().pause == true)
key("n")
assert(cmd().open.path == dir .. "/b.mkv" and cmd().open.pause == true)
assert(s.paused and s.user_paused)
vim.cmd("tabnew")
assert(s.paused and s.user_paused and not s.auto_paused)
vim.cmd("tabclose")
assert(s.paused and s.user_paused)
key("<Space>")
assert(not s.paused and not s.user_paused and cmd().pause == false)
vim.cmd("tabnew")
assert(s.paused and s.auto_paused)
-- Bulgu 4: gizli sekmede yeni dosya yükleme otomatik duraklamayı korur.
local s_same = assert(video.open({ "b.mkv" }, { backend = "ffmpeg" }))
assert(s_same == s)
assert(cmd().open.path == dir .. "/b.mkv" and cmd().open.pause == true)
assert(s.paused and s.auto_paused)
vim.cmd("tabclose")
assert(not s.paused and not s.auto_paused)
-- Bulgu 4: gizli sekmede autoplay_next yeni dosyayı duraklatılmış açar.
local mpv = require("nvgui.mpv")
local prev_autoplay = mpv.get_config().autoplay_next
gui.setup({ mpv = { autoplay_next = true } })
vim.fn.writefile({ "film" }, "01.mkv")
vim.fn.writefile({ "film" }, "02.mkv")
s:close()
s = assert(video.open({ "01.mkv" }, { backend = "ffmpeg" }))
ready()
send("info", info)
vim.cmd("tabnew")
assert(s.paused and s.auto_paused)
local before_auto = #sent
send("ended", true)
local opened_next = false
for i = before_auto + 1, #sent do
  if sent[i].cmd and sent[i].cmd.open and sent[i].cmd.open.path == dir .. "/02.mkv" then
    opened_next = true
  end
end
assert(opened_next and s.paused and s.auto_paused and cmd().pause == true)
vim.cmd("tabclose")
assert(not s.paused and not s.auto_paused)
gui.setup({ mpv = { autoplay_next = prev_autoplay } })
-- Bulgu 8: ffmpeg oturumu managed işaretlidir; doğrudan ffvideo restart durumu ve izleri korur.
local lifecycle = require("nvgui.lifecycle")
assert(lifecycle.get(s.surface.buf).managed == "video oynatıcı")
assert(gui.restart(s.surface.buf) == false)
s:close()
local p2 = require("nvgui.ffvideo").new({ name = "restart-test", placement = "split" })
local function send_p2(kind, value, id, seq)
  local last = sent[#sent] or {}
  assert(gui._on_message(p2.surface.buf, vim.json.encode({
    v = 1, id = id or last.id, seq = seq or last.seq, kind = kind, value = value,
  })))
end
local before_empty = #sent
assert(lifecycle.restart(p2.surface.buf))
assert(p2.state == "baslatiliyor" and #sent == before_empty)
send_p2("ready", 456, 0, 0)
assert(p2.state == "calisiyor" and #sent == before_empty)
assert(p2:command({ "loadfile", dir .. "/a.mkv", "replace" }))
send_p2("info", info)
assert(p2:set("aid", 2) and p2:set("sid", 1) and p2:set("pause", true))
local before_restart = #sent
assert(lifecycle.restart(p2.surface.buf))
assert(p2.state == "baslatiliyor" and #sent == before_restart)
send_p2("ready", 789, 0, 0)
assert(p2.state == "calisiyor")
local after_ready = {}
for i = before_restart + 1, #sent do after_ready[#after_ready + 1] = sent[i] end
assert(#after_ready == 1 and after_ready[1].cmd.open and after_ready[1].cmd.open.pause == true)
local before_info = #sent
send_p2("info", info)
assert(p2.props.aid == 2 and p2.props.sid == 1 and p2.props["sub-visibility"] == true)
local got_audio, got_sub = false, false
for i = before_info + 1, #sent do
  if sent[i].cmd.audio == 2 then got_audio = true end
  if sent[i].cmd.subtitle == 1 then got_sub = true end
end
assert(got_audio and got_sub)
p2:close()
assert(#vim.api.nvim_list_tabpages() == 1)
vim.api.nvim_set_current_dir(root)
vim.fn.delete(dir,"rf")
print("OK: ffvideo komutları, izler, liste, tekrar, geçmiş, kapanış")
