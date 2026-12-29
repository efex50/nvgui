# Performans ölçümleri

`tests/perf/run.sh [video scroll startup remote]` ölçümleri release derlemesiyle, podman içinde
ekransız Sway'de (host GPU'su `/dev/dri` ile) yapar; ham sonuçlar `tests/perf/results/*.json`,
aşağıdaki tablolar bunlardan üretilir.

- Kare aralığı, `WAYLAND_DEBUG` günlüğünde en çok `commit` alan yüzeyin ardışık commit'leri
  arasındaki süredir (istemci tarafı; ekrana çıkış anı değil). Günlükleme iki kipte de açıktır.
- Ekransız çıkış 60 Hz'dir; 1280x800'e sığdırılan 4K klipler çözme yükünü ölçer, 4K ekranı değil.
- Klipler `testsrc2` + `libopenh264`; gerçek içerik farklı davranabilir.
- Uzak yol aynı makinede `sshd` + gecikme vekili üzerindendir; bayt sayacı yalnızca sunucudan
  istemciye giden şifreli TCP verisini sayar.
- Makine paylaşımlıysa yük ortalamasına bakın; yüksek yükte kuyruk değerleri şişer.

<!-- olcum-basi -->
### Video (5 sn'lik pencere)

| video | kip | atılan kare | çözücü atılan | hwdec | kare aralığı ms (p50/p95/p99/en büyük) | CPU % | RSS MiB |
|---|---|---|---|---|---|---|---|
| 1080p60 | mpv tek | 0 | 0 | no | 16.67 / 16.82 / 16.94 / 17.38 | mpv 36.6 | mpv 222.1 |
| 1080p60 | nvgui içinde | 0 | 0 | no | 16.66 / 17.13 / 17.48 / 17.49 | nvgui 10.0, mpv 31.6, nvim 0.6 | nvgui 69.1, mpv 217.7, nvim 13.0 |
| 2160p30 | mpv tek | 0 | 0 | no | 33.33 / 33.64 / 33.82 / 34.04 | mpv 51.1 | mpv 287.8 |
| 2160p30 | nvgui içinde | 0 | 0 | no | 33.37 / 33.98 / 34.33 / 34.45 | nvgui 5.4, mpv 49.0, nvim 0.4 | nvgui 69.1, mpv 287.5, nvim 13.9 |
| 2160p60 | mpv tek | 0 | 0 | no | 16.67 / 16.77 / 16.82 / 16.86 | mpv 94.7 | mpv 288.2 |
| 2160p60 | nvgui içinde | 0 | 0 | no | 16.68 / 17.05 / 17.35 / 17.5 | nvgui 10.0, mpv 93.0, nvim 0.8 | nvgui 70.1, mpv 284.2, nvim 14.0 |

Ölçüm anındaki yük ortalaması: [2.9, 2.7, 4.7] (16 çekirdek).

### Video açma ve geçiş

Komuttan ilk kareye geçen süre (split içinde, 1080p60 / 2160p30, ms):

| yol | 1080p | 2160p |
|---|---|---|
| her video için yeni mpv | 338 | 419 |
| penceresiz bekleyen mpv | 193 | 325 |
| penceresi de hazır bekleyen mpv (kullanılan) | 81 | 178 |

Duraklatılmış videoya dönüşte donuk kare zaten ekrandadır. Oynatma 1080p'de 0,12–0,53 sn, 2160p'de
en çok yaklaşık 1,3 sn sonra sürer; süre önceki anahtar kareye uzaklığa bağlıdır. Bekleyen mpv
17–25 MB özel bellek kullanır ve CPU harcamaz. Video gösterip duraklayan mpv 1080p'de yaklaşık 165 MB,
2160p'de 450 MB tutar.

### Sürekli kaydırma (üç pencere, 16 ms'de bir `<C-e>`)

| kare aralığı ms (p50/p95/p99/en büyük) | kare başına nvgui CPU ms | CPU % | RSS MiB |
|---|---|---|---|
| 16.43 / 17.23 / 17.78 / 21.06 | 2.17 | nvgui 13.2, nvim 15.2 | nvgui 70.5, nvim 66.9 |

Ölçüm anındaki yük ortalaması: [2.5, 2.6, 4.7] (16 çekirdek).

### Yerel açılış

| ölçü | ms (p50/p95/p99/en büyük) |
|---|---|
| süreç başlatma → ekranda yazı | 118.9 / 157.83 / 157.83 / 157.83 |
| oturum kurulumu → ilk çizim (nvgui günlüğü) | 69.0 / 110 / 110 / 110 |

İlk satır ekran okumayı (~17.2 ms) içerir.

Ölçüm anındaki yük ortalaması: [2.5, 2.6, 4.7] (16 çekirdek).

### Uzak oturum (sunucudan istemciye)

| tek yön gecikme | açılış ms | tuş→ekran ms (p50/p95/p99/en büyük) | ekran okuma ms | boşta B/sn | tuş başına B | kaydırmada B/sn |
|---|---|---|---|---|---|---|
| 0 ms | 466 | 15.93 / 16.68 / 16.89 / 16.89 | 7.4 | 0 | 1300 | 1403630 |
| 20 ms | 1194 | 75.91 / 77.02 / 77.51 / 77.51 | 9.3 | 0 | 1302 | 1207721 |
| 50 ms | 2470 | 130.53 / 132.87 / 132.9 / 132.9 | 7.9 | 0 | 1299 | 494773 |

Ölçüm anındaki yük ortalaması: [1.5, 2.3, 4.5] (16 çekirdek).
<!-- olcum-sonu -->

## Açılış

Komuttan ekranda yazıya, AMD Rembrandt, 314 font dosyası, eklentili Neovim ayarı, 25 açılışın ortancası: 0.1.0-59'da 204 ms, 0.1.0-128'de 98 ms, sonra 69 ms.

- Vulkan yükleyicisi kurulu bütün sürücüleri (Fedora'da 13) açar. `crates/core/src/drivers.rs` yalnızca takılı kartınkini seçer; iki kart varsa ekranı süreni. Emin olunamazsa ya da sürücü kartı açamazsa hepsine bakılır.
- Font listesi `~/.cache/nvgui/fonts` dosyasındadır; font klasörü ya da fontconfig ayarı değişince yeniden taranır. Düz metin varsayılan ailenin yüzleriyle çizilir, tam liste arkada hazırlanır.
- Neovim ilk iş olarak, GPU pencereden önce açılır. İlk içerik 120 ms içinde gelirse boş kare hiç çizilmez.


## Bulunan darboğaz: her karede bellek ayırma

Sürekli kaydırmada `perf record -e cpu-clock:u` (release, kendi süresi) ile nvgui'nin CPU zamanı:
`malloc`/`free`/`realloc` ailesi toplamda yaklaşık %20-25, ek olarak `Vec<GridCell>::clone` %5,9.
Nedenleri:

1. Her `flush`'ta bütün grid'ler hücre metinleriyle birlikte yeniden ayrılıp kopyalanıyordu
   (`published_grids = pending_grids.clone()`). Artık `clone_from` mevcut tamponları kullanıyor.
2. Şekillendirme önbelleği her hücrede anahtar için `String` ve dönüşte glif `Vec`'i ayırıyordu.
   Artık `&str` ile aranıyor ve `Rc` dönüyor.
3. Vurgu tablosuna her hücrede karma hesabıyla bakılıyordu; komşu hücrede aynıysa atlanıyor.

Aynı koşulda, art arda üçer ölçüm (6 sn, üç pencere, 16 ms'de bir `<C-e>`, yük ortalaması 3-5):

| | nvgui CPU % | kare başına CPU ms | kare aralığı p95 ms |
|---|---|---|---|
| önce | 19,8 / 19,2 / 19,3 | 3,25 / 3,15 / 3,16 | 17,08 / 17,15 / 17,17 |
| sonra | 13,2 / 12,7 / 12,5 | 2,16 / 2,08 / 2,05 | 17,11 / 17,01 / 17,11 |

Kare başına CPU süresi yaklaşık üçte bir azaldı; kare aralığı zaten 60 Hz'e bağlı olduğundan değişmedi.
Kalan en büyük kalemler glif yerleştirme (`emit_cluster`, `get_or_build`) ve SipHash'li glif atlası
aramalarıdır.
