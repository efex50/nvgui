//! Yüzeyin süreç kaydı buffer kapanana dek tutulur. Ölçüm yalnızca panel açıkken yapılır.
use nvgui_core::{
    id::{BufId, SurfaceRef},
    ui::Environment,
};
use nvgui_wayland::ProcessLog;
use rmpv::Value;
use std::{
    collections::{HashMap, VecDeque},
    os::unix::process::ExitStatusExt,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Record {
    pid: Option<u32>,
    log: ProcessLog,
    env: Environment,
    error: Option<String>,
}

impl Record {
    fn redact(&self, mut text: String) -> String {
        for (_, v) in &self.env.0 {
            // Çok kısa değerleri ("1") gizlemek sır korumaz, günlüğü okunmaz yapar.
            if let Some(secret) = v
                && secret.len() >= 4
                && text.contains(secret)
            {
                text = text.replace(secret, "***");
            }
        }
        text
    }

    fn text(&self) -> String {
        let mut text = self.log.text();
        if let Some(error) = &self.error {
            text.push('\n');
            text.push_str(error);
        }
        self.redact(text)
    }
}

#[derive(Default)]
pub(crate) struct Reports {
    live: HashMap<BufId, Record>,
    closed: VecDeque<(BufId, Record)>,
    pub stats: Option<Stats>,
    #[cfg(test)]
    pub requests: usize,
}

impl Reports {
    pub fn begin(&mut self, buf: BufId, env: &Environment) {
        self.live.insert(
            buf,
            Record {
                env: env.clone(),
                ..Default::default()
            },
        );
    }

    pub fn started(&mut self, buf: BufId, pid: u32, log: ProcessLog) {
        if let Some(record) = self.live.get_mut(&buf) {
            record.pid = Some(pid);
            record.log = log;
        }
    }

    /// Süreç başka buffer'a taşındı; günlüğü de onunla gider.
    pub fn move_to(&mut self, from: BufId, to: BufId) {
        if let Some(record) = self.live.remove(&from) {
            self.live.insert(to, record);
        }
    }

    pub fn close(&mut self, buf: BufId) {
        if let Some(record) = self.live.remove(&buf) {
            self.closed.push_front((buf, record));
            self.closed.truncate(20);
        }
    }

    pub fn text(&self, buf: BufId) -> String {
        self.live
            .get(&buf)
            .or_else(|| {
                self.closed
                    .iter()
                    .find(|(id, _)| *id == buf)
                    .map(|(_, r)| r)
            })
            .map(Record::text)
            .unwrap_or_else(|| "Günlük bulunamadı".to_owned())
    }

    pub fn info(&mut self, buf: BufId, state: &str, info: &mut Value) {
        let Some(record) = self.live.get_mut(&buf) else {
            return;
        };
        let Value::Map(fields) = info else { return };
        if matches!(state, "Disconnected" | "Failed") {
            record.pid = None;
            for (k, v) in fields.iter_mut() {
                if k.as_str() == Some("error")
                    && let Some(s) = v.as_str()
                {
                    let clean = record.redact(s.to_owned());
                    record.error = Some(clean.clone());
                    *v = clean.into();
                }
            }
            let text = record.text();
            let tail: Vec<&str> = text.lines().rev().take(5).collect();
            let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
            let start = tail.ceil_char_boundary(tail.len().saturating_sub(2048));
            fields.push(("tail".into(), tail[start..].into()));
            if let Some(status) = record.log.status() {
                fields.retain(|(k, _)| k.as_str() != Some("code"));
                if let Some(code) = status.code() {
                    fields.push(("code".into(), code.into()));
                }
                if let Some(sig) = status.signal() {
                    fields.push(("signal".into(), sig.into()));
                }
            }
        } else if let Some(pid) = record.pid {
            fields.push(("pid".into(), pid.into()));
        }
    }

    pub fn response(
        &mut self,
        request: u64,
        table: &nvgui_core::table::SurfaceTable,
        grids: &nvgui_core::grid::Grids,
    ) -> Value {
        #[cfg(test)]
        {
            self.requests += 1;
        }
        let stats = self.stats.get_or_insert_with(Stats::default);
        let now = Instant::now();
        stats.prune(now);
        let mut times: Vec<f64> = stats.frames.iter().map(|(_, ms)| *ms).collect();
        times.sort_unstable_by(f64::total_cmp);
        let count = times.len();
        let mut rows = vec![];
        let mut hidden = 0;
        for (&buf, record) in &self.live {
            let Some(sr) = table.surface_for_buf(buf) else {
                continue;
            };
            let visible = !table.visible_windows(sr.id, grids).is_empty();
            if !visible {
                hidden += 1;
            }
            rows.push(Value::Map(vec![
                ("buf".into(), buf.0.into()),
                ("visible".into(), visible.into()),
                (
                    "fps".into(),
                    stats
                        .surfaces
                        .iter()
                        .filter(|(_, s)| *s == sr)
                        .count()
                        .into(),
                ),
                (
                    "rss".into(),
                    record.pid.and_then(rss).map_or(Value::Nil, Value::from),
                ),
            ]));
        }
        Value::Map(vec![
            ("request".into(), request.into()),
            ("active".into(), (rows.len() - hidden).into()),
            ("hidden".into(), hidden.into()),
            (
                "rss".into(),
                rss(std::process::id()).map_or(Value::Nil, Value::from),
            ),
            ("surfaces".into(), Value::Array(rows)),
            ("fps".into(), count.into()),
            (
                "avg".into(),
                (times.iter().sum::<f64>() / count.max(1) as f64).into(),
            ),
            (
                "p95".into(),
                times
                    .get((count * 95).div_ceil(100).saturating_sub(1))
                    .copied()
                    .unwrap_or_default()
                    .into(),
            ),
            (
                "worst".into(),
                times.last().copied().unwrap_or_default().into(),
            ),
        ])
    }
}

fn rss(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[derive(Default)]
pub(crate) struct Stats {
    frames: VecDeque<(Instant, f64)>,
    surfaces: VecDeque<(Instant, SurfaceRef)>,
}
impl Stats {
    fn prune(&mut self, now: Instant) {
        let cutoff = now - Duration::from_secs(1);
        while self.frames.front().is_some_and(|(t, _)| *t < cutoff) {
            self.frames.pop_front();
        }
        while self.surfaces.front().is_some_and(|(t, _)| *t < cutoff) {
            self.surfaces.pop_front();
        }
    }
    pub fn frame(&mut self, start: Instant) {
        let now = Instant::now();
        self.prune(now);
        self.frames
            .push_back((now, (now - start).as_secs_f64() * 1000.0));
    }
    pub fn surface(&mut self, sref: SurfaceRef) {
        let now = Instant::now();
        self.prune(now);
        self.surfaces.push_back((now, sref));
    }
}
