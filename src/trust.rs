use crate::{
    git,
    machine::{Machine, quote},
};
use anyhow::{Result, bail};
use sha2::{Digest, Sha256};

pub struct Scripts {
    pub setup: String,
    pub archive: String,
}

impl Scripts {
    pub fn empty(&self) -> bool {
        self.setup.is_empty() && self.archive.is_empty()
    }

    pub fn hash(&self) -> String {
        let mut hash = Sha256::new();
        for script in [&self.setup, &self.archive] {
            hash.update((script.len() as u64).to_be_bytes());
            hash.update(script);
        }
        format!("{:x}", hash.finalize())
    }
}

pub struct Trust {
    pub identity: String,
    key: String,
}

const STORE: &str = r#"store=${XDG_STATE_HOME:-"$HOME/.local/state"}/hwt/trust"#;

impl Trust {
    pub fn new(machine: Machine<'_>, primary: &str) -> Self {
        let identity = git::git(machine, primary, &["remote", "get-url", "origin"])
            .map(|url| url.trim_end_matches('\n').to_owned())
            .unwrap_or_else(|_| primary.into());
        let key = format!("{:x}", Sha256::digest(identity.as_bytes()));
        Self { identity, key }
    }

    pub fn contains(&self, machine: Machine<'_>, scripts: &Scripts) -> Result<bool> {
        let output = machine.shell(
            &format!(
                r#"{STORE}
if [ -f "$store/$1/$2" ]; then printf yes; fi"#
            ),
            &[&self.key, &scripts.hash()],
        )?;
        Ok(output == "yes")
    }

    pub fn approve(&self, machine: Machine<'_>, scripts: &Scripts) -> Result<()> {
        machine.shell(
            &format!(
                r#"set -e
umask 077
{STORE}
mkdir -p "$store/$1"
tmp=$(mktemp "$store/$1/.entry.XXXXXX")
trap 'command rm -- "$tmp" 2>/dev/null || true' EXIT
printf '%s\n' "$3" > "$tmp"
mv -f -- "$tmp" "$store/$1/$2""#
            ),
            &[&self.key, &scripts.hash(), &self.identity],
        )?;
        Ok(())
    }

    pub fn revoke(&self, machine: Machine<'_>) -> Result<()> {
        machine.shell(
            &format!(
                r#"set -e
{STORE}
if [ -d "$store/$1" ]; then
  for entry in "$store/$1"/*; do
    if [ -f "$entry" ]; then command rm -- "$entry"; fi
  done
  rmdir "$store/$1"
fi"#
            ),
            &[&self.key],
        )?;
        Ok(())
    }
}

pub fn entries(machine: Machine<'_>) -> Result<Vec<serde_json::Value>> {
    let output = machine.shell(
        &format!(
            r#"set -e
{STORE}
for entry in "$store"/*/*; do
  [ -f "$entry" ] || continue
  printf '%s\0' "${{entry##*/}}"
  identity=$(cat "$entry")
  printf '%s\0' "$identity"
done"#
        ),
        &[],
    )?;
    Ok(output
        .split_terminator('\0')
        .collect::<Vec<_>>()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|entry| serde_json::json!({"hash": entry[0], "identity": entry[1]}))
        .collect())
}

pub fn command(machine: Machine<'_>, path: &str) -> String {
    match machine.label {
        Some(machine) => format!(
            "hwt trust {} --machine {} --yes",
            quote(path),
            quote(machine)
        ),
        None => format!("hwt trust {} --yes", quote(path)),
    }
}

pub fn confirm() -> Result<()> {
    use std::io::{IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        bail!("review the scripts above and rerun with --yes to approve");
    }
    eprint!("Approve these scripts? [y/N] ");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        bail!("approval declined");
    }
    Ok(())
}
