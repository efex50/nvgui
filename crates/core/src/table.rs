//! Surface kimliği, yaşam döngüsü geçişleri, `win <-> buf <-> surface` eşlemesi
//! ve pencere başına viewport/odak takibi.

use crate::grid::Grids;
use crate::id::{BufId, GridId, SurfaceId, SurfaceRef, WinId};
use crate::surface::{SurfaceEntry, SurfaceKind, SurfaceState};
use crate::viewport::ViewportState;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TableError {
    #[error("bilinmeyen surface: {0:?}")]
    UnknownSurface(SurfaceId),
    #[error("eski veya geçersiz surface nesli: {0:?}")]
    StaleSurface(SurfaceRef),
    #[error("geçersiz durum geçişi ({id:?}): {from:?} -> {to:?}")]
    InvalidTransition {
        id: SurfaceId,
        from: SurfaceState,
        to: SurfaceState,
    },
    #[error("surface bu durumdan yeniden başlatılamaz ({id:?}): {state:?}")]
    InvalidRestart { id: SurfaceId, state: SurfaceState },
    #[error("surface nesil sayacı taştı: {0:?}")]
    GenerationOverflow(SurfaceId),
}

/// `docs/ARCHITECTURE.md §5` durum geçiş kuralları:
/// `Initializing -> Ready <-> Suspended`; her canlı durumdan `Failed`,
/// `Disconnected` veya `Closing`'e geçilir.
fn can_transition(from: &SurfaceState, to: &SurfaceState) -> bool {
    match from {
        SurfaceState::Initializing => matches!(
            to,
            SurfaceState::Ready
                | SurfaceState::Failed(_)
                | SurfaceState::Disconnected
                | SurfaceState::Closing
        ),
        SurfaceState::Ready => matches!(
            to,
            SurfaceState::Suspended
                | SurfaceState::Failed(_)
                | SurfaceState::Disconnected
                | SurfaceState::Closing
        ),
        SurfaceState::Suspended => matches!(
            to,
            SurfaceState::Ready
                | SurfaceState::Failed(_)
                | SurfaceState::Disconnected
                | SurfaceState::Closing
        ),
        SurfaceState::Failed(_) | SurfaceState::Disconnected | SurfaceState::Closing => false,
    }
}

#[derive(Debug, Clone)]
pub struct SurfaceTable {
    next_id: u64,
    surfaces: HashMap<SurfaceId, SurfaceEntry>,
    buf_to_surface: HashMap<BufId, SurfaceId>,
    win_to_buf: HashMap<WinId, BufId>,
    viewports: HashMap<WinId, ViewportState>,
    /// En eski odaklanan başta, en son odaklanan sonda.
    focus_order: Vec<WinId>,
}

impl Default for SurfaceTable {
    fn default() -> Self {
        Self::new()
    }
}

impl SurfaceTable {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            surfaces: HashMap::new(),
            buf_to_surface: HashMap::new(),
            win_to_buf: HashMap::new(),
            viewports: HashMap::new(),
            focus_order: Vec::new(),
        }
    }

    /// Yeni bir surface kimliği ayırır; eski kimlikler hiçbir zaman yeniden kullanılmaz.
    /// Aynı buffer'a bağlı önceki bir surface varsa tablodan çıkarılır ve eski nesil geçersiz olur.
    pub fn allocate(&mut self, kind: SurfaceKind, buf: BufId) -> SurfaceRef {
        if let Some(old_id) = self.buf_to_surface.remove(&buf) {
            self.surfaces.remove(&old_id);
        }
        let id = SurfaceId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        let surface = SurfaceRef { id, generation: 1 };
        self.surfaces.insert(
            id,
            SurfaceEntry {
                surface,
                owner: buf,
                kind,
                state: SurfaceState::Initializing,
            },
        );
        self.buf_to_surface.insert(buf, id);
        surface
    }

    /// Tabloda yeri olmayan, yalnızca görüntü anahtarı olarak kullanılan kimlik.
    pub fn reserve(&mut self) -> SurfaceRef {
        let id = SurfaceId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        SurfaceRef { id, generation: 1 }
    }

    /// Surface'i `to` buffer'ına taşır. Eski buffer'a görüntüsü kalsın diye yeni bir surface
    /// verilir; `(kalan, to'nun önceki surface'i)` döner.
    pub fn move_surface(
        &mut self,
        surface: SurfaceRef,
        to: BufId,
    ) -> Option<(SurfaceRef, Option<SurfaceRef>)> {
        let from = self.surfaces.get(&surface.id)?.owner;
        if !self.is_current(surface) || from == to {
            return None;
        }
        let replaced = self
            .buf_to_surface
            .remove(&to)
            .and_then(|id| self.surfaces.remove(&id))
            .map(|entry| entry.surface);
        let mut entry = self.surfaces.remove(&surface.id)?;
        let still = self.allocate(entry.kind, from);
        self.surfaces.get_mut(&still.id)?.state = SurfaceState::Ready;
        entry.owner = to;
        self.surfaces.insert(surface.id, entry);
        self.buf_to_surface.insert(to, surface.id);
        Some((still, replaced))
    }

    /// `Failed` veya `Disconnected` durumundaki surface'in neslini artırıp `Initializing` yapar.
    pub fn restart(&mut self, id: SurfaceId) -> Result<SurfaceRef, TableError> {
        let entry = self
            .surfaces
            .get_mut(&id)
            .ok_or(TableError::UnknownSurface(id))?;
        if !matches!(
            entry.state,
            SurfaceState::Failed(_) | SurfaceState::Disconnected
        ) {
            return Err(TableError::InvalidRestart {
                id,
                state: entry.state.clone(),
            });
        }
        let next_gen = entry
            .surface
            .generation
            .checked_add(1)
            .ok_or(TableError::GenerationOverflow(id))?;
        entry.surface.generation = next_gen;
        entry.state = SurfaceState::Initializing;
        Ok(entry.surface)
    }

    /// Geçerli nesli doğrulayarak durum geçişi uygular.
    pub fn transition(&mut self, surface: SurfaceRef, to: SurfaceState) -> Result<(), TableError> {
        let entry = self
            .surfaces
            .get_mut(&surface.id)
            .ok_or(TableError::UnknownSurface(surface.id))?;
        if entry.surface != surface {
            return Err(TableError::StaleSurface(surface));
        }
        if !can_transition(&entry.state, &to) {
            return Err(TableError::InvalidTransition {
                id: surface.id,
                from: entry.state.clone(),
                to,
            });
        }
        entry.state = to;
        Ok(())
    }

    pub fn is_current(&self, surface: SurfaceRef) -> bool {
        self.surfaces
            .get(&surface.id)
            .is_some_and(|entry| entry.surface == surface)
    }

    pub fn entry(&self, id: SurfaceId) -> Option<&SurfaceEntry> {
        self.surfaces.get(&id)
    }

    pub fn surface_for_buf(&self, buf: BufId) -> Option<SurfaceRef> {
        self.buf_to_surface
            .get(&buf)
            .and_then(|id| self.surfaces.get(id))
            .map(|entry| entry.surface)
    }

    pub fn buf_for_surface(&self, id: SurfaceId) -> Option<BufId> {
        self.surfaces.get(&id).map(|entry| entry.owner)
    }

    pub fn set_win_buf(&mut self, win: WinId, buf: BufId) {
        self.win_to_buf.insert(win, buf);
    }

    pub fn buf_for_win(&self, win: WinId) -> Option<BufId> {
        self.win_to_buf.get(&win).copied()
    }

    pub fn surface_for_win(&self, win: WinId) -> Option<SurfaceRef> {
        self.buf_for_win(win)
            .and_then(|buf| self.surface_for_buf(buf))
    }

    /// Pencere kapandığında eşlemesini, viewport'unu ve odak kaydını düşürür.
    pub fn win_closed(&mut self, win: WinId) -> Option<BufId> {
        self.viewports.remove(&win);
        self.focus_order.retain(|w| *w != win);
        self.win_to_buf.remove(&win)
    }

    /// Buffer silindiğinde bağlı surface'i ve o buffer'a işaret eden `win -> buf` eşlemelerini kaldırır.
    pub fn buf_wiped(&mut self, buf: BufId) -> Option<SurfaceRef> {
        self.win_to_buf.retain(|_, b| *b != buf);
        let id = self.buf_to_surface.remove(&buf)?;
        self.surfaces.remove(&id).map(|entry| entry.surface)
    }

    /// Surface'i şu an görünür olarak gösteren `(GridId, WinId)` çiftlerini `(z, order, grid)` sırasıyla döner.
    pub fn visible_windows(&self, surface: SurfaceId, grids: &Grids) -> Vec<(GridId, WinId)> {
        let Some(buf) = self.buf_for_surface(surface) else {
            return Vec::new();
        };
        let mut out: Vec<(GridId, WinId, (i32, u64))> = grids
            .placements
            .iter()
            .filter_map(|(grid_id, placement)| {
                if !placement.visible || !grids.grids.contains_key(grid_id) {
                    return None;
                }
                let win = placement.win?;
                if self.win_to_buf.get(&win) == Some(&buf) {
                    Some((*grid_id, win, (placement.z, placement.order)))
                } else {
                    None
                }
            })
            .collect();
        out.sort_by_key(|(grid_id, _, key)| (*key, *grid_id));
        out.into_iter()
            .map(|(grid_id, win, _)| (grid_id, win))
            .collect()
    }

    pub fn viewport(&self, win: WinId) -> ViewportState {
        self.viewports.get(&win).copied().unwrap_or_default()
    }

    pub fn set_viewport(&mut self, win: WinId, viewport: ViewportState) {
        self.viewports.insert(win, viewport.normalized());
    }

    pub fn focus_window(&mut self, win: WinId) {
        self.focus_order.retain(|w| *w != win);
        self.focus_order.push(win);
    }

    pub fn focused_window(&self) -> Option<WinId> {
        self.focus_order.last().copied()
    }

    /// Surface'in boyutunu belirleyen pencere: surface'in buffer'ını gösteren
    /// en son odaklanan pencere; hiçbiri odaklanmadıysa en küçük `WinId`.
    pub fn sizing_window(&self, surface: SurfaceId) -> Option<WinId> {
        let buf = self.buf_for_surface(surface)?;
        if let Some(win) = self
            .focus_order
            .iter()
            .rev()
            .copied()
            .find(|win| self.win_to_buf.get(win) == Some(&buf))
        {
            return Some(win);
        }
        self.win_to_buf
            .iter()
            .filter_map(|(win, b)| (*b == buf).then_some(*win))
            .min_by_key(|win| win.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Point;
    use crate::ui::UiOp;

    #[test]
    fn allocate_ids_never_reused_and_buf_wiped_returns_surface() {
        let mut table = SurfaceTable::new();
        let s1 = table.allocate(SurfaceKind::Canvas, BufId(10));
        let s2 = table.allocate(SurfaceKind::Wayland, BufId(20));
        assert_ne!(s1.id, s2.id);
        assert_eq!(table.surface_for_buf(BufId(10)), Some(s1));
        assert_eq!(table.buf_for_surface(s1.id), Some(BufId(10)));
        assert!(table.is_current(s1));

        assert_eq!(table.buf_wiped(BufId(10)), Some(s1));
        assert!(!table.is_current(s1));
        assert_eq!(table.surface_for_buf(BufId(10)), None);
        assert_eq!(table.buf_for_surface(s1.id), None);
        assert_eq!(table.buf_wiped(BufId(10)), None);

        let s3 = table.allocate(SurfaceKind::Canvas, BufId(10));
        assert_ne!(s3.id, s1.id);
        assert_ne!(s3.id, s2.id);
    }

    #[test]
    fn state_transitions_and_restart_generation() {
        let mut table = SurfaceTable::new();
        let s1 = table.allocate(SurfaceKind::Wayland, BufId(1));

        // Initializing -> Suspended geçersizdir.
        assert!(matches!(
            table.transition(s1, SurfaceState::Suspended),
            Err(TableError::InvalidTransition { .. })
        ));
        assert!(table.transition(s1, SurfaceState::Ready).is_ok());
        assert!(table.transition(s1, SurfaceState::Suspended).is_ok());
        assert!(table.transition(s1, SurfaceState::Ready).is_ok());
        // Ready durumunda restart edilemez.
        assert!(matches!(
            table.restart(s1.id),
            Err(TableError::InvalidRestart { .. })
        ));

        assert!(
            table
                .transition(s1, SurfaceState::Failed("crash".to_owned()))
                .is_ok()
        );
        // Failed durumundan doğrudan Ready'e geçilemez.
        assert!(matches!(
            table.transition(s1, SurfaceState::Ready),
            Err(TableError::InvalidTransition { .. })
        ));

        let s1_restarted = table.restart(s1.id).expect("Failed'dan restart");
        assert_eq!(s1_restarted.id, s1.id);
        assert_eq!(s1_restarted.generation, s1.generation + 1);
        assert!(!table.is_current(s1));
        assert!(table.is_current(s1_restarted));
        assert_eq!(
            table.entry(s1.id).map(|e| &e.state),
            Some(&SurfaceState::Initializing)
        );
        // Eski generation reddedilir.
        assert_eq!(
            table.transition(s1, SurfaceState::Ready),
            Err(TableError::StaleSurface(s1))
        );

        assert!(
            table
                .transition(s1_restarted, SurfaceState::Disconnected)
                .is_ok()
        );
        let s1_third = table.restart(s1.id).expect("Disconnected'dan restart");
        assert_eq!(s1_third.generation, s1_restarted.generation + 1);

        assert!(table.transition(s1_third, SurfaceState::Closing).is_ok());
        assert!(matches!(
            table.restart(s1.id),
            Err(TableError::InvalidRestart { .. })
        ));
        assert!(matches!(
            table.transition(s1_third, SurfaceState::Ready),
            Err(TableError::InvalidTransition { .. })
        ));
    }

    #[test]
    fn visible_windows_focus_sizing_and_cleanup() {
        let mut table = SurfaceTable::new();
        let buf = BufId(42);
        let other_buf = BufId(99);
        let surface = table.allocate(SurfaceKind::Wayland, buf);
        let w1 = WinId(100);
        let w2 = WinId(101);
        let w3 = WinId(102);

        table.set_win_buf(w1, buf);
        table.set_win_buf(w2, buf);
        table.set_win_buf(w3, other_buf);
        assert_eq!(table.surface_for_win(w1), Some(surface));
        assert_eq!(table.surface_for_win(w3), None);

        let mut grids = Grids::default();
        for (gid, win) in [(GridId(2), w1), (GridId(3), w2), (GridId(4), w3)] {
            grids.apply(&UiOp::GridResize {
                grid: gid,
                width: 20,
                height: 10,
            });
            grids.apply(&UiOp::WinPos {
                grid: gid,
                win,
                row: 0,
                col: 0,
                width: 20,
                height: 10,
            });
        }
        assert_eq!(
            table.visible_windows(surface.id, &grids),
            vec![(GridId(2), w1), (GridId(3), w2)]
        );
        grids.apply(&UiOp::WinHide(GridId(2)));
        assert_eq!(
            table.visible_windows(surface.id, &grids),
            vec![(GridId(3), w2)]
        );

        table.focus_window(w1);
        table.focus_window(w2);
        // Farklı buffer'lı w3 odaklansa bile surface'in sizing penceresi w2 kalır.
        table.focus_window(w3);
        assert_eq!(table.focused_window(), Some(w3));
        assert_eq!(table.sizing_window(surface.id), Some(w2));

        table.set_viewport(w1, ViewportState::new(Point { x: 10.0, y: 20.0 }, 1.5));
        assert_eq!(
            table.viewport(w1),
            ViewportState {
                scroll: Point { x: 10.0, y: 20.0 },
                zoom: 1.5,
            }
        );
        assert_eq!(table.viewport(w2), ViewportState::default());

        assert_eq!(table.win_closed(w2), Some(buf));
        assert_eq!(table.buf_for_win(w2), None);
        assert_eq!(table.sizing_window(surface.id), Some(w1));

        // buf_wiped ilişkili win_to_buf eşlemelerini de temizler.
        assert_eq!(table.buf_wiped(buf), Some(surface));
        assert_eq!(table.buf_for_win(w1), None);
        assert_eq!(table.sizing_window(surface.id), None);
    }
}
