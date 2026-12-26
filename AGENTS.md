# Ajan kuralları

1. Önce `docs/ARCHITECTURE.md`, sonra `docs/ROADMAP.md` içindeki paketini oku.
2. Yalnızca paketindeki dosyalara yaz. Ortak tip, `lib.rs` veya `Cargo.toml` değişikliği gerekiyorsa kendin yapma, raporunda iste.
3. Alt sistem crate'leri birbirine bağımlı olmaz. `nvgui-core` dış kütüphane almaz (`thiserror` hariç).
4. `unsafe` yalnızca mmap, FD aktarımı, GPU paylaşımı ve PDFium FFI (`apps/nvgui-pdf/src/ffi.rs`) içinde; her blokta gerekçe yorumu.
5. İstemciden veya soketten gelen veriyle `unwrap`/`panic` yok. Hata tek surface'i `Failed` yapar.
6. smithay 0.7 ve wgpu 31 API adlarını tahmin etme; `~/.cargo/registry/src` altındaki kaynaktan doğrula.
7. Bitirmeden: `scripts/host cargo test -p <crate>`, `scripts/host cargo clippy -p <crate> --all-targets`, `cargo fmt --check`. Çalışmayan testi raporla, gizleme.
8. Commit atma, branch değiştirme, `podman` ve arka plan sunucusu bırakma. Testte açtığın süreci kendin kapat.
9. Test bir dakikadan uzun sürmesin. Takılabilecek her testte zaman aşımı olsun.
