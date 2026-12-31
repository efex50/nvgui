//! `rpcnotify(chan, "nvgui", kind, payload_map)` bildirimlerini `LuaEvent`'e çevirir.

use nvgui_core::{
    embed::{MAX_ID, is_valid_spec},
    id::{BufId, WinId},
    ui::{Environment, InputConfig, LuaEvent},
};
use rmpv::Value;

pub fn parse_lua_notification(params: &[Value]) -> Option<LuaEvent> {
    let kind = params.first()?.as_str()?;
    let payload = params.get(1)?.as_map()?;

    let ev = match kind {
        "win_buf" => LuaEvent::WinBuf {
            win: WinId(get_i64(payload, "win")?),
            buf: BufId(get_i64(payload, "buf")?),
        },
        "win_closed" => LuaEvent::WinClosed(WinId(get_i64(payload, "win")?)),
        "buf_wiped" => LuaEvent::BufWiped(BufId(get_i64(payload, "buf")?)),
        "ui_enter" => LuaEvent::UiEnter {
            chan: get_u64(payload, "chan")?,
        },
        "ui_leave" => LuaEvent::UiLeave {
            chan: get_u64(payload, "chan")?,
        },
        "replaced" => LuaEvent::Replaced,
        "spawn_wayland" => LuaEvent::SpawnWayland {
            buf: BufId(get_i64(payload, "buf")?),
            argv: get_argv(payload, "argv")?,
            cwd: get_string(payload, "cwd")?,
            env: parse_env(payload)?,
            isolated: map_get(payload, "isolated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        "create_canvas" => LuaEvent::CreateCanvas {
            buf: BufId(get_i64(payload, "buf")?),
            argv: get_argv(payload, "argv")?,
            cwd: get_string(payload, "cwd")?,
            env: parse_env(payload)?,
        },
        "restart" => LuaEvent::Restart {
            buf: BufId(get_i64(payload, "buf")?),
            argv: get_argv(payload, "argv")?,
            cwd: get_string(payload, "cwd")?,
            env: parse_env(payload)?,
            isolated: map_get(payload, "isolated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        "log" => LuaEvent::Log {
            buf: BufId(get_i64(payload, "buf")?),
            request: get_u64(payload, "request")?,
        },
        "stats" => LuaEvent::Stats {
            request: get_u64(payload, "request")?,
            active: map_get(payload, "active")?.as_bool()?,
        },
        "canvas_pointer" => LuaEvent::CanvasPointer {
            buf: BufId(get_i64(payload, "buf")?),
            drag: map_get(payload, "drag")?.as_bool()?,
            sample: get_string(payload, "sample").filter(|v| v.len() <= 32),
        },
        "canvas_drag" => LuaEvent::CanvasDrag {
            buf: BufId(get_i64(payload, "buf")?),
            enabled: map_get(payload, "enabled")?.as_bool()?,
        },
        "canvas_message" => LuaEvent::CanvasMessage {
            buf: BufId(get_i64(payload, "buf")?),
            data: get_bytes(payload, "data")?,
        },
        "viewport" => LuaEvent::Viewport {
            win: WinId(get_i64(payload, "win")?),
            scroll_x: get_f32(payload, "scroll_x")?,
            scroll_y: get_f32(payload, "scroll_y")?,
            zoom: get_f32(payload, "zoom")?,
            keep_center: map_get(payload, "keep_center")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        "focus" => LuaEvent::Focus {
            buf: BufId(get_i64(payload, "buf")?),
        },
        "move_surface" => LuaEvent::MoveSurface {
            from: BufId(get_i64(payload, "from")?),
            to: BufId(get_i64(payload, "to")?),
        },
        "uncover_surface" => LuaEvent::UncoverSurface {
            buf: BufId(get_i64(payload, "buf")?),
        },
        "embed" => {
            let app = BufId(get_i64(payload, "app")?);
            let id = u8::try_from(get_u64(payload, "id")?).ok()?;
            let source = BufId(get_i64(payload, "source")?);
            let rows = u32::try_from(get_u64(payload, "rows")?).ok()?;
            let cols = u32::try_from(get_u64(payload, "cols")?).ok()?;
            if !is_valid_spec(id, rows, cols) {
                return None;
            }
            LuaEvent::Embed {
                app,
                id,
                source,
                rows,
                cols,
            }
        }
        "embed_remove" => {
            let app = BufId(get_i64(payload, "app")?);
            let id = u8::try_from(get_u64(payload, "id")?).ok()?;
            if !(1..=MAX_ID).contains(&id) {
                return None;
            }
            LuaEvent::EmbedRemove { app, id }
        }
        "fullscreen" => match map_get(payload, "state")?.as_str()? {
            "toggle" => LuaEvent::Fullscreen(None),
            state => LuaEvent::Fullscreen(Some(state == "on")),
        },
        "font" => LuaEvent::Font {
            family: get_string(payload, "family")?,
            size: get_f32(payload, "size")?,
        },
        "font_zoom" => LuaEvent::FontZoom(get_f32(payload, "delta")?),
        "config" => LuaEvent::Config(parse_input_config(payload)?),
        other => {
            tracing::debug!(kind = other, "skipping unknown nvgui lua notification");
            return None;
        }
    };

    Some(ev)
}

/// `config` bildirimi ve `_attach` yanıtındaki `config` alanı aynı biçimdedir.
pub fn parse_input_config(map: &[(Value, Value)]) -> Option<InputConfig> {
    Some(InputConfig {
        escape: get_argv(map, "escape")?,
        escape_timeout_ms: get_u64(map, "escape_timeout")?,
        click_to_focus: map_get(map, "click_to_focus")?.as_bool()?,
        ime: map_get(map, "ime")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        global_keys: get_argv(map, "global_keys").unwrap_or_default(),
    })
}

pub fn parse_env(map: &[(Value, Value)]) -> Option<Environment> {
    let mut env = Environment::default();
    let Some(value) = map_get(map, "env") else {
        return Some(env);
    };
    if value.as_array().is_some_and(Vec::is_empty) {
        return Some(env);
    }
    for (k, v) in value.as_map()? {
        let key = k.as_str()?;
        if key.is_empty()
            || !key
                .bytes()
                .enumerate()
                .all(|(i, c)| c == b'_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit()))
        {
            return None;
        }
        let value = match v {
            Value::Boolean(false) => None,
            _ => Some(v.as_str().filter(|s| !s.contains('\0'))?.to_owned()),
        };
        env.0.push((key.to_owned(), value));
    }
    Some(env)
}

fn map_get<'a>(map: &'a [(Value, Value)], key: &str) -> Option<&'a Value> {
    map.iter()
        .find(|(k, _)| k.as_str() == Some(key))
        .map(|(_, v)| v)
}

fn get_i64(map: &[(Value, Value)], key: &str) -> Option<i64> {
    as_i64(map_get(map, key)?)
}

fn get_u64(map: &[(Value, Value)], key: &str) -> Option<u64> {
    as_u64(map_get(map, key)?)
}

fn get_f32(map: &[(Value, Value)], key: &str) -> Option<f32> {
    as_f32(map_get(map, key)?)
}

fn get_string(map: &[(Value, Value)], key: &str) -> Option<String> {
    map_get(map, key)?.as_str().map(str::to_owned)
}

fn get_bytes(map: &[(Value, Value)], key: &str) -> Option<Vec<u8>> {
    match map_get(map, key)? {
        Value::Binary(b) => Some(b.clone()),
        Value::String(s) => Some(s.as_bytes().to_vec()),
        _ => None,
    }
}

fn get_argv(map: &[(Value, Value)], key: &str) -> Option<Vec<String>> {
    match map_get(map, key)? {
        Value::Array(items) => items
            .iter()
            .map(|v| v.as_str().map(str::to_owned))
            .collect(),
        // LuaJIT encodes an empty table `{}` as an empty msgpack map.
        Value::Map(entries) if entries.is_empty() => Some(Vec::new()),
        _ => None,
    }
}

fn as_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Integer(i) => i.as_i64(),
        Value::F32(f) => float_to_i64(f64::from(*f)),
        Value::F64(f) => float_to_i64(*f),
        _ => None,
    }
}

fn float_to_i64(f: f64) -> Option<i64> {
    // 2^63 is exact in f64; i64::MAX rounds up to 2^63, so compare strictly below it.
    if f.is_finite()
        && f.fract() == 0.0
        && (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&f)
    {
        Some(f as i64)
    } else {
        None
    }
}

fn as_u64(v: &Value) -> Option<u64> {
    match v {
        Value::Integer(i) => i.as_u64(),
        Value::F32(f) => float_to_u64(f64::from(*f)),
        Value::F64(f) => float_to_u64(*f),
        _ => None,
    }
}

fn float_to_u64(f: f64) -> Option<u64> {
    if f.is_finite() && f.fract() == 0.0 && (0.0..18_446_744_073_709_551_616.0).contains(&f) {
        Some(f as u64)
    } else {
        None
    }
}

fn as_f32(v: &Value) -> Option<f32> {
    let f = match v {
        Value::Integer(i) => i
            .as_i64()
            .map(|n| n as f32)
            .or_else(|| i.as_u64().map(|n| n as f32))?,
        Value::F32(f) => *f,
        Value::F64(f) => *f as f32,
        _ => return None,
    };
    f.is_finite().then_some(f)
}

#[cfg(test)]
mod tests {
    #[test]
    fn env_rejects_bad_keys_and_values_and_maps_false_to_removal() {
        let parse = |k: &str, v: Value| {
            let env = Value::Map(vec![(k.into(), v)]);
            parse_env(&[("env".into(), env)])
        };
        assert_eq!(
            parse("A_1", false.into()).map(|e| e.0),
            Some(vec![("A_1".into(), None)])
        );
        assert!(parse("1A", "x".into()).is_none());
        assert!(parse("A=B", "x".into()).is_none());
        assert!(parse("", "x".into()).is_none());
        assert!(parse("A", "x\0y".into()).is_none());
        assert!(parse("A", true.into()).is_none());
        assert!(parse("A", 1.into()).is_none());
        assert_eq!(parse_env(&[]).map(|e| e.0), Some(vec![]));
    }

    use super::*;

    fn map(pairs: Vec<(&str, Value)>) -> Value {
        Value::Map(
            pairs
                .into_iter()
                .map(|(k, v)| (Value::from(k), v))
                .collect(),
        )
    }

    #[test]
    fn parses_canvas_pointer_with_optional_sample() {
        let parse = |fields| parse_lua_notification(&[Value::from("canvas_pointer"), map(fields)]);
        let ev = parse(vec![("buf", 3.into()), ("drag", true.into())]);
        assert!(matches!(
            ev,
            Some(LuaEvent::CanvasPointer {
                drag: true,
                sample: None,
                ..
            })
        ));
        let ev = parse(vec![
            ("buf", 3.into()),
            ("drag", false.into()),
            ("sample", "erase".into()),
        ]);
        assert!(
            matches!(ev, Some(LuaEvent::CanvasPointer { sample: Some(s), .. }) if s == "erase")
        );
        assert!(parse(vec![("buf", 3.into())]).is_none());
    }

    #[test]
    fn input_config_ime_defaults_to_off() {
        let mut config = vec![
            (Value::from("escape"), Value::Array(vec!["jk".into()])),
            (Value::from("escape_timeout"), 300.into()),
            (Value::from("click_to_focus"), true.into()),
        ];
        assert!(!parse_input_config(&config).unwrap().ime);
        config.push(("ime".into(), true.into()));
        assert!(parse_input_config(&config).unwrap().ime);
    }

    #[test]
    fn parses_all_kinds_with_int_and_float_numbers() {
        assert_eq!(
            parse_lua_notification(&[
                Value::from("win_buf"),
                map(vec![
                    ("win", Value::from(1000.0)),
                    ("buf", Value::from(3u64))
                ]),
            ]),
            Some(LuaEvent::WinBuf {
                win: WinId(1000),
                buf: BufId(3),
            })
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("win_closed"),
                map(vec![("win", Value::from(1001i64))]),
            ]),
            Some(LuaEvent::WinClosed(WinId(1001)))
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("buf_wiped"),
                map(vec![("buf", Value::from(4.0f32))]),
            ]),
            Some(LuaEvent::BufWiped(BufId(4)))
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("ui_enter"),
                map(vec![("chan", Value::from(2.0))]),
            ]),
            Some(LuaEvent::UiEnter { chan: 2 })
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("ui_leave"),
                map(vec![("chan", Value::from(5u64))]),
            ]),
            Some(LuaEvent::UiLeave { chan: 5 })
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("spawn_wayland"),
                map(vec![
                    ("buf", Value::from(7i64)),
                    (
                        "argv",
                        Value::from(vec![Value::from("mpv"), Value::from("a.mp4")])
                    ),
                    ("cwd", Value::from("/tmp")),
                ]),
            ]),
            Some(LuaEvent::SpawnWayland {
                buf: BufId(7),
                argv: vec!["mpv".into(), "a.mp4".into()],
                env: Environment::default(),
                cwd: "/tmp".into(),
                isolated: false,
            })
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("create_canvas"),
                map(vec![
                    ("buf", Value::from(8i64)),
                    ("argv", Value::Map(vec![])),
                    ("cwd", Value::from(".")),
                ]),
            ]),
            Some(LuaEvent::CreateCanvas {
                buf: BufId(8),
                argv: vec![],
                env: Environment::default(),
                cwd: ".".into(),
            })
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("canvas_message"),
                map(vec![
                    ("buf", Value::from(8i64)),
                    ("data", Value::from("hi"))
                ]),
            ]),
            Some(LuaEvent::CanvasMessage {
                buf: BufId(8),
                data: b"hi".to_vec(),
            })
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("canvas_message"),
                map(vec![
                    ("buf", Value::from(8i64)),
                    ("data", Value::Binary(vec![0, 1, 255])),
                ]),
            ]),
            Some(LuaEvent::CanvasMessage {
                buf: BufId(8),
                data: vec![0, 1, 255],
            })
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("canvas_drag"),
                map(vec![
                    ("buf", Value::from(8i64)),
                    ("enabled", Value::from(true)),
                ]),
            ]),
            Some(LuaEvent::CanvasDrag {
                buf: BufId(8),
                enabled: true,
            })
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("viewport"),
                map(vec![
                    ("win", Value::from(1000i64)),
                    ("scroll_x", Value::from(10i64)),
                    ("scroll_y", Value::from(20.5f64)),
                    ("zoom", Value::from(1.25f32)),
                ]),
            ]),
            Some(LuaEvent::Viewport {
                win: WinId(1000),
                scroll_x: 10.0,
                scroll_y: 20.5,
                zoom: 1.25,
                keep_center: false,
            })
        );
        assert_eq!(
            parse_lua_notification(&[Value::from("focus"), map(vec![("buf", Value::from(9i64))]),]),
            Some(LuaEvent::Focus { buf: BufId(9) })
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("move_surface"),
                map(vec![("from", Value::from(9)), ("to", Value::from(12))]),
            ]),
            Some(LuaEvent::MoveSurface {
                from: BufId(9),
                to: BufId(12)
            })
        );
    }

    #[test]
    fn rejects_malformed_payloads() {
        assert_eq!(parse_lua_notification(&[]), None);
        assert_eq!(parse_lua_notification(&[Value::from("win_buf")]), None);
        assert_eq!(
            parse_lua_notification(&[Value::from("unknown"), map(vec![])]),
            None
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("win_buf"),
                map(vec![("win", Value::from(1.5)), ("buf", Value::from(2i64))]),
            ]),
            None
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("ui_enter"),
                map(vec![("chan", Value::from(-1i64))]),
            ]),
            None
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("viewport"),
                map(vec![
                    ("win", Value::from(1i64)),
                    ("scroll_x", Value::from(f64::NAN)),
                    ("scroll_y", Value::from(0.0)),
                    ("zoom", Value::from(1.0)),
                ]),
            ]),
            None
        );
        assert_eq!(
            parse_lua_notification(&[
                Value::from("spawn_wayland"),
                map(vec![
                    ("buf", Value::from(1i64)),
                    ("argv", Value::from(vec![Value::from(42i64)])),
                    ("cwd", Value::from("/")),
                ]),
            ]),
            None
        );
    }

    #[test]
    fn parses_isolated_flag_for_spawn_wayland_and_restart() {
        let spawn = |extra: Vec<(&str, Value)>| {
            let mut fields = vec![
                ("buf", Value::from(7i64)),
                ("argv", Value::from(vec![Value::from("waypipe")])),
                ("cwd", Value::from("/tmp")),
            ];
            fields.extend(extra);
            parse_lua_notification(&[Value::from("spawn_wayland"), map(fields)])
        };
        assert_eq!(
            spawn(vec![]),
            Some(LuaEvent::SpawnWayland {
                buf: BufId(7),
                argv: vec!["waypipe".into()],
                cwd: "/tmp".into(),
                env: Environment::default(),
                isolated: false,
            })
        );
        assert_eq!(
            spawn(vec![("isolated", Value::from(true))]),
            Some(LuaEvent::SpawnWayland {
                buf: BufId(7),
                argv: vec!["waypipe".into()],
                cwd: "/tmp".into(),
                env: Environment::default(),
                isolated: true,
            })
        );

        let restart = |extra: Vec<(&str, Value)>| {
            let mut fields = vec![
                ("buf", Value::from(9i64)),
                ("argv", Value::from(vec![Value::from("foot")])),
                ("cwd", Value::from("/home")),
            ];
            fields.extend(extra);
            parse_lua_notification(&[Value::from("restart"), map(fields)])
        };
        assert_eq!(
            restart(vec![]),
            Some(LuaEvent::Restart {
                buf: BufId(9),
                argv: vec!["foot".into()],
                cwd: "/home".into(),
                env: Environment::default(),
                isolated: false,
            })
        );
        assert_eq!(
            restart(vec![("isolated", Value::from(true))]),
            Some(LuaEvent::Restart {
                buf: BufId(9),
                argv: vec!["foot".into()],
                cwd: "/home".into(),
                env: Environment::default(),
                isolated: true,
            })
        );
    }

    #[test]
    fn parses_embed_and_embed_remove_with_bounds() {
        let embed = |fields| parse_lua_notification(&[Value::from("embed"), map(fields)]);
        let remove = |fields| parse_lua_notification(&[Value::from("embed_remove"), map(fields)]);

        assert_eq!(
            embed(vec![
                ("app", 2.into()),
                ("id", 1.into()),
                ("source", 9.into()),
                ("rows", 1.into()),
                ("cols", 1.into()),
            ]),
            Some(LuaEvent::Embed {
                app: BufId(2),
                id: 1,
                source: BufId(9),
                rows: 1,
                cols: 1,
            })
        );
        assert_eq!(
            embed(vec![
                ("app", 2.into()),
                ("id", 111.into()),
                ("source", 9.into()),
                ("rows", 112.into()),
                ("cols", 2000.into()),
            ]),
            Some(LuaEvent::Embed {
                app: BufId(2),
                id: 111,
                source: BufId(9),
                rows: 112,
                cols: 2000,
            })
        );
        // Sınır dışı değerler ve eksik alanlar reddedilir.
        for bad in [
            vec![
                ("app", 2.into()),
                ("id", 0.into()),
                ("source", 9.into()),
                ("rows", 4.into()),
                ("cols", 5.into()),
            ],
            vec![
                ("app", 2.into()),
                ("id", 112.into()),
                ("source", 9.into()),
                ("rows", 4.into()),
                ("cols", 5.into()),
            ],
            vec![
                ("app", 2.into()),
                ("id", 1.into()),
                ("source", 9.into()),
                ("rows", 0.into()),
                ("cols", 5.into()),
            ],
            vec![
                ("app", 2.into()),
                ("id", 1.into()),
                ("source", 9.into()),
                ("rows", 113.into()),
                ("cols", 5.into()),
            ],
            vec![
                ("app", 2.into()),
                ("id", 1.into()),
                ("source", 9.into()),
                ("rows", 4.into()),
                ("cols", 0.into()),
            ],
            vec![
                ("app", 2.into()),
                ("id", 1.into()),
                ("source", 9.into()),
                ("rows", 4.into()),
                ("cols", 2001.into()),
            ],
            vec![
                ("app", 2.into()),
                ("id", 1.5.into()),
                ("source", 9.into()),
                ("rows", 4.into()),
                ("cols", 5.into()),
            ],
            vec![
                ("app", 2.into()),
                ("id", (-1).into()),
                ("source", 9.into()),
                ("rows", 4.into()),
                ("cols", 5.into()),
            ],
            vec![("app", 2.into()), ("id", 1.into()), ("source", 9.into())],
        ] {
            assert_eq!(embed(bad), None);
        }

        assert_eq!(
            remove(vec![("app", 2.into()), ("id", 111.into())]),
            Some(LuaEvent::EmbedRemove {
                app: BufId(2),
                id: 111,
            })
        );
        assert_eq!(remove(vec![("app", 2.into()), ("id", 0.into())]), None);
        assert_eq!(remove(vec![("app", 2.into()), ("id", 112.into())]), None);
        assert_eq!(remove(vec![("app", 2.into())]), None);
    }
}
