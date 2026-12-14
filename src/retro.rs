//! An opt-in record of what each command cost: its name, duration and outcome.
//! Off until `hwt retro on`; while off, a command only checks that the switch is absent.

use anyhow::{Context, Result};
use clap::{Args, ValueEnum};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const CAP: u64 = 5 * 1024 * 1024;

/// The fields of the event being recorded. None while the record is off.
static NOTES: Mutex<Option<Map<String, Value>>> = Mutex::new(None);

#[derive(Clone, Copy, ValueEnum)]
enum Switch {
    On,
    Off,
}

#[derive(Args)]
pub struct Retro {
    action: Option<Switch>,
    /// Only events at or after this Unix time.
    #[arg(long)]
    since: Option<u64>,
    /// Only events before this Unix time.
    #[arg(long)]
    until: Option<u64>,
}

fn dir() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()) {
        Some(state) => PathBuf::from(state),
        None => {
            PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".local/state")
        }
    };
    Ok(base.join("hwt"))
}

fn switch() -> Result<PathBuf> {
    Ok(dir()?.join("retro"))
}

fn events() -> Result<PathBuf> {
    Ok(dir()?.join("events.jsonl"))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Starts an event when the record is on.
pub fn begin() -> Option<Instant> {
    if !switch().is_ok_and(|path| path.exists()) {
        return None;
    }
    *NOTES.lock().ok()? = Some(Map::new());
    Some(Instant::now())
}

/// Adds a field to the event. Does nothing while the record is off.
pub fn note(key: &str, value: impl Into<Value>) {
    if let Ok(mut notes) = NOTES.lock()
        && let Some(notes) = notes.as_mut()
    {
        notes.insert(key.into(), value.into());
    }
}

/// The last component of a path: a repository or worktree folder name.
pub fn leaf(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

/// Appends the event. A failure to record never fails the command.
pub fn finish(started: Option<Instant>, command: &str, exit: i32) {
    let Some(started) = started else { return };
    let Some(mut event) = NOTES.lock().ok().and_then(|mut notes| notes.take()) else {
        return;
    };
    event.insert("at".into(), now().into());
    event.insert("cmd".into(), command.into());
    event.insert("ms".into(), (started.elapsed().as_millis() as u64).into());
    event.insert("exit".into(), exit.into());
    let _ = append(&Value::Object(event));
}

fn append(event: &Value) -> Result<()> {
    let path = events()?;
    if fs::metadata(&path).is_ok_and(|file| file.len() > CAP) {
        let old = fs::read(&path)?;
        let half = &old[old.len() / 2..];
        let start = half
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1);
        let tmp = path.with_extension("jsonl.tmp");
        private()
            .truncate(true)
            .open(&tmp)?
            .write_all(&half[start..])?;
        fs::rename(&tmp, &path)?;
    }
    private()
        .append(true)
        .open(&path)?
        .write_all(format!("{event}\n").as_bytes())?;
    Ok(())
}

fn private() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true).create(true).mode(0o600);
    options
}

fn read(since: Option<u64>, until: Option<u64>) -> Result<Vec<Value>> {
    let Ok(text) = fs::read_to_string(events()?) else {
        return Ok(Vec::new());
    };
    Ok(text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| {
            let at = event["at"].as_u64().unwrap_or(0);
            since.is_none_or(|since| at >= since) && until.is_none_or(|until| at < until)
        })
        .collect())
}

fn short(ms: u64) -> String {
    match ms {
        0..1000 => format!("{ms}ms"),
        1000..60_000 => format!("{:.1}s", ms as f64 / 1000.0),
        _ => format!("{}m {}s", ms / 60_000, ms % 60_000 / 1000),
    }
}

fn median(values: &mut [u64]) -> u64 {
    values.sort_unstable();
    values.get(values.len() / 2).copied().unwrap_or(0)
}

fn render(events: &[Value]) -> String {
    let mut commands: BTreeMap<&str, (Vec<u64>, usize)> = BTreeMap::new();
    let mut setups = Vec::new();
    let mut kept: BTreeMap<String, u64> = BTreeMap::new();
    for event in events {
        let entry = commands
            .entry(event["cmd"].as_str().unwrap_or("?"))
            .or_default();
        entry.0.push(event["ms"].as_u64().unwrap_or(0));
        entry.1 += usize::from(event["exit"] != 0);
        if let Some(ms) = event["setup_ms"].as_u64() {
            setups.push(ms);
        }
        for (code, count) in event["kept"].as_object().into_iter().flatten() {
            *kept.entry(code.clone()).or_default() += count.as_u64().unwrap_or(0);
        }
    }
    let mut out = format!("{} command(s) recorded\n", events.len());
    if !commands.is_empty() {
        out += "  command  count  nonzero  median     max\n";
    }
    for (command, (mut times, nonzero)) in commands {
        let max = times.iter().copied().max().unwrap_or(0);
        out += &format!(
            "  {command:<7}  {:>5}  {nonzero:>7}  {:>6}  {:>6}\n",
            times.len(),
            short(median(&mut times)),
            short(max)
        );
    }
    if !setups.is_empty() {
        let max = setups.iter().copied().max().unwrap_or(0);
        out += &format!(
            "  setup waits: {} · median {} · max {}\n",
            setups.len(),
            short(median(&mut setups)),
            short(max)
        );
    }
    if !kept.is_empty() {
        let reasons: Vec<_> = kept
            .iter()
            .map(|(code, count)| format!("{code} ×{count}"))
            .collect();
        out += &format!("  kept at removal: {}\n", reasons.join(" · "));
    }
    out
}

impl Retro {
    pub fn run(&self, json_output: bool) -> Result<i32> {
        let switch = switch()?;
        match self.action {
            Some(Switch::On) => {
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(dir()?)?;
                private().open(&switch)?;
            }
            Some(Switch::Off) if switch.exists() => fs::remove_file(&switch)?,
            _ => {}
        }
        let on = switch.exists();
        if self.action.is_some() {
            if json_output {
                println!("{}", json!({"on": on}));
            } else if on {
                println!(
                    "retro is on: hwt records each command's name, duration and outcome in {}",
                    events()?.display()
                );
            } else {
                println!(
                    "retro is off: hwt records nothing. Earlier records stay in {}",
                    events()?.display()
                );
            }
            return Ok(0);
        }
        let events = read(self.since, self.until)?;
        if json_output {
            println!("{}", json!({"on": on, "events": events}));
        } else if !on && events.is_empty() {
            println!("retro is off. hwt retro on turns it on for this machine.");
        } else {
            print!(
                "hwt retro ({}): {}",
                if on { "on" } else { "off" },
                render(&events)
            );
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_counts_commands_setup_waits_and_kept_reasons() {
        let events = [
            json!({"cmd": "new", "ms": 2000, "exit": 0, "setup_ms": 1500}),
            json!({"cmd": "new", "ms": 400, "exit": 1}),
            json!({"cmd": "rm", "ms": 90_000, "exit": 3, "kept": {"dirty": 1}}),
        ];
        let out = render(&events);
        assert!(out.starts_with("3 command(s) recorded\n"), "{out}");
        assert!(
            out.contains("  new          2        1    2.0s    2.0s\n"),
            "{out}"
        );
        assert!(
            out.contains("  rm           1        1  1m 30s  1m 30s\n"),
            "{out}"
        );
        assert!(
            out.contains("setup waits: 1 · median 1.5s · max 1.5s"),
            "{out}"
        );
        assert!(out.contains("kept at removal: dirty ×1"), "{out}");
    }

    #[test]
    fn leaf_names_the_last_folder() {
        assert_eq!(leaf("/a/b/repo/"), "repo");
        assert_eq!(leaf("repo"), "repo");
    }
}
