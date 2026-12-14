use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::io::Write;
use std::process::{Command, Output, Stdio};

#[derive(Clone, Copy)]
pub struct Machine<'a> {
    pub label: Option<&'a str>,
    pub ssh_target: Option<&'a str>,
}

pub fn ssh_target(label: &str) -> Result<String> {
    let output = Command::new("herdr")
        .args(["machine", "list", "--json"])
        .output()?;
    let machines: Vec<Value> = serde_json::from_str(&checked(output, "herdr machine list")?)?;
    machines
        .iter()
        .find(|machine| machine["label"] == label || machine["id"] == label)
        .and_then(|machine| machine["target"].as_str())
        .map(str::to_owned)
        .with_context(|| format!("unknown Herdr machine {label:?}"))
}

pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn checked(output: Output, operation: &str) -> Result<String> {
    if !output.status.success() {
        bail!(
            "{operation} failed ({}): {}{}",
            output.status,
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout),
        );
    }
    String::from_utf8(output.stdout).context("command output was not UTF-8")
}

#[derive(Debug)]
struct HerdrError {
    operation: String,
    details: Value,
}

impl std::fmt::Display for HerdrError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.operation, self.details)
    }
}

impl std::error::Error for HerdrError {}

pub fn has_herdr_code(error: &anyhow::Error, code: &str) -> bool {
    error
        .downcast_ref::<HerdrError>()
        .is_some_and(|error| error.details["code"] == code)
}

impl Machine<'_> {
    pub fn shell_output(self, script: &str, args: &[&str]) -> Result<Output> {
        self.shell_command(script, args)
            .output()
            .context("could not run target shell")
    }

    fn shell_command(self, script: &str, args: &[&str]) -> Command {
        let mut command = match self.ssh_target {
            Some(machine) => {
                let remote = ["env", "GIT_TERMINAL_PROMPT=0", "bash", "-c", script, "hwt"]
                    .into_iter()
                    .chain(args.iter().copied())
                    .map(quote)
                    .collect::<Vec<_>>()
                    .join(" ");
                let mut command = Command::new("ssh");
                command.args(["-o", "BatchMode=yes", "--", machine, &remote]);
                command
            }
            None => {
                let mut command = Command::new("bash");
                command.args(["-c", script, "hwt"]).args(args);
                command
            }
        };
        command.env("GIT_TERMINAL_PROMPT", "0");
        command
    }

    /// Like `shell`, with `input` on standard input, so it never appears in a process list.
    pub fn shell_input(self, script: &str, args: &[&str], input: &[u8]) -> Result<String> {
        let mut child = self
            .shell_command(script, args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("could not run target shell")?;
        child
            .stdin
            .take()
            .context("target shell has no input")?
            .write_all(input)?;
        checked(child.wait_with_output()?, "target shell")
    }

    pub fn shell(self, script: &str, args: &[&str]) -> Result<String> {
        let output = self.shell_output(script, args)?;
        if output.status.success() && !output.stderr.is_empty() {
            eprint!("{}", String::from_utf8_lossy(&output.stderr));
        }
        checked(output, "target shell")
    }

    pub fn herdr(self, args: &[&str]) -> Result<Value> {
        let mut command = Command::new("herdr");
        if let Some(machine) = self.label {
            command.args(["--machine", machine]);
        }
        let operation = format!("herdr {}", args.join(" "));
        let output = command.args(args).output()?;
        let response = serde_json::from_slice::<Value>(&output.stdout);
        let details = response
            .as_ref()
            .ok()
            .and_then(|value| value.get("error"))
            .cloned()
            .or_else(|| {
                if output.status.success() {
                    return None;
                }
                serde_json::from_slice::<Value>(&output.stderr)
                    .ok()?
                    .get("error")
                    .cloned()
            });
        if let Some(details) = details {
            return Err(HerdrError { operation, details }.into());
        }
        let output = checked(output, &operation)?;
        // Herdr 0.9.5's pane run succeeds without writing a response.
        if args.starts_with(&["pane", "run"]) && output.is_empty() {
            return Ok(Value::Null);
        }
        let value = response.with_context(|| format!("invalid response from {operation}"))?;
        Ok(value["result"].clone())
    }
}
