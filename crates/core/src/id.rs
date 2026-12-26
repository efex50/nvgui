//! Kimlikler. Neovim'in verdiği kimlikler ile bizim ürettiklerimiz ayrı tiplerdir.

/// `ext_multigrid` grid numarası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GridId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WinId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BufId(pub i64);

/// Grafik kaynağının kalıcı kimliği. `BufId`'den bağımsızdır, yeniden kullanılmaz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SurfaceId(pub u64);

/// Asenkron her kaynak mesajı bunu taşır. `generation` eşleşmiyorsa mesaj düşürülür;
/// böylece eski sürecin geciken kapanışı yeniden başlatılmış uygulamayı silemez.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SurfaceRef {
    pub id: SurfaceId,
    pub generation: u64,
}

/// Bir surface içindeki parça: 0 kök, diğerleri alt yüzeyler ve popup'lar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PartId(pub u32);

/// GPU texture anahtarı.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ImageKey {
    pub owner: SurfaceRef,
    pub part: PartId,
}
