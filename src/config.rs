use crate::machine::{Machine, checked};
use anyhow::Result;
use serde_yaml::Value;
use std::collections::HashSet;

#[derive(Default, Debug)]
pub struct Config {
    pub setup: String,
    pub archive: String,
    pub start_immediately: bool,
    pub shared: Vec<String>,
}

pub fn read_config(machine: Machine<'_>, root: &str, name: &str) -> Result<String> {
    let output = machine.shell_output(
        r#"
file=$1/$2
[ ! -L "$file" ] && [ -f "$file" ] || exit 0
head -c 262145 "$file"
"#,
        &[root, name],
    )?;
    if !output.status.success() {
        return checked(output, &format!("reading {root}/{name}"));
    }
    if output.stdout.len() > 256 * 1024 {
        eprintln!("warning: ignoring oversized {root}/{name}");
        return Ok(String::new());
    }
    match String::from_utf8(output.stdout) {
        Ok(content) => Ok(content),
        Err(error) => {
            eprintln!("warning: ignoring {root}/{name}: {error}");
            Ok(String::new())
        }
    }
}

impl Config {
    pub fn load(machine: Machine<'_>, root: &str) -> Result<Self> {
        let text = read_config(machine, root, "orca.yaml")?;
        Ok(Self::parse_or_warn(&text, root))
    }

    pub fn parse_or_warn(text: &str, root: &str) -> Self {
        match Self::parse(text) {
            Ok(config) => config,
            Err(error) => {
                eprintln!("warning: ignoring invalid {root}/orca.yaml: {error}");
                Self::default()
            }
        }
    }

    fn parse(text: &str) -> Result<Self, serde_yaml::Error> {
        let mut value: Value = serde_yaml::from_str(text)?;
        value.apply_merge()?;
        Ok(Self {
            setup: field(&value["scripts"]["setup"]).unwrap_or_default().into(),
            archive: field(&value["scripts"]["archive"])
                .unwrap_or_default()
                .into(),
            start_immediately: field(&value["setupAgentStartupPolicy"])
                == Some("start-immediately"),
            shared: distinct(
                value["worktree"]["sharedDirectories"]
                    .as_sequence()
                    .into_iter()
                    .flatten()
                    .take(100)
                    .filter_map(field)
                    .filter_map(safe_path),
                100,
            ),
        })
    }
}

fn field(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| text.len() <= 64 * 1024 && !text.contains('\0'))
}

fn safe_path(text: &str) -> Option<String> {
    let path = text.replace('\\', "/");
    let path = path
        .strip_prefix("./")
        .unwrap_or(&path)
        .trim_end_matches('/');
    let drive = path.as_bytes().get(1) == Some(&b':') && path.as_bytes()[0].is_ascii_alphabetic();
    if drive
        || path.contains('\0')
        || path.split('/').any(|part| {
            part.is_empty() || matches!(part, "." | "..") || part.eq_ignore_ascii_case(".git")
        })
    {
        return None;
    }
    Some(path.into())
}

fn distinct(paths: impl Iterator<Item = String>, limit: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    paths
        .filter(|path| seen.insert(path.clone()))
        .take(limit)
        .collect()
}

pub fn includes(machine: Machine<'_>, root: &str) -> Result<Vec<String>> {
    let text = read_config(machine, root, ".worktreeinclude")?;
    let mut paths = distinct(
        text.lines()
            .map(str::trim)
            .filter(|line| !line.starts_with(['#', '!']) && !line.contains(['*', '?']))
            .filter_map(safe_path),
        1001,
    );
    if paths.len() > 1000 {
        eprintln!("warning: ignoring .worktreeinclude entries after the first 1000 paths");
        paths.truncate(1000);
    }
    paths.sort();
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_and_duplicate_yaml_are_rejected() {
        assert!(Config::parse("scripts: [").is_err());
        assert!(Config::parse("scripts: {setup: a, setup: b}").is_err());
    }

    #[test]
    fn paths_and_wrong_field_types_do_not_discard_valid_siblings() {
        let config = Config::parse(
            r#"
scripts: {setup: false, archive: ' cleanup '}
setupAgentStartupPolicy: start-immediately
worktree:
  sharedDirectories: [./valid/, valid, ../outside, x/.git/data, 'Z:\outside', 123, a//b]
"#,
        )
        .unwrap();
        assert_eq!(config.setup, "");
        assert_eq!(config.archive, "cleanup");
        assert!(config.start_immediately);
        assert_eq!(config.shared, ["valid"]);
    }
}
