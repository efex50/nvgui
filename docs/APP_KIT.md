# Uygulama kiti: tek buffer'da uygulama

`nvgui.app` ile bir Lua eklentisi tek Neovim buffer'ında kendi pencerelerini, düzenini, odağını ve tuşlarını yönetir; resim ve video hücrelere yerleşir. İç pencereler Neovim penceresi değildir. Uygulama pikselle uğraşmaz, yalnız satır ve sütun bilir.

- `i`: uygulama kipi. Bütün tuşlar (Space dahil) uygulamanındır.
- `<C-\><C-n>`: normal kip. Leader, `<C-w>` ve öteki eşlemeler kullanıcınındır.
- nvgui yoksa aynı uygulama terminalde çalışır; resim ve video yerine `alt` metni görünür.

```lua
local ui = require("nvgui.app")
local layout = require("nvgui.app.layout")

local app = ui.new({ title = "Örnek", placement = "tab" })
local liste = app:window({ row = 0, col = 0, rows = 1, cols = 1, border = "rounded", title = "Liste" })
local yan = app:window({ row = 0, col = 0, rows = 1, cols = 1 })
yan:surface({ image = "kapak.jpg", alt = "kapak" })

app:render(function()
  local sol, sag = layout.cols(app:root(), { { flex = 2 }, { flex = 1, min = 20 } })
  liste:set_rect(sol)
  yan:set_rect(sag)
  liste:clear()
  liste:put(0, 0, "ilk satır", { bold = true })
end)

app:bind("q", function() app:close() end)
app:bind("?", function()
  local r = layout.center(app:root(), 6, 30)
  app:window({ row = r.row, col = r.col, rows = r.rows, cols = r.cols, z = 10, border = "single" }):put(0, 1, "q  çık")
end)
```

Çalışan örnek: [`examples/app-kit/demo.lua`](../examples/app-kit/demo.lua). Bu kitle yazılmış eklenti: [ytmusic.nvim](https://github.com/efex50/ytmusic.nvim).

## Uygulama

`ui.new({ title, placement = "current"|"split"|"vsplit"|"tab", enter = true, mouse = true, on_error })`

| İmza | Davranış |
|---|---|
| `app:size()`, `app:root()` | `satır, sütun`; terminalin tamamını kaplayan kök pencere |
| `app:window(o)`, `app:surface(o)` | Kökün çocuğu |
| `app:render(fn)`, `app:invalidate()`, `app:commit()` | Çizim işlevi; birleştirilmiş çizim isteği; hemen çizim |
| `app:bind(tuş, fn)`, `app:on(olay, fn)` | Kaldıran işlevi döndürür. `bind` eşleşirse `key` olayı gelmez |
| `app:focus(win)`, `app:focused()` | Yalnız kayıt ve imleç içindir; tuşlar pencerelere dağıtılmaz |
| `app:enter()`, `app:leave()`, `app:close()`, `app:closed()` | Kip ve yaşam döngüsü |

Olaylar: `key {key, text}`, `paste {text}`, `mouse {kind, button, row, col, win, local_row, local_col, dy}` (`kind`: `press`, `release`, `drag`, `wheel`), `resize {rows, cols}`, `mode {mode = "app"|"normal"}`, `close`.

## Pencere

`app:window({ row, col, rows, cols, z = 0, border = "single"|"rounded", title, bg, hidden })`

- Konum ebeveynin içine göredir ve ebeveynce kırpılır; `win:window(o)` iç içe pencere açar.
- `z` kardeşler arasındadır, eşitlikte son açılan üsttedir. Pencere opaktır: boşlukları da altındakini (resim ve video dahil) örter.
- `win:size()`, `win.lines`, `win.columns`: kenarlığın içi.
- `put(satır, sütun, metin, stil)`, `write(metin, stil)`, `clear(stil)`, `cursor(satır, sütun)`, `move`, `resize`, `set_rect`, `set_z`, `show`, `hide`, `close`.
- Stil: `{ fg = "#rrggbb", bg, bold, italic, underline, reverse }` ya da vurgu grubu adı.

`layout.rows/cols(alan, { { size = n | percent = n | flex = n, min, max }, … }, { gap })`, `layout.center(alan, satır, sütun)`, `layout.inset(rect, üst, sağ, alt, sol)` dikdörtgen döndürür.

## Resim ve video

`win:surface({ image | video | source, row, col, rows, cols, z, alt, paused })`

`source`, var olan bir canvas ya da Wayland yüzeyinin buffer numarasıdır. Boyut verilmezse pencerenin içi kaplanır. İçerik oranı korunarak ortalanır. `move`, `resize`, `set_rect`, `set_z`, `show`, `hide`, `set_image(yol)`, `play`, `pause`, `remove`. Görünmeyen yüzeyin üreticisi çizmez. Tıklamalar yüzeye değil uygulamaya gelir. Uygulama başına en çok 111 yüzey.

## Rust, Python ve öteki terminal programları

`require("nvgui.app").run({ "program", "argüman" }, { title, placement = "tab", cwd, env, on_exit, enter = true })` programı kabuksuz bir terminal buffer'ında açar; kipler ve leader yukarıdaki gibidir. `{ buf, job, close(), closed() }` ya da `nil, hata` döndürür. Program 0 ile çıkınca buffer kapanır, hata koduyla çıkınca okunabilsin diye açık kalır.

Program resim ve video göstermek için [ratatui-nvgui](../bindings/ratatui-nvgui/README.md) ya da [textual-nvgui](../bindings/textual-nvgui/README.md) kullanır; elle açılmış `:terminal` içinde de çalışırlar. Başka diller `$NVIM` soketinden `require("nvgui.embed")` işlevlerini (`hello`, `set`, `video`, `remove`, `bye`) çağırıp aşağıdaki hücreleri yazabilir. En küçük örnek: [`tests/e2e/app_term.sh`](../tests/e2e/app_term.sh) içindeki `program.py`. tmux içinden çalışmaz.

## Nasıl çalışır

Yüzeyin göründüğü her hücreye bir yer tutucu yazılır: `U+10EEEE` ve ardından `U+0300 + n` ile kodlanmış kimlik, satır, sütun/112, sütun%112. nvgui kayıtlı uygulamanın hücrelerinde bu işareti görünce resmin o parçasını çizer. Metin ve resim aynı ızgarada olduğu için örtme, kaydırma, bölme ve sekme değişimi kendiliğinden doğrudur. Kayıt `embed {app, id, source, rows, cols}` ve `embed_remove {app, id}` bildirimleriyle yapılır; kaydı olmayan buffer'daki işaretler (ör. `cat` ile basılan dosya) hiçbir şey göstermez.

## Sınırlar

- Pencere ve yüzeyler opaktır; yarı saydam menü arkasından video görünmez.
- Lua ana iş parçacığında koşar: ağ ve ağır iş `vim.system` ya da ayrı süreçte olmalıdır.
- Normal kipte yüzeyin üstünden kopyalanan metne yer tutucu karakterler karışır.
- Tek `Esc` 50 ms sonra iletilir. `Ctrl+Enter` ve `Shift+Enter`, `Enter` olarak gelebilir.
