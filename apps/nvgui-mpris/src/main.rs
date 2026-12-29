use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    io::{self, BufRead, Write},
    time::Instant,
};
use zbus::{
    blocking::connection::Builder,
    fdo::{Error, Result},
    interface,
    object_server::SignalEmitter,
    zvariant::{ObjectPath, Value},
};

const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

fn reject() -> Result<()> {
    Err(Error::NotSupported("Bu işlem desteklenmiyor".into()))
}
struct Root;
#[interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) -> Result<()> {
        reject()
    }
    fn quit(&self) -> Result<()> {
        reject()
    }
    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn identity(&self) -> &str {
        "nvgui"
    }
    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        "nvgui"
    }
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec![]
    }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        vec![]
    }
}

#[derive(Deserialize, Default, PartialEq)]
#[serde(default)]
struct Track {
    id: u64,
    title: String,
    artist: String,
    album: String,
    url: String,
    art: String,
    length: i64,
}

#[derive(Deserialize)]
struct State {
    status: String,
    repeat: String,
    shuffle: bool,
    rate: f64,
    volume: f64,
    position: i64,
    track: Track,
    next: bool,
    previous: bool,
    play: bool,
    seeked: bool,
}

struct Player {
    state: State,
    at: Instant,
}
impl Default for Player {
    fn default() -> Self {
        Self {
            state: State {
                status: "Stopped".into(),
                repeat: "None".into(),
                shuffle: false,
                rate: 1.,
                volume: 1.,
                position: 0,
                track: Track::default(),
                next: false,
                previous: false,
                play: false,
                seeked: false,
            },
            at: Instant::now(),
        }
    }
}

fn command(cmd: serde_json::Value) -> Result<()> {
    writeln!(io::stdout().lock(), "{cmd}").map_err(|e| Error::Failed(e.to_string()))
}
type Props = HashMap<&'static str, Value<'static>>;

impl Player {
    fn track_id(&self) -> String {
        if self.state.status == "Stopped" {
            return format!("{PATH}/TrackList/NoTrack");
        }
        format!("{PATH}/track/{}", self.state.track.id)
    }

    fn update(&mut self, s: State) -> Result<Props> {
        let old = std::mem::replace(&mut self.state, s);
        self.at = Instant::now();
        let mut changed = Props::new();
        let s = &self.state;
        if old.status != s.status {
            changed.insert("PlaybackStatus", s.status.clone().into());
            changed.insert("CanPause", self.can_pause().into());
        }
        if old.track != s.track || (old.status == "Stopped") != (s.status == "Stopped") {
            changed.insert("Metadata", self.metadata()?.into());
            changed.insert("CanSeek", self.can_seek().into());
        }
        for (name, was, now) in [
            ("CanGoNext", old.next, s.next),
            ("CanGoPrevious", old.previous, s.previous),
            ("CanPlay", old.play, s.play),
            ("Shuffle", old.shuffle, s.shuffle),
        ] {
            if was != now {
                changed.insert(name, now.into());
            }
        }
        if old.repeat != s.repeat {
            changed.insert("LoopStatus", s.repeat.clone().into());
        }
        if old.volume != s.volume {
            changed.insert("Volume", s.volume.into());
        }
        if old.rate != s.rate {
            changed.insert("Rate", s.rate.into());
        }
        Ok(changed)
    }
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn play(&self) -> Result<()> {
        command(json!(["Play"]))
    }
    fn pause(&self) -> Result<()> {
        command(json!(["Pause"]))
    }
    fn play_pause(&self) -> Result<()> {
        command(json!(["PlayPause"]))
    }
    fn stop(&self) -> Result<()> {
        command(json!(["Stop"]))
    }
    fn next(&self) -> Result<()> {
        command(json!(["Next"]))
    }
    fn previous(&self) -> Result<()> {
        command(json!(["Previous"]))
    }
    fn seek(&self, offset: i64) -> Result<()> {
        command(json!(["Seek", offset]))
    }
    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) -> Result<()> {
        if track_id.as_str() == self.track_id()
            && self.can_seek()
            && (0..=self.state.track.length).contains(&position)
        {
            command(json!(["SetPosition", position, self.state.track.id]))?;
        }
        Ok(())
    }
    fn open_uri(&self, _uri: &str) -> Result<()> {
        reject()
    }
    #[zbus(signal)]
    async fn seeked(emitter: SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> &str {
        &self.state.status
    }
    #[zbus(property)]
    fn loop_status(&self) -> &str {
        &self.state.repeat
    }
    #[zbus(property)]
    fn set_loop_status(&mut self, value: String) -> Result<()> {
        if !matches!(value.as_str(), "None" | "Track" | "Playlist") {
            return Err(Error::InvalidArgs("Geçersiz tekrar".into()));
        }
        command(json!(["LoopStatus", value]))?;
        self.state.repeat = value;
        Ok(())
    }
    #[zbus(property)]
    fn shuffle(&self) -> bool {
        self.state.shuffle
    }
    #[zbus(property)]
    fn set_shuffle(&mut self, value: bool) -> Result<()> {
        command(json!(["Shuffle", value]))?;
        self.state.shuffle = value;
        Ok(())
    }
    #[zbus(property)]
    fn rate(&self) -> f64 {
        self.state.rate
    }
    #[zbus(property)]
    fn set_rate(&mut self, value: f64) -> Result<()> {
        if value == 0. {
            return self.pause();
        }
        if !(self.minimum_rate()..=self.maximum_rate()).contains(&value) {
            return Err(Error::InvalidArgs("Geçersiz hız".into()));
        }
        command(json!(["Rate", value]))?;
        self.state.position = self.position();
        self.at = Instant::now();
        self.state.rate = value;
        Ok(())
    }
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        0.1
    }
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        4.
    }
    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.state.volume
    }
    #[zbus(property)]
    fn set_volume(&mut self, value: f64) -> Result<()> {
        if !value.is_finite() {
            return Err(Error::InvalidArgs("Geçersiz ses".into()));
        }
        let value = value.clamp(0., 1.3);
        command(json!(["Volume", value]))?;
        self.state.volume = value;
        Ok(())
    }
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        let s = &self.state;
        let mut pos = s.position;
        if s.status == "Playing" {
            pos = pos.saturating_add((self.at.elapsed().as_secs_f64() * s.rate * 1e6) as i64);
        }
        if s.track.length > 0 {
            pos = pos.min(s.track.length)
        }
        pos.max(0)
    }
    #[zbus(property)]
    fn metadata(&self) -> Result<HashMap<&'static str, Value<'static>>> {
        let mut meta = Props::new();
        let id = ObjectPath::try_from(self.track_id()).map_err(|e| Error::Failed(e.to_string()))?;
        meta.insert("mpris:trackid", id.into());
        let t = &self.state.track;
        meta.insert("mpris:length", t.length.into());
        meta.insert("xesam:artist", vec![t.artist.clone()].into());
        for (name, item) in [
            ("xesam:title", &t.title),
            ("xesam:album", &t.album),
            ("xesam:url", &t.url),
            ("mpris:artUrl", &t.art),
        ] {
            meta.insert(name, item.clone().into());
        }
        Ok(meta)
    }
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.state.next
    }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.state.previous
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.state.play
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.state.status != "Stopped"
    }
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.can_pause() && self.state.track.length > 0
    }
    #[zbus(property(emits_changed_signal = "const"))]
    fn can_control(&self) -> bool {
        true
    }
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let bus = Builder::session()?
        .serve_at(PATH, Root)?
        .serve_at(PATH, Player::default())?
        .name(format!(
            "org.mpris.MediaPlayer2.nvgui.instance{}",
            std::process::id()
        ))?
        .build()?;
    let iface = bus.object_server().interface::<_, Player>(PATH)?;
    for line in io::stdin().lock().lines() {
        let state: State = serde_json::from_str(&line?)?;
        let seek = state.seeked.then_some(state.position);
        let changed = iface.get_mut().update(state)?;
        if !changed.is_empty() {
            bus.emit_signal(
                None::<&str>,
                PATH,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &(PLAYER, changed, Vec::<String>::new()),
            )?;
        }
        if let Some(pos) = seek {
            bus.emit_signal(None::<&str>, PATH, PLAYER, "Seeked", &(pos,))?;
        }
    }
    Ok(())
}
