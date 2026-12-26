# nvgui

Neovim'i çalışma alanı yöneticisi olarak kullanan GUI. Wayland uygulamaları (PDF, video, tarayıcı) ve piksel canvas'ları Neovim split'lerinin içinde, buffer olarak yaşar. Rust, wgpu ve Smithay ile yazılır.

**Durum:** tasarım ve derlenen iskelet. Tipler ve arayüzler var, davranış yok.

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — kararlar, sahiplik, protokoller
- [docs/ROADMAP.md](docs/ROADMAP.md) — kilometre taşları ve iş paketleri
- [AGENTS.md](AGENTS.md) — kod yazan ajanlar için kurallar
- `../docs/` — bu tasarımın dayandığı beş özgün plan. Çelişkide `ARCHITECTURE.md` geçerlidir.

## Derleme

```sh
scripts/dev cargo test --workspace   # podman, ek kurulum gerekmez
```

Host'ta derlemek için `libxkbcommon-devel` gerekir (Fedora). Onsuz kütüphaneler derlenir ama compositor içeren binary linklenmez.
