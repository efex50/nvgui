# Fedora dışında paketleme

Fedora için RPM (`scripts/rpm`) ve taşınabilir zip (`scripts/dist`) zaten var. Bu belge diğer hedefleri karşılaştırır. Sürümler 2026-12-29'da bağlantılı kaynaklardan okundu; karar vermeden önce yeniden bakın.

## Bağımlılıklar

nvgui Neovim **0.13 ya da üstünü** ister. Belirleyici olan budur.

| Dağıtım | neovim | glibc | mpv | waypipe | vulkan-loader |
|---|---|---|---|---|---|
| Arch (extra) | **0.13.0** | 2.44 | 0.42.0 | 0.11.4 | 1.4.370 |
| Debian 13 (stable) | 0.10.4 | 2.41 | 0.40.0 | 0.9.2 | 1.4.309 |
| Debian testing/sid | 0.12.7 | 2.44 | 0.42.0 | 0.11.3 | 1.4.363 |
| Ubuntu 26.04 LTS | 0.11.6 | 2.42–2.43 | 0.41.0 | 0.11.0 | 1.4.341 |
| Ubuntu 26.10 | 0.12.4 | 2.43–2.44 | 0.41.0 | 0.11.0 | 1.4.357 |
| NixOS unstable | **0.13.0** | 2.44 | 0.42.0 | 0.11.3 | 1.4.363 |
| NixOS 26.11 | 0.12.7 | 2.44 | 0.42.0 | 0.11.3 | 1.4.363 |

Kaynaklar: [Arch neovim](https://archlinux.org/packages/extra/x86_64/neovim/), [Debian](https://packages.debian.org/search?keywords=neovim), [Ubuntu](https://packages.ubuntu.com/search?keywords=neovim), [nixpkgs](https://search.nixos.org/packages?channel=unstable&query=neovim), [Repology neovim](https://repology.org/project/neovim/versions), [Repology waypipe](https://repology.org/project/waypipe/versions).

PDFium hiçbirinde ortak bir sistem paketi olarak varsayılamaz (Arch resmî depolarında yok). Her pakette `scripts/fetch-pdfium` ile aynı [pdfium-binaries sürümü](https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium%2F8230) ve sha256 kullanılır; `libpdfium.so`, ikiliye göre `../lib/` altında durur.

Zip paketi Debian 12 üzerinde derlenir (glibc 2.36); glibc bu yüzden hiçbir hedefte engel değildir.

## Karşılaştırma

| Hedef | Neovim 0.13 | Bakım maliyeti | Sınırlar |
|---|---|---|---|
| Arch PKGBUILD | resmî depoda | Düşük: tek dosya, her sürümde commit ve sha256 | Yuvarlanan dağıtım; kitaplık ABI değişince yeniden derlemek gerekir |
| Debian/Ubuntu `.deb` | **yok** | Yüksek: neovim'i de dağıtmak ya da kullanıcıya ayrıca kurdurmak, iki dağıtım ve sürüm matrisi, depo imzalama | Bağımlılık olarak `neovim (>= 0.13)` yazılırsa paket kurulamaz |
| Nix (flake) | unstable'da var | Orta: `buildRustPackage`, `dlopen` edilen Vulkan/Wayland için sarmalayıcı, hazır PDFium için `autoPatchelfHook` | NixOS dışında GPU sürücüsü ek ayar ister; [nixpkgs](https://nixos.org/manual/nixpkgs/stable/) |
| Flatpak | Flathub'daki Neovim ayrı bir uygulama; nvim pakete gömülmeli | Yüksek: manifest, çevrimdışı cargo kaynak listesi, runtime yükseltmeleri | Aşağıda |
| AppImage | gömülmeli | Orta-yüksek: nvim, PDFium ve kitaplıkları toplamak, güncellemeleri kendimiz izlemek | Vulkan sürücüsü ve Mesa gömülmez; [en eski hedefte derleme](https://docs.appimage.org/reference/best-practices.html) ve [FUSE](https://docs.appimage.org/user-guide/troubleshooting/fuse.html) gereksinimi |

**Flatpak sınırları.** nvgui'nin işi başka programları alt süreç olarak başlatıp kendi Wayland compositor'ında göstermektir (`:Nvgui run`, mpv, canvas üreticileri, eklenti betikleri). [Kum havuzunda](https://docs.flatpak.org/en/latest/sandbox-permissions.html) yalnızca pakete ve runtime'a konan programlar görünür. Host programları için [`flatpak-spawn --host`](https://docs.flatpak.org/en/latest/flatpak-command-reference.html) ve `org.freedesktop.Flatpak` izni gerekir: bu yalıtımı fiilen kaldırır, ayrıca host sürecine nvgui'nin surface başına açtığı `WAYLAND_DISPLAY` ve canvas soketlerinin yolları da taşınmalıdır (kum havuzunun içindeki `$XDG_RUNTIME_DIR` host'tan aynı yolda görünmez). Kullanıcının nvim ayarı, eklentileri ve LSP sunucuları da içeriden erişilemez.

## Seçim: Arch

1. Neovim 0.13, mpv, ffmpeg, waypipe ve Vulkan sürücüleri resmî depolarda; paketin kendisi yalnız nvgui ve PDFium taşır.
2. Debian ve Ubuntu'nun hiçbir sürümünde neovim 0.13 yok; `.deb` ancak Neovim'i de dağıtırsak işe yarar. Debian testing'e 0.13 girince yeniden değerlendirilmeli.
3. Bakım tek dosyadır ve temiz konteynerde uçtan uca sınanabilir.

Sıradaki aday Nix'tir (unstable'da 0.13 hazır).

## Arch paketi

`packaging/arch/`:

```sh
cd packaging/arch && makepkg -si          # sabit commit'ten derle ve kur
./update-source.sh                        # PKGBUILD'i origin/main'e sabitle
./test.sh                                 # temiz konteynerde çalışma ağacını sına
./test.sh --pinned                        # PKGBUILD'i olduğu gibi sına
```

Kaynak commit arşivi ve PDFium sha256 ile sabittir, bağımlılıklar `cargo --locked` / `--frozen` ile `Cargo.lock`'tan gelir. Dosya düzeni RPM ile aynıdır: `/usr/lib/nvgui/{bin,lib,share}`, `/usr/bin/nvgui`. mpv, ffmpeg, waypipe, ssh ve Python `optdepends`'tir.

`test.sh` resmî `archlinux` imajında: derler, `pacman -U` ile kurar, `nvgui --version` ve `require("nvgui")`'yi denetler, ekransız Sway'de pencereyi açar, PDF sayfasını (PDFium) ve Lua eklentisi + Python üreticisini doğrular, `pacman -Rns` sonrası dosya kalmadığını denetler. GPU yerine lavapipe kullanılır; gerçek sürücüler bu sınamanın dışındadır. Çıktılar `target/arch/` altındadır.

Yayınlama (AUR, depo, release) bu pakete dahil değildir.
