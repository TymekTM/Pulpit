//! Command dispatch for macro buttons; all OS side effects go through [`Input`].

use enigo::{Button, Coordinate, Direction, Key, Keyboard as _, Mouse as _};
use serde_json::Value;
use std::time::Duration;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum ActionError {
    #[error("unsupported command type: {0}")]
    Unsupported(String),
    #[error("bad command payload for {0}: {1}")]
    BadPayload(String, String),
    #[error("input backend error: {0}")]
    Input(String),
}
pub type Result<T> = std::result::Result<T, ActionError>;

fn in_err<E: ToString>(e: E) -> ActionError {
    ActionError::Input(e.to_string())
}
fn bad_payload(kind: &str, msg: impl Into<String>) -> ActionError {
    ActionError::BadPayload(kind.into(), msg.into())
}

macro_rules! define_keys {
    ($( $var:ident => $enigo:ident : $($alias:literal)|+ ; )*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum KeyName { $($var,)* Function(u8), Char(char) }
        pub fn parse_key_name(raw: &str) -> Option<KeyName> {
            let k = raw.trim().to_ascii_lowercase();
            Some(match k.as_str() {
                $( $($alias)|+ => KeyName::$var, )*
                "plus" => KeyName::Char('+'),
                other => {
                    if let Some(n) = other.strip_prefix('f').and_then(|r| r.parse::<u8>().ok()).filter(|n| (1..=24).contains(n)) {
                        return Some(KeyName::Function(n));
                    }
                    let mut chars = other.chars();
                    let c = chars.next()?;
                    chars.next().is_none().then_some(KeyName::Char(c))?
                }
            })
        }
        fn to_enigo_key(name: &KeyName) -> Result<Key> {
            const F: [Key; 24] = [
                Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F6, Key::F7, Key::F8,
                Key::F9, Key::F10, Key::F11, Key::F12, Key::F13, Key::F14, Key::F15, Key::F16,
                Key::F17, Key::F18, Key::F19, Key::F20, Key::F21, Key::F22, Key::F23, Key::F24,
            ];
            Ok(match name {
                $( KeyName::$var => Key::$enigo, )*
                KeyName::Function(n) => *F.get(n.wrapping_sub(1) as usize)
                    .ok_or_else(|| bad_payload("key", format!("F{n} is outside F1-F24")))?,
                KeyName::Char(c) => Key::Unicode(*c),
            })
        }
    };
}
define_keys! {
    Control => Control : "control" | "ctrl" | "right_control" | "left_control";
    Meta => Meta : "command" | "cmd" | "meta" | "win" | "left_meta" | "right_meta";
    Alt => Alt : "alt" | "option" | "left_alt" | "right_alt";
    Shift => Shift : "shift" | "right_shift" | "left_shift";
    Return => Return : "enter" | "return";
    Tab => Tab : "tab";
    Escape => Escape : "escape" | "esc";
    Space => Space : "space";
    Backspace => Backspace : "backspace";
    Delete => Delete : "delete" | "del";
    Insert => Insert : "insert";
    Home => Home : "home";
    End => End : "end";
    PageUp => PageUp : "pageup";
    PageDown => PageDown : "pagedown";
    Up => UpArrow : "up";
    Down => DownArrow : "down";
    Left => LeftArrow : "left";
    Right => RightArrow : "right";
}

macro_rules! define_media {
    ($( $var:ident => $enigo:ident : $wire:literal ; )*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum MediaKey { $($var,)* }
        impl MediaKey {
            fn parse(s: &str) -> Option<Self> { match s { $($wire => Some(Self::$var),)* _ => None } }
            fn to_enigo(self) -> Key { match self { $(Self::$var => Key::$enigo,)* } }
        }
    };
}
define_media! {
    PlayPause => MediaPlayPause : "play";
    NextTrack => MediaNextTrack : "next";
    PrevTrack => MediaPrevTrack : "prev";
    VolumeUp => VolumeUp : "vol_up";
    VolumeDown => VolumeDown : "vol_down";
    Mute => VolumeMute : "vol_mute";
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    KeyDown(Vec<KeyName>),
    KeyUp(Vec<KeyName>),
    KeyTap(Vec<KeyName>),
    Text(String),
    MouseMove(i32, i32),
    MouseClick(bool),
    Media(MediaKey),
    Screenshot(String),
    OpenUrl(String),
    Spawn(String, Vec<String>),
    Sleep(u64),
}

pub trait Input {
    fn key_down(&mut self, keys: &[KeyName]) -> Result<()>;
    fn key_up(&mut self, keys: &[KeyName]) -> Result<()>;
    fn key_tap(&mut self, keys: &[KeyName]) -> Result<()>;
    fn text(&mut self, text: &str) -> Result<()>;
    fn mouse_move(&mut self, x: i32, y: i32) -> Result<()>;
    fn mouse_click(&mut self, left: bool) -> Result<()>;
    fn media(&mut self, key: MediaKey) -> Result<()>;
    fn open_url(&mut self, url: &str) -> Result<()>;
    fn spawn(&mut self, path: &str, args: &[String]) -> Result<()>;
    fn sleep(&mut self, ms: u64) -> Result<()>;
    fn paste_text(&mut self, text: &str) -> Result<()> {
        self.text(text)
    }
    fn screenshot(&mut self, _dir: &str) -> Result<()> {
        Err(ActionError::Unsupported("screenshot".into()))
    }
}

pub trait EventSink {
    fn change_board(&mut self, board_id: i64);
    fn app_value(&mut self, _key: &str, _value: &str) {}
    fn get_app_value(&self, _key: &str) -> Option<String> {
        None
    }
    fn third_party_value(&mut self, _key: &str, _value: &str) {}
}
pub struct NullSink;
impl EventSink for NullSink {
    fn change_board(&mut self, _: i64) {}
}

#[derive(Debug, Clone, Default)]
pub struct Command {
    pub kind: String,
    pub command: Option<String>,
    pub options: Option<String>,
    pub mode: String,
}
impl Command {
    pub fn from_row(kind: &str, command: Option<&str>, options: Option<&str>, mode: &str) -> Self {
        Self {
            kind: kind.into(),
            command: command.map(Into::into),
            options: options.map(Into::into),
            mode: mode.into(),
        }
    }
}

pub fn is_builtin_kind(kind: &str) -> bool {
    const LIST: &str =
        "board key multiaction advance-key type screenshot mouse-ctrl vol url dir app file";
    LIST.split(' ').any(|k| k == kind)
}

pub trait StepDispatch {
    fn dispatch_step(
        &mut self,
        i: &mut dyn Input,
        s: &mut dyn EventSink,
        c: &Command,
    ) -> Result<()>;
}
struct BuiltinSteps;
impl StepDispatch for BuiltinSteps {
    fn dispatch_step(
        &mut self,
        i: &mut dyn Input,
        s: &mut dyn EventSink,
        c: &Command,
    ) -> Result<()> {
        run_command(i, s, c, false)
    }
}

pub fn run_command(
    i: &mut dyn Input,
    s: &mut dyn EventSink,
    c: &Command,
    down: bool,
) -> Result<()> {
    run_command_dispatched(i, s, c, down, &mut BuiltinSteps)
}

pub fn run_command_dispatched(
    input: &mut dyn Input,
    sink: &mut dyn EventSink,
    cmd: &Command,
    is_tap_start: bool,
    dispatch: &mut dyn StepDispatch,
) -> Result<()> {
    if cmd.mode == "slider" {
        return run_slider_command(input, cmd, 0.0);
    }
    if is_tap_start && cmd.kind != "key" {
        return Ok(());
    }
    let payload = cmd.command.as_deref().unwrap_or_default();
    match cmd.kind.as_str() {
        "board" => {
            if let Some(id) = parse_board_id(cmd.command.as_deref()) {
                sink.change_board(id);
            } else {
                tracing::warn!("board switch without a parsable target id - ignored");
            }
            Ok(())
        }
        "key" => match parse_hotkey(payload).as_slice() {
            [] => Ok(()),
            keys if is_tap_start => input.key_down(keys),
            keys => input.key_up(keys),
        },
        k if ["slobs", "obs", "xsplit", "vmod"]
            .iter()
            .any(|p| k.starts_with(p))
            || k.contains("twitch")
            || k == "play" =>
        {
            tracing::warn!(kind = k, "command type not implemented yet");
            Ok(())
        }
        "multiaction" => run_multiaction(input, sink, payload, dispatch),
        "advance-key" => run_advance_key(input, payload),
        "type" => input.paste_text(payload),
        "screenshot" => input.screenshot(payload),
        "mouse-ctrl" => run_mouse(input, payload),
        "vol" => input.media(
            MediaKey::parse(payload)
                .ok_or_else(|| bad_payload("vol", format!("unknown control {payload:?}")))?,
        ),
        "url" | "dir" | "app" | "file" if payload.is_empty() => Ok(()),
        "url" | "dir" => input.open_url(payload),
        "app" | "file" => match open_args(cmd.options.as_deref()) {
            Some(args) => input.spawn(payload, &args),
            None => input.open_url(payload),
        },
        other => {
            tracing::warn!(kind = other, "unknown command type (extension?) - ignored");
            Ok(())
        }
    }
}

pub fn run_slider_command(_: &mut dyn Input, cmd: &Command, _: f64) -> Result<()> {
    const KNOWN: &str =
        "wheels-volume slider-obs-audio slider-slobs-audio obs-audio-slider slobs-audio-slider";
    let msg = if KNOWN.split(' ').any(|s| s == cmd.kind) {
        "slider backends not implemented yet"
    } else {
        "unknown slider type - ignored"
    };
    tracing::warn!(kind = cmd.kind.as_str(), "{msg}");
    Ok(())
}

fn parse_board_id(command: Option<&str>) -> Option<i64> {
    let s = command?;
    serde_json::from_str::<Value>(s)
        .ok()
        .and_then(|v| v.get("id")?.as_i64())
        .or_else(|| s.trim().parse().ok())
}

const MAX_DELAY_MS: u64 = 60_000;
fn capped_delay(ms: u64) -> u64 {
    if ms > MAX_DELAY_MS {
        tracing::warn!(requested = ms, cap = MAX_DELAY_MS, "delay step capped");
    }
    ms.min(MAX_DELAY_MS)
}

fn parse_steps(kind: &str, raw: &str) -> Result<Vec<Value>> {
    serde_json::from_str(if raw.is_empty() { "[]" } else { raw })
        .map_err(|e| bad_payload(kind, e.to_string()))
}

fn run_multiaction(
    input: &mut dyn Input,
    sink: &mut dyn EventSink,
    raw: &str,
    dispatch: &mut dyn StepDispatch,
) -> Result<()> {
    for step in parse_steps("multiaction", raw)? {
        let g = |k| step.get(k).and_then(Value::as_str);
        let c = Command::from_row(
            g("type").unwrap_or(""),
            g("command"),
            g("options"),
            "button",
        );
        let p = c.command.as_deref().unwrap_or("");
        match c.kind.as_str() {
            "delay" => input.sleep(capped_delay(p.trim().parse().unwrap_or(0)))?,
            "board" => {
                if let Some(id) = parse_board_id(c.command.as_deref()) {
                    sink.change_board(id);
                }
            }
            "key" => {
                let keys = parse_hotkey(p);
                if !keys.is_empty() {
                    input.key_down(&keys)?;
                    input.sleep(150)?;
                    input.key_up(&keys)?;
                }
            }
            _ => dispatch.dispatch_step(input, sink, &c)?,
        }
    }
    Ok(())
}

fn run_advance_key(input: &mut dyn Input, raw: &str) -> Result<()> {
    for step in parse_steps("advance-key", raw)? {
        let act = step.get("action").and_then(Value::as_str).unwrap_or("");
        let val = step.get("value").unwrap_or(&Value::Null);
        match act {
            "down" | "up" => {
                let k = parse_key_name(val.as_str().unwrap_or(""))
                    .ok_or_else(|| bad_payload("advance-key", "bad key"))?;
                if act == "down" {
                    input.key_down(&[k])?;
                } else {
                    input.key_up(&[k])?;
                }
            }
            "delay" => input.sleep(capped_delay(val.as_u64().unwrap_or(0)))?,
            "type" => input.text(val.as_str().unwrap_or(""))?,
            other => tracing::warn!(action = other, "unknown advance-key step"),
        }
    }
    Ok(())
}

fn run_mouse(input: &mut dyn Input, raw: &str) -> Result<()> {
    let v: Value = serde_json::from_str(if raw.is_empty() { "{}" } else { raw })
        .map_err(|e| bad_payload("mouse-ctrl", e.to_string()))?;
    let n = |k| v.get(k).and_then(Value::as_i64).unwrap_or(0) as i32;
    match v.get("action").and_then(Value::as_str) {
        Some("move") => input.mouse_move(n("x"), n("y")),
        Some("lclick") => input.mouse_click(true),
        Some("rclick") => input.mouse_click(false),
        other => Err(bad_payload(
            "mouse-ctrl",
            format!("unknown action {other:?}"),
        )),
    }
}

fn split_args(raw: &str) -> Vec<String> {
    let (mut args, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    for ch in raw.chars() {
        match ch {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

fn open_args(options: Option<&str>) -> Option<Vec<String>> {
    let raw = options?.trim();
    let is_obj =
        raw.starts_with('{') && serde_json::from_str::<Value>(raw).is_ok_and(|v| v.is_object());
    (!raw.is_empty() && !is_obj).then(|| split_args(raw))
}

pub fn parse_hotkey(raw: &str) -> Vec<KeyName> {
    if raw.trim() == "+" {
        return vec![KeyName::Char('+')];
    }
    raw.split('+')
        .filter_map(|p| {
            let n = parse_key_name(p);
            if n.is_none() {
                tracing::warn!(part = p.trim(), "unknown key name in hotkey - skipped");
            }
            n
        })
        .collect()
}

pub struct EnigoInput {
    enigo: Option<enigo::Enigo>,
    unavailable: String,
}
impl EnigoInput {
    pub fn new() -> Result<Self> {
        let e = enigo::Enigo::new(&enigo::Settings::default()).map_err(in_err)?;
        Ok(Self {
            enigo: Some(e),
            unavailable: String::new(),
        })
    }
    pub fn detached(reason: impl Into<String>) -> Self {
        Self {
            enigo: None,
            unavailable: reason.into(),
        }
    }
    fn enigo(&mut self) -> Result<&mut enigo::Enigo> {
        let m = &self.unavailable;
        self.enigo
            .as_mut()
            .ok_or_else(|| in_err(format!("keyboard/mouse backend unavailable: {m}")))
    }
    fn send_keys(&mut self, keys: &[KeyName], dir: Direction) -> Result<()> {
        for k in keys {
            let key = to_enigo_key(k)?;
            self.enigo()?.key(key, dir).map_err(in_err)?;
        }
        Ok(())
    }
}

impl Input for EnigoInput {
    fn key_down(&mut self, keys: &[KeyName]) -> Result<()> {
        self.send_keys(keys, Direction::Press)
    }
    fn key_up(&mut self, keys: &[KeyName]) -> Result<()> {
        self.send_keys(keys, Direction::Release)
    }
    fn key_tap(&mut self, keys: &[KeyName]) -> Result<()> {
        self.key_down(keys)?;
        self.sleep(50)?;
        self.key_up(keys)
    }
    fn text(&mut self, text: &str) -> Result<()> {
        self.enigo()?.text(text).map_err(in_err)
    }
    fn mouse_move(&mut self, x: i32, y: i32) -> Result<()> {
        self.enigo()?
            .move_mouse(x, y, Coordinate::Abs)
            .map_err(in_err)
    }
    fn mouse_click(&mut self, left: bool) -> Result<()> {
        let b = if left { Button::Left } else { Button::Right };
        self.enigo()?.button(b, Direction::Click).map_err(in_err)
    }
    fn media(&mut self, key: MediaKey) -> Result<()> {
        self.enigo()?
            .key(key.to_enigo(), Direction::Click)
            .map_err(in_err)
    }
    #[cfg(any(windows, target_os = "linux"))]
    fn paste_text(&mut self, text: &str) -> Result<()> {
        use pulpit_os::clipboard as cb;
        let prev = cb::get_text().ok().filter(|s| !s.is_empty());
        #[cfg(windows)]
        let seq = {
            cb::set_text(text).map_err(in_err)?;
            cb::sequence_number()
        };
        #[cfg(target_os = "linux")]
        if cb::set_text(text).is_err() {
            return self.text(text);
        }
        let pasted = self.key_tap(&[KeyName::Control, KeyName::Char('v')]);
        if let Some(prev) = prev {
            self.sleep(80)?;
            #[cfg(windows)]
            let same = cb::sequence_number() == seq;
            #[cfg(target_os = "linux")]
            let same = cb::get_text().unwrap_or_default() == text;
            if same {
                let _ = cb::set_text(&prev);
            }
        }
        pasted
    }
    #[cfg(any(windows, target_os = "linux"))]
    fn screenshot(&mut self, dir: &str) -> Result<()> {
        pulpit_os::capture::screenshot_to_dir(dir)
            .map(|_| ())
            .map_err(in_err)
    }
    fn open_url(&mut self, url: &str) -> Result<()> {
        open::that(url).map_err(in_err)
    }
    fn spawn(&mut self, path: &str, args: &[String]) -> Result<()> {
        std::process::Command::new(path)
            .args(args)
            .spawn()
            .map_err(in_err)?;
        Ok(())
    }
    fn sleep(&mut self, ms: u64) -> Result<()> {
        std::thread::sleep(Duration::from_millis(ms));
        Ok(())
    }
}

#[cfg(test)]
pub mod test_support {
    use super::*;
    #[derive(Default)]
    pub struct MockInput {
        pub effects: Vec<Effect>,
    }
    macro_rules! mock_input {
        ($( fn $name:ident ( $($arg:ident : $ty:ty),* ) => $eff:expr ; )*) => {
            impl Input for MockInput {
                $( fn $name(&mut self, $($arg: $ty),*) -> Result<()> { self.effects.push($eff); Ok(()) } )*
            }
        };
    }
    mock_input! {
        fn key_down(k: &[KeyName]) => Effect::KeyDown(k.to_vec());
        fn key_up(k: &[KeyName]) => Effect::KeyUp(k.to_vec());
        fn key_tap(k: &[KeyName]) => Effect::KeyTap(k.to_vec());
        fn text(t: &str) => Effect::Text(t.into());
        fn paste_text(t: &str) => Effect::Text(t.into());
        fn screenshot(d: &str) => Effect::Screenshot(d.into());
        fn mouse_move(x: i32, y: i32) => Effect::MouseMove(x, y);
        fn mouse_click(l: bool) => Effect::MouseClick(l);
        fn media(k: MediaKey) => Effect::Media(k);
        fn open_url(u: &str) => Effect::OpenUrl(u.into());
        fn spawn(p: &str, a: &[String]) => Effect::Spawn(p.into(), a.to_vec());
        fn sleep(ms: u64) => Effect::Sleep(ms);
    }
    #[derive(Default)]
    pub struct MockSink {
        pub boards: Vec<i64>,
    }
    impl EventSink for MockSink {
        fn change_board(&mut self, board_id: i64) {
            self.boards.push(board_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{MockInput, MockSink};
    use Effect as E;
    use KeyName::*;

    fn cmd(kind: &str, payload: &str) -> Command {
        Command::from_row(kind, Some(payload), None, "button")
    }
    fn exec(cmds: &[(Command, bool)]) -> (Vec<Effect>, Vec<i64>) {
        let (mut i, mut s) = (MockInput::default(), MockSink::default());
        for (c, start) in cmds {
            run_command(&mut i, &mut s, c, *start).unwrap();
        }
        (i.effects, s.boards)
    }
    fn run(cmds: &[(&str, &str)]) -> (Vec<Effect>, Vec<i64>) {
        let v: Vec<_> = cmds.iter().map(|&(k, p)| (cmd(k, p), false)).collect();
        exec(&v)
    }

    #[test]
    fn hotkey_and_fkeys() {
        for (raw, want) in [
            ("CTRL + SHIFT + K", vec![Control, Shift, Char('k')]),
            ("f5", vec![Function(5)]),
            ("ENTER", vec![Return]),
            ("plus", vec![Char('+')]),
            ("+", vec![Char('+')]),
            ("CTRL+plus", vec![Control, Char('+')]),
            ("CTRL+bogus+P", vec![Control, Char('p')]),
        ] {
            assert_eq!(parse_hotkey(raw), want);
        }
        let keys: std::collections::HashSet<_> = (1..=24u8)
            .map(|n| to_enigo_key(&Function(n)).unwrap())
            .collect();
        assert_eq!(keys.len(), 24);
        assert!(to_enigo_key(&Function(0)).is_err() && to_enigo_key(&Function(25)).is_err());
    }

    #[test]
    fn builtin_kinds_and_detached_input() {
        let yes =
            "board key multiaction advance-key type screenshot mouse-ctrl vol url dir app file";
        let no =
            "obs-start spotify-playback spotify-like play vmod-mute twitch-live url-to-call si-cpu";
        assert!(yes.split_whitespace().all(is_builtin_kind));
        assert!(no.split_whitespace().all(|k| !is_builtin_kind(k)));
        let mut inp = EnigoInput::detached("no display");
        for e in [
            inp.key_tap(&[Char('a')]).unwrap_err(),
            inp.text("hi").unwrap_err(),
            inp.media(MediaKey::PlayPause).unwrap_err(),
        ] {
            assert!(matches!(e, ActionError::Input(m) if m.contains("no display")));
        }
        assert!(inp.sleep(0).is_ok());
    }

    #[test]
    fn dispatch_keys_multiaction_and_advance_key() {
        let (k, u) = (cmd("key", "CTRL + K"), cmd("url", "https://example.com"));
        let m = cmd(
            "multiaction",
            r#"[{"type":"board","command":"{\"id\":7}"}]"#,
        );
        let (eff, b) = exec(&[
            (k.clone(), true),
            (k, false),
            (u.clone(), true),
            (m, true),
            (u, false),
        ]);
        let w = vec![
            E::KeyDown(vec![Control, Char('k')]),
            E::KeyUp(vec![Control, Char('k')]),
            E::OpenUrl("https://example.com".into()),
        ];
        assert_eq!((eff, b), (w, vec![]));

        let ma = r#"[{"type":"delay","command":"100"},{"type":"board","command":"{\"id\":7}"},{"type":"key","command":"ENTER"},{"type":"url","command":"https://example.com"}]"#;
        let ak = r#"[{"action":"down","value":"SHIFT"},{"action":"delay","value":50},{"action":"up","value":"SHIFT"},{"action":"type","value":"hi"}]"#;
        let (eff, b) = run(&[
            ("multiaction", r#"[{"type":"delay","command":"999999"}]"#),
            ("advance-key", r#"[{"action":"delay","value":999999}]"#),
            ("multiaction", ma),
            ("advance-key", ak),
        ]);
        let w = vec![
            E::Sleep(MAX_DELAY_MS),
            E::Sleep(MAX_DELAY_MS),
            E::Sleep(100),
            E::KeyDown(vec![Return]),
            E::Sleep(150),
            E::KeyUp(vec![Return]),
            E::OpenUrl("https://example.com".into()),
            E::KeyDown(vec![Shift]),
            E::Sleep(50),
            E::KeyUp(vec![Shift]),
            E::Text("hi".into()),
        ];
        assert_eq!((eff, b), (w, vec![7]));

        #[derive(Default)]
        struct Claim(Vec<String>);
        impl StepDispatch for Claim {
            fn dispatch_step(
                &mut self,
                _: &mut dyn Input,
                _: &mut dyn EventSink,
                c: &Command,
            ) -> Result<()> {
                self.0.push(c.kind.clone());
                Ok(())
            }
        }
        let (mut i, mut s, mut d) = (MockInput::default(), MockSink::default(), Claim::default());
        let raw = r#"[{"type":"key","command":"ENTER"},{"type":"board","command":"{\"id\":7}"},{"type":"delay","command":"100"},{"type":"speaker-device","command":"{}"}]"#;
        run_command_dispatched(&mut i, &mut s, &cmd("multiaction", raw), false, &mut d).unwrap();
        assert_eq!((d.0, s.boards), (vec!["speaker-device".into()], vec![7]));
        assert!(
            i.effects.contains(&E::KeyDown(vec![Return])) && i.effects.contains(&E::Sleep(100))
        );
    }

    #[test]
    fn open_args_mouse_vol_board_and_stubs() {
        let app = |p, o| (Command::from_row("app", Some(p), Some(o), "button"), false);
        let sp = |p: &str, a: &[&str]| E::Spawn(p.into(), a.iter().map(|s| (*s).into()).collect());
        let (eff, b) = exec(&[
            app("C:\\Program Files\\tool.exe", "--msg \"hello world\""),
            app(
                "C:\\tools\\rift.cmd",
                r#"{"gestures":["long-press"],"gesture_actions":{}}"#,
            ),
            app("tool.exe", "{x} --flag"),
        ]);
        let w = vec![
            sp("C:\\Program Files\\tool.exe", &["--msg", "hello world"]),
            E::OpenUrl("C:\\tools\\rift.cmd".into()),
            sp("tool.exe", &["{x}", "--flag"]),
        ];
        assert_eq!((eff, b), (w, vec![]));

        let (eff, b) = run(&[
            ("mouse-ctrl", r#"{"action":"move","x":10,"y":20}"#),
            ("mouse-ctrl", r#"{"action":"lclick"}"#),
            ("mouse-ctrl", r#"{"action":"rclick"}"#),
            ("vol", "vol_mute"),
            ("type", "hello"),
            ("url", "https://x.co"),
            ("board", r#"{"id":3}"#),
            ("board", "7"),
            ("board", "nope"),
            ("obs-scene", "Cam"),
            ("speaker-volume", ""),
            ("spotify-playback", "play"),
        ]);
        let w = vec![
            E::MouseMove(10, 20),
            E::MouseClick(true),
            E::MouseClick(false),
            E::Media(MediaKey::Mute),
            E::Text("hello".into()),
            E::OpenUrl("https://x.co".into()),
        ];
        assert_eq!((eff, b), (w, vec![3, 7]));
        let sl = Command::from_row("speaker-volume", None, None, "slider");
        run_slider_command(&mut MockInput::default(), &sl, 0.5).unwrap();
    }
}
