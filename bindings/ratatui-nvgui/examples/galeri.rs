//! Basit resim ve video galerisi örneği.
//!
//! Kullanım: `cargo run -p ratatui-nvgui --example galeri -- <dizin>`

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph};
use ratatui_nvgui::{Nvgui, Surface};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaKind {
    Image,
    Video,
}

struct Entry {
    name: String,
    path: PathBuf,
    kind: MediaKind,
}

struct Preview {
    kind: MediaKind,
    surface: Surface,
    paused: bool,
}

fn main() -> std::io::Result<()> {
    let dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let entries = scan_dir(&dir);
    let gui = Nvgui::connect();
    let mut list_state = ListState::default();
    let mut preview = entries.first().map(|entry| open_preview(&gui, entry));
    if !entries.is_empty() {
        list_state.select(Some(0));
    }
    let mut show_help = false;
    let mut dirty = true;

    ratatui::run(|terminal| -> std::io::Result<()> {
        loop {
            if dirty || gui.changed() {
                dirty = false;
                terminal.draw(|frame| {
                    let [left, right] =
                        Layout::horizontal([Constraint::Length(30), Constraint::Min(10)])
                            .areas(frame.area());
                    let items: Vec<ListItem<'_>> =
                        entries.iter().map(|e| ListItem::new(e.name.as_str())).collect();
                    let list = List::new(items)
                        .block(Block::bordered().title("Dosyalar"))
                        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
                        .highlight_symbol("> ");
                    frame.render_stateful_widget(list, left, &mut list_state);

                    let title = match (list_state.selected().and_then(|i| entries.get(i)), &preview)
                    {
                        (Some(entry), Some(p)) if p.kind == MediaKind::Video => {
                            if let Some(st) = p.surface.status() {
                                format!(
                                    "{} [{:.1}/{:.1}s{}]",
                                    entry.name,
                                    st.time,
                                    st.duration,
                                    if st.paused { " duraklatıldı" } else { "" }
                                )
                            } else {
                                entry.name.clone()
                            }
                        }
                        (Some(entry), _) => entry.name.clone(),
                        (None, _) => "Önizleme".to_owned(),
                    };
                    let preview_block = Block::bordered().title(title);
                    let inner = preview_block.inner(right);
                    frame.render_widget(preview_block, right);

                    if let (Some(entry), Some(p)) =
                        (list_state.selected().and_then(|i| entries.get(i)), &preview)
                    {
                        let alt = p
                            .surface
                            .error()
                            .map(|err| format!("{}: {err}", entry.name))
                            .unwrap_or_else(|| entry.name.clone());
                        frame.render_widget(
                            p.surface
                                .widget()
                                .alt(alt)
                                .background(Color::Rgb(24, 24, 30)),
                            inner,
                        );
                    } else {
                        frame.render_widget(Paragraph::new("Resim veya video bulunamadı."), inner);
                    }

                    if show_help {
                        let popup = centered(right, 34, 7);
                        frame.render_widget(Clear, popup);
                        frame.render_widget(
                            Paragraph::new(
                                "j/k, ↑/↓  Dosya seç\nSpace     Oynat / duraklat\n?         Yardımı kapat\nq         Çıkış",
                            )
                            .block(Block::bordered().title("Yardım")),
                            popup,
                        );
                    }
                })?;
            }

            if !event::poll(Duration::from_millis(50))? {
                continue;
            }
            match event::read()? {
                Event::Resize(_, _) => dirty = true,
                Event::Key(key) if key.kind == KeyEventKind::Press => match key.code {
                    KeyCode::Char('q') => break Ok(()),
                    KeyCode::Char('?') => {
                        show_help = !show_help;
                        dirty = true;
                    }
                    KeyCode::Down | KeyCode::Char('j') if !entries.is_empty() => {
                        let next = list_state.selected().map_or(0, |i| (i + 1) % entries.len());
                        list_state.select(Some(next));
                        select_entry(&gui, &mut preview, &entries[next]);
                        dirty = true;
                    }
                    KeyCode::Up | KeyCode::Char('k') if !entries.is_empty() => {
                        let prev = list_state
                            .selected()
                            .map_or(0, |i| (i + entries.len() - 1) % entries.len());
                        list_state.select(Some(prev));
                        select_entry(&gui, &mut preview, &entries[prev]);
                        dirty = true;
                    }
                    KeyCode::Char(' ') => {
                        if let Some(p) = preview.as_mut()
                            && p.kind == MediaKind::Video
                        {
                            let paused = p.surface.status().map_or(p.paused, |st| st.paused);
                            if paused {
                                p.surface.play();
                                p.paused = false;
                            } else {
                                p.surface.pause();
                                p.paused = true;
                            }
                            dirty = true;
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    })
}

fn open_preview(gui: &Nvgui, entry: &Entry) -> Preview {
    let surface = match entry.kind {
        MediaKind::Image => gui.image(&entry.path),
        MediaKind::Video => gui.video(&entry.path),
    };
    Preview {
        kind: entry.kind,
        surface,
        paused: false,
    }
}

fn select_entry(gui: &Nvgui, preview: &mut Option<Preview>, entry: &Entry) {
    if let Some(p) = preview.as_mut()
        && p.kind == entry.kind
    {
        p.surface.set_path(&entry.path);
        p.paused = false;
    } else {
        *preview = Some(open_preview(gui, entry));
    }
}

fn scan_dir(dir: &Path) -> Vec<Entry> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for item in read_dir.flatten() {
        let path = item.path();
        if !path.is_file() {
            continue;
        }
        let Some(kind) = classify(&path) else {
            continue;
        };
        let name = item.file_name().to_string_lossy().into_owned();
        entries.push(Entry { name, path, kind });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    entries
}

fn classify(path: &Path) -> Option<MediaKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" | "tiff" | "tif" | "avif" => {
            Some(MediaKind::Image)
        }
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" => Some(MediaKind::Video),
        _ => None,
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect::new(
        area.x + area.width.saturating_sub(w) / 2,
        area.y + area.height.saturating_sub(h) / 2,
        w,
        h,
    )
}
