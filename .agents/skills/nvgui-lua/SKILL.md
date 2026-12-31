---
name: nvgui-lua
description: nvgui için Neovim Lua eklentileri yazarken, seçicilere grafik önizleme eklerken veya Wayland ve Canvas entegrasyonlarındaki odak, mesaj ve yaşam döngüsü hatalarını incelerken kullan.
---

# nvgui Lua eklentisi geliştirme

Depo kökünü bu dosyanın üç dizin üstünde bul. [Lua API rehberinden](../../../docs/LUA_API.md) ilgili örneği seç. Ana modülün dışarı açtığı işlevleri `lua/nvgui/init.lua` içinde doğrula. Bu depoda değişiklik yaparken [ajan kurallarını](../../../AGENTS.md) uygula.

## En küçük uygun entegrasyonu seç

- Dosya türüne göre açmak için `require("nvgui").open(path)` kullan. Özel uzantı yönlendirmesini `handlers` ile yap. Fonksiyon biçiminde tam argv döndür. Kullanıcı yollarını kabuk komutuyla birleştirme.
- Seçicinin kendi penceresi varsa `require("nvgui.preview").attach(win, path)` çağır. Sonuç `nil` ise seçicinin standart önizlemesine dön. Aynı pencereyi yeniden kullan. Seçici açıkken önizlemeyi sonlandırıyorsan son nesnenin `:close()` yöntemini çağır. Örnek için `lua/telescope/_extensions/nvgui.lua` dosyasına bak.
- Var olan bir Wayland programı için `gui.spawn({ argv = { ... } })` kullan. Girdi sorunlarında önce Neovim normal modu ile uygulama odağını ayrı sına. Proxy’yi düzenlenebilir yapmak E21’in altında yatan yönlendirme veya pano sorununu çözmez.
- Kendi pencereleri, düzeni ve tuşları olan tam bir uygulama için `require("nvgui.app")` kullan. Çok sayıda Neovim penceresi ve buffer eşlemesi kurma; Space dahil tuşlar uygulama kipinde uygulamaya gider, normal kipte leader kullanıcıda kalır. [Uygulama kiti](../../../docs/APP_KIT.md) ve `examples/app-kit/demo.lua` dosyasına bak. Rust (ratatui) ya da Python (Textual) uygulaması için `require("nvgui.app").run({ ... })` ile `bindings/` altındaki kütüphaneleri kullan.
- Özel çizim gerekiyorsa `gui.canvas(opts)` ile üreticiyi başlat. Çizim döngüsü için `examples/canvas-triangle`, iki yönlü mesajlar için `lua/nvgui/image.lua` ve `apps/nvgui-image` örneklerini izle. Mesaj biçimini iki uçta eşleştir. Lua üzerinden piksel taşıma.

## Yaşam döngüsünü koru

1. Paylaşılan Neovim yapılandırmasında `pcall(require, "nvgui")` ve `gui.is_attached()` ile bağlantısız durumu ele al. Eklenti kodunda köprünün `_attach` veya `_on_*` girişlerini çağırma.
2. Yüzeyi buffer kimliğiyle, kaydırma ve ölçeği pencere kimliğiyle izle. Gecikmiş callback içinde pencerenin hâlâ beklenen buffer’ı gösterdiğini kontrol et. Tuşları ilgili buffer’a bağla.
3. Üreticinin hazır olduğunu oluşturma çağrısının dönüşünden çıkarma. Durum için `:on("state", fn)` kullan. `exit` ve buffer silme yolları aynı temizliği güvenle tekrar çağırabilsin. Sahip olduğun zamanlayıcıları, işleri ve autocmd gruplarını bırak.
4. Canvas mesajlarını beklenen şemaya göre doğrula. Hızlı seçimlerde geçersiz kalan eski yanıtları at. `:zoom()` mutlak ölçek alır. Göreli yakınlaştırma için `:view(win).zoom` değerinden başla.

## Değişikliği sına

Depo kökünde ilgili `tests/lua/test_*.lua` dosyasını çalıştır. Aşağıdaki örnek temel köprüyü sınar.

```sh
timeout 30 nvim --clean -n --headless -u NONE --cmd "set rtp+=$PWD" -l tests/lua/test_nvgui.lua
```

Seçicide hızlı dosya değişimini, desteklenmeyen dosyaya geçişi ve kapanışı sına. Gerçek IPC için `test_rpc.lua`, grafik doğrulama için `tests/e2e/` altında ilgili senaryoyu seç. Sahte RPC testinin doğrulayamadığı odak, görüntü ve süreç davranışlarını raporda ayır.
