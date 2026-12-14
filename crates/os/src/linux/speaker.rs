//! Default-playback control through `pactl` (PulseAudio / PipeWire).

use crate::linux::{run_tool, TOOL_TIMEOUT};
use crate::{AudioDevice, OsError, Result, Speaker};

pub(crate) struct LinuxSpeaker;

fn pactl(args: &[&str]) -> Result<String> {
    let out = run_tool(
        "speaker: pactl not found",
        "pactl",
        args,
        None,
        TOOL_TIMEOUT,
    )?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

impl Speaker for LinuxSpeaker {
    fn volume(&mut self) -> Result<f32> {
        parse_volume_percent(&pactl(&["get-sink-volume", "@DEFAULT_SINK@"])?)
    }
    fn muted(&mut self) -> Result<bool> {
        parse_mute(&pactl(&["get-sink-mute", "@DEFAULT_SINK@"])?)
    }
    fn set_volume(&mut self, percent: f32) -> Result<()> {
        let val = format!("{:.0}%", percent.round().clamp(0.0, 100.0));
        pactl(&["set-sink-volume", "@DEFAULT_SINK@", &val]).map(|_| ())
    }
    fn devices(&mut self) -> Result<Vec<AudioDevice>> {
        let def = self.active_device()?;
        parse_sink_list(&pactl(&["-f", "json", "list", "sinks"])?, &def)
    }
    fn active_device(&mut self) -> Result<String> {
        let name = pactl(&["get-default-sink"])?.trim().to_string();
        if name.is_empty() {
            return Err(OsError::Failed("pactl: no default sink".into()));
        }
        Ok(name)
    }
    fn set_active_device(&mut self, id: &str) -> Result<()> {
        pactl(&["set-default-sink", id]).map(|_| ())
    }
}

pub(crate) fn parse_volume_percent(output: &str) -> Result<f32> {
    let err = || {
        OsError::Failed(format!(
            "pactl volume output unparsable: {}",
            first_line(output)
        ))
    };
    let before = output[..output.find('%').ok_or_else(err)?].trim_end();
    let start = before
        .rfind(|c: char| !c.is_ascii_digit())
        .map_or(0, |i| i + 1);
    before
        .get(start..)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<f32>().ok())
        .map(|v| v.clamp(0.0, 100.0))
        .ok_or_else(err)
}

pub(crate) fn parse_mute(output: &str) -> Result<bool> {
    match output.trim() {
        s if s.ends_with("yes") => Ok(true),
        s if s.ends_with("no") => Ok(false),
        _ => Err(OsError::Failed(format!(
            "pactl mute output unparsable: {}",
            first_line(output)
        ))),
    }
}

pub(crate) fn parse_sink_list(json: &str, default_sink: &str) -> Result<Vec<AudioDevice>> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| OsError::Failed(format!("pactl sink list: {e}")))?;
    let arr = v
        .as_array()
        .ok_or_else(|| OsError::Failed("pactl sink list: not a JSON array".into()))?;
    Ok(arr
        .iter()
        .map(|s| {
            let id = s.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let name = s
                .get("description")
                .and_then(|v| v.as_str())
                .filter(|d| !d.is_empty())
                .unwrap_or(id);
            AudioDevice {
                id: id.into(),
                name: name.into(),
                is_default: id == default_sink,
            }
        })
        .collect())
}

fn first_line(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(80)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pactl_parsers() {
        let vol = "Volume: front-left: 26214 /  40% / -23.88 dB, front-right: 26214 / 40%\n";
        assert_eq!(parse_volume_percent(vol).unwrap(), 40.0);
        assert_eq!(parse_volume_percent("Volume: 0%").unwrap(), 0.0);
        assert_eq!(parse_volume_percent("Volume: 153%").unwrap(), 100.0);
        for bad in ["", "Volume: muted", "no percent", "Volume: %"] {
            assert!(parse_volume_percent(bad).is_err());
        }

        assert!(!parse_mute("Mute: no\n").unwrap());
        assert!(parse_mute("Mute: yes\n").unwrap() && parse_mute("Mute: yes").unwrap());
        assert!(parse_mute("Wyciszono: tak\n").is_err() && parse_mute("").is_err());

        let sinks = r#"[{"name":"alsa_output.analog","description":"Built-in Audio"},{"name":"bluez_sink.11","description":""}]"#;
        let devs = parse_sink_list(sinks, "alsa_output.analog").unwrap();
        assert_eq!(
            devs,
            vec![
                AudioDevice {
                    id: "alsa_output.analog".into(),
                    name: "Built-in Audio".into(),
                    is_default: true
                },
                AudioDevice {
                    id: "bluez_sink.11".into(),
                    name: "bluez_sink.11".into(),
                    is_default: false
                },
            ]
        );
        assert!(parse_sink_list("not json", "x").is_err() && parse_sink_list("{}", "x").is_err());
    }
}
