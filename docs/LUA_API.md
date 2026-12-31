# nvgui Lua eklenti API’si

Neovim tarafında `require("nvgui")` ile başlayın. Lua pencereyi, tuşları ve olayları yönetir. Pikselleri gömülü Wayland uygulaması veya ayrı bir Canvas üreticisi çizer. Bu rehber [Lua köprüsünün](../lua/nvgui/init.lua) 1 numaralı protokolünü anlatır.

| Amaç | Giriş noktası |
|---|---|
| Dosyayı türüne göre açmak | [open ve handlers](#dosya-açma) |
| Hazır bir uygulamayı split içine almak | [spawn](#wayland-uygulaması) |
| Kendi çiziminizi göstermek | [canvas](#canvas) |
| Dosya seçicisine önizleme eklemek | [preview.attach](#seçici-önizlemesi) |
| Belge veya medya denetlemek | [Alt modüller](#alt-modüller) |

## Başlangıç

Depoyu Neovim’in `runtimepath` listesine ekleyin veya nvgui paketindeki eklentiyi kullanın. [plugin/nvgui.lua](../plugin/nvgui.lua) komutları yükler. Varsayılan ayarlar için `setup()` gerekmez. Aşağıdaki komutu kendi eklentinizin `plugin/` dizinindeki bir Lua dosyasına koyabilirsiniz.

```lua
vim.api.nvim_create_user_command("ProjeTerminali", function()
  local ok, gui = pcall(require, "nvgui")
  if not ok or not gui.is_attached() then
    vim.cmd("split | terminal")
    return
  end
  gui.spawn({ argv = { "foot" }, placement = "split", focus = true })
end, { desc = "Proje terminalini aç" })
```

`:ProjeTerminali` grafik bağlantısı varsa `foot` çalıştırır. Bunun için nvgui oturumunun çalıştığı makinede `foot` kurulu olmalıdır. Diğer durumda Neovim terminali açılır. `is_attached()` RPC kanalını denetler. Harici programın kurulu veya hazır olduğunu garanti etmez.

## Yapılandırma

`setup(opts?)` modülü döndürür. `get_config()` ayarların bağımsız bir kopyasını verir. Aşağıdaki değerler varsayılanlardır.

```lua
require("nvgui").setup({
  escape = { "<C-\\>", "<Esc><Esc>" },
  escape_timeout = 300,
  click_to_focus = true,
  ime = false,
  keymaps = true,
  handlers = {},
  image = { auto_open = true, telescope = true },
  pdf = {
    cmd = "nvgui-pdf", auto_open = true, telescope = true,
    remember = true, reload = true,
  },
  preview = { telescope = true, ffmpeg = "ffmpeg", ffprobe = "ffprobe" },
  mpv = { cmd = "mpv", args = {}, pause_hidden = true },
})
```

- `escape` tek bir tuş gösterimi veya boş olmayan bir liste kabul eder. `escape_timeout` milisaniyedir.
- `keymaps = false` yeni Canvas ve Wayland proxy’lerinin temel tuşlarını kapatır. Yalnızca bir tür için `keymaps = { wayland = false }` veya `{ canvas = false }` kullanın. Görüntüleyiciler kendi tuşlarını ayrıca kurabilir.
- `mpv.volume` isteğe bağlıdır (0–1000). Önceki değeri kaldırmak için `vim.NIL` verin.
- Ana `setup` çağrısında verilen `handlers` tablosu önceki tabloyu değiştirir. Typst ayarları ayrı modüldedir.

## Dosya açma

`gui.open(path?, opts?)` komut satırındaki `:Show` karşılığıdır. Boş yol veya `"%"` geçerli dosyayı seçer. [Tür seçimi](../lua/nvgui/open.lua) için `require("nvgui.open").kind(path)` kullanılabilir. Metin düzenleyicide, resim ve PDF geçerli pencerede açılır. Typst belgesi GUI bağlıysa önizleme de açar. Video ve müzik kendi modüllerine yönlendirilir. Genel HTTP(S) bağlantıları ve diğer ikili dosyalar sistem uygulamasına gider.

```lua
require("nvgui").setup({
  handlers = {
    svg = false,
    pdf = { "zathura" },
    odt = function(path)
      return { "libreoffice", "--writer", path }
    end,
  },
})
```

`false` metin olarak açar. Program adına veya argüman listesine mutlak dosya yolu otomatik eklenir. Fonksiyon bu yolu alır ve tam argüman listesini kendisi oluşturur. Boş olmayan bir liste döndürmezse dönüş değeri doğrudan çağırana iletilir. Harici uygulamalarda `opts.placement` ve `opts.focus`, yerel videoda `opts.placement` kullanılabilir. Dönüş değeri seçilen görüntüleyiciye bağlıdır. Başarıyla açılan bir metin dosyası da `nil` dönebilir.

## Wayland uygulaması

```lua
local gui = require("nvgui")
if not gui.is_attached() then return end

local app = gui.spawn({
  argv = { "kwrite" },
  name = "Notlar",
  cwd = vim.fn.getcwd(),
  placement = "vsplit",
  focus = true,
})
app:on("state", function(state, info)
  if state:lower() == "failed" then
    vim.notify(vim.inspect(info), vim.log.levels.ERROR)
  end
end)
```

[spawn(opts)](../lua/nvgui/wayland.lua) ve [canvas(opts)](../lua/nvgui/canvas.lua) için ortak alanlar aşağıdadır. GUI bağlantısı yoksa veya seçenekler geçersizse çağrı Lua hatası verebilir. Gerektiğinde `pcall(gui.spawn, opts)` kullanın.

| Alan | Anlamı |
|---|---|
| `argv` | Zorunlu, boş olmayan dize listesi. Program ve her argümanı ayrı verin. |
| `cwd` | Çalışma dizini. Varsayılan `vim.fn.getcwd()`. |
| `name` | Görünen ad. Varsayılan programın dosya adı. |
| `placement` | `"vsplit"` (varsayılan), `"split"`, `"tab"` veya `"current"`. |
| `focus` | Yalnızca `spawn` için. `true` doğrudan uygulamaya girdi yönlendirmeyi ister. |

### Nesne ve yaşam döngüsü

Her iki çağrı da `buf`, `win`, `kind`, `name`, `argv`, `cwd` alanlarını taşıyan bir nesne döndürür. `win` ilk pencerenin kimliğidir. Pencere daha sonra kapanabilir. `buf` yüzeyi temsil eden Neovim buffer’ıdır. [Yaşam döngüsü](../lua/nvgui/lifecycle.lua) başlangıçta `Initializing` durumunu kaydeder.

| Çağrı | Davranış |
|---|---|
| `obj:on("state", fn)` | GUI durum bildirdiğinde `fn(state, info)` çağrılır. |
| `obj:on("exit", fn)` | `Disconnected`, `Failed`, `Exited`, `Closed` veya `info.exited == true` için durum olayından sonra aynı argümanlarla çağrılır. |
| `obj:focus()` | Tuşların uygulamaya veya Canvas üreticisine gitmesini ister. `on` ve `focus` nesneyi döndürür. |
| `obj:close()`, `gui.close(buf)` | Proxy’yi kapatır ve başarı durumunu boolean olarak döndürür. |
| `gui.list()` | Buffer numarasına göre sıralı kayıtlar döndürür. Her kayıtta `buf, kind, name, state, argv, cwd` ve varsa `resolution` bulunur. |
| `gui.sync()` | Pencere ve buffer eşlemesini GUI’ye yeniden bildirir. Normalde otomatik çalışır. |

Wayland proxy’sinde `i` veya Enter uygulamaya odaklanır. Varsayılan olarak çift Esc veya `Ctrl+\` geri döner. Normal moddaki `p` Neovim’in değiştirilemez proxy buffer’ını hedefleyebilir ve E21 verebilir. Uygulama odağı ile pano paylaşımı ayrı konulardır. `focus()` yank yazmacını Wayland panosuna kopyalamaz.

## Canvas

Aşağıdaki örnek için [üçgen üreticisini](../examples/canvas-triangle/src/main.rs) derleyip `nvgui-canvas-triangle` programını oturumun `PATH` değişkenine ekleyin veya `argv[1]` için tam yolu verin.

```lua
local gui = require("nvgui")
if not gui.is_attached() then return end
local c = gui.canvas({ argv = { "nvgui-canvas-triangle" }, name = "Üçgen" })
vim.keymap.set("n", "z+", function()
  c:zoom(c:view().zoom * 1.25)
end, { buffer = c.buf, desc = "Üçgeni yakınlaştır" })
vim.keymap.set("n", "q", function() c:close() end, { buffer = c.buf })
```

| Yöntem | Davranış |
|---|---|
| `c:view(win?)` | Pencerenin `{ scroll_x, scroll_y, zoom }` değerlerinin kopyasını verir. |
| `c:zoom(factor, win?)` | Mutlak ölçeği 0.05–64 aralığına sınırlar. Merkez korunurken kaydırmayı GUI hesaplar. |
| `c:pan(dx, dy, win?)` | Mevcut kaydırmaya belirtilen farkları ekler. |
| `c:reset(win?)`, `c:fit(win?)` | Her ikisi de kaydırmayı sıfıra, ölçeği 1’e ayarlar. |
| `c:send(data)` | Lua dizesini bayt olarak gönderir. Boolean sonuç bildirim durumudur. Üreticinin yanıtı ayrıca gelir. |
| `c:on("message", fn)` | Üreticiden gelen dizeyi `fn(data)` ile teslim eder. |

`pan`, `zoom`, `reset` ve `fit` nesneyi döndürür. Pencere belirtilmezse Canvas’ı gösteren etkin pencere, ardından ilk uygun pencere seçilir. Görünür pencere yoksa değişiklik uygulanmaz. Açıkça pencere verirken pozitif kimlik kullanın. Aynı buffer’ı gösteren iki pencerenin görünümü ayrı tutulur.

### Üreticiyle mesajlaşma

Üçgen örneği mesajları yok sayar. Aşağıdaki yardımcı işlev, kendi üreticinizin JSON ile `refresh` isteğini ve `title` yanıtını desteklediğini varsayar. Bu mesaj adlarını eklenti belirler.

```lua
local function watch_title(c)
  c:on("message", function(data)
    local ok, msg = pcall(vim.json.decode, data)
    if ok and type(msg) == "table" and type(msg.title) == "string" then
      vim.notify(msg.title)
    end
  end)
  return c:send(vim.json.encode({ type = "refresh" }))
end
return watch_title
```

Dinleyiciyi bir kez kurun. Hızlı dosya değişiminde isteğe sıra numarası ekleyip eski yanıtları ayıklayın. Piksel ve dosya tanıtıcıları Lua RPC kanalından geçmez. Çalışan bir uygulama için [resim modülünü](../lua/nvgui/image.lua) ve [üreticisini](../apps/nvgui-image/) inceleyin.

## Seçici önizlemesi

[preview.attach(win, path, opts?)](../lua/nvgui/preview.lua) var olan bir önizleme penceresinde yerel dosya gösterir. Örnekteki işlevi seçimin her değişiminde çağırın. `fallback` seçicinizin standart önizleme işlevidir.

```lua
local function preview_file(win, path, fallback)
  if not vim.api.nvim_win_is_valid(win) then return end
  local ok, gui = pcall(require, "nvgui")
  if ok and gui.is_attached() then
    local handle = require("nvgui.preview").attach(win, path)
    if handle then return handle end
  end
  return fallback(win, path)
end
return preview_file
```

- `win = 0` geçerli pencereyi kullanır. Dosya desteklenmiyorsa, uygun sağlayıcı yoksa veya pencere geçersizse `attach` sonucu `nil` olur.
- `opts.enabled(kind)` ile `"image"`, `"pdf"` ve `"media"` türlerini süzebilirsiniz. Seçicinin gecikmeli yerleştirdiği boş buffer’ı `opts.bufnr` ile belirtin.
- Aynı pencerede yeni seçim için tekrar `attach` çağırın. Medya yüklenince `handle.buf` değişebilir. Önizleme modundan çıkarken son `handle:close()` çağrısı önceki buffer’ı geri getirir. Pencere kapanışında sağlayıcı kendi kaynaklarını bırakır.
- Video karesi ve müzik kapağı için `ffmpeg` ve `ffprobe` gerekir. Telescope kullanıyorsanız [hazır uzantıyı](../lua/telescope/_extensions/nvgui.lua) `require("telescope").load_extension("nvgui")` ile yükleyebilirsiniz.

## Tek buffer’da uygulama

Kendi pencerelerini ve tuşlarını yöneten tam ekran eklentiler için [uygulama kitini](APP_KIT.md) (`nvgui.app`) kullanın.

## Alt modüller

Aşağıdaki işlevler ilgili `require("nvgui.…")` modülünden çağrılır. Modül işlevlerinde nokta, dönen nesnelerin yöntemlerinde iki nokta kullanın.

| Modül | Kullanım |
|---|---|
| [nvgui.image](../lua/nvgui/image.lua) ve [nvgui.pdf](../lua/nvgui/pdf.lua) | `supported(path)` uzantıyı, `available()` kullanılabilirliği denetler. `open(path?, opts?)` geçerli pencereyi, `attach(win, path, opts?)` verilen pencereyi kullanır. Sonuç `nil` veya `buf`, `:set(next_path)`, `:close()` sunan bir nesnedir. Her ikisi de `cmd` ve `cwd` alır. PDF için ayrıca `preview`, `remember`, `reload`, `password_prompt` vardır. |
| [nvgui.typst](../lua/nvgui/typst.lua) | `setup({ follow_cursor = true, debounce_ms = 30, cmd = "nvgui-typst" })` varsayılanları gösterir. `open(src_buf?, opts?)` bir .typ buffer’ı için oturum veya `nil` döndürür. `opts.root` ve `opts.cwd` proje kökü ve çalışma dizinini belirler. `get(src_buf?)`, `set_follow_cursor(enabled, src_buf?)`, `close(src_buf?)` ile yönetin. |
| [nvgui.music](../lua/nvgui/music.lua) | `open({ path }, { open_window = false })` yeni liste penceresi açmadan parça ekler ve buffer numarası veya `nil` döndürür. `play_index(0)` ilk parçayı seçer. `pause()`, `next()`, `prev()`, `seek(delta)`, `volume(n)`, `stop()`, `toggle_mute()`, `cycle_repeat()`, `toggle_shuffle()` oynatmayı yönetir. `status()` durum satırı için dize verir. `close_window()` pencereyi, `close()` oturumu kapatır. |
| [nvgui.video](../lua/nvgui/video.lua) | `open({ path_or_url }, { placement = "split", pause_hidden = true })` mpv oturumu veya `nil` döndürür. `current()` ile etkin oturumu alın ve varsa `session:close()` ile kapatın. |

## Doğrulama

Depo kökünde aşağıdaki komut grafik sunucusu olmadan Lua köprüsünü sahte RPC ile sınar.

```sh
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$PWD" -l tests/lua/test_nvgui.lua
```

Gerçek kanal, medya ve belge testleri için `tests/lua/run.sh` kullanın. [Grafik senaryoları](../tests/e2e/all.sh) gerçek pencere ve girdi davranışını sınar. `_attach`, `_detach`, `_on_*` ve `_helpers` köprü veya test içindir. Eklentiler bunları çağırmamalıdır.
