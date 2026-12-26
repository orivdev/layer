//! `hook`: reads a command an agent is about to run and queues its heavy parts.
//!
//! Whatever goes wrong here, the agent's command must still run unchanged, so
//! every failure simply prints nothing.

use std::cell::RefCell;
use std::env;
use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::Path;

use oriv_detect::rewrite;
use oriv_queue::{Job, State, time_left_ms};
use serde_json::{Value, json};

use crate::view::duration;
use crate::{Config, open_queue};

/// Claude Code's own limits for a background command. It counts waiting too,
/// so a queued command gets the longest one and `run --time-limit` the usual.
const BACKGROUND_LIMIT_MS: u64 = 1_800_000;
const LONGEST_BACKGROUND_LIMIT_MS: u64 = 7_200_000;
/// Tell the agent about the line from this many jobs or this much time.
const LONG_LINE_JOBS: usize = 3;
const LONG_LINE_MS: u64 = 600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Claude,
    Codex,
    Antigravity,
}

impl Tool {
    pub fn parse(name: &OsStr) -> Option<Self> {
        match name.to_str()? {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "antigravity" => Some(Self::Antigravity),
            _ => None,
        }
    }
}

pub fn run(tool: Tool) {
    if let Some(answer) = answer(tool) {
        println!("{answer}");
    }
}

fn answer(tool: Tool) -> Option<Value> {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text).ok()?;
    let input: Value = serde_json::from_str(&text).ok()?;
    // Do not send commands to a queue that would refuse them.
    let queue = open_queue().ok()?;
    let config = Config::load(&queue).ok()?;
    let program = env::current_exe().ok()?;
    let jobs = || queue.jobs().unwrap_or_default();
    respond(tool, &input, &config, program.to_str()?, jobs)
}

fn respond(
    tool: Tool,
    input: &Value,
    config: &Config,
    program: &str,
    jobs: impl FnOnce() -> Vec<Job>,
) -> Option<Value> {
    let (args, name) = match tool {
        Tool::Claude | Tool::Codex if input["tool_name"] == "Bash" => {
            (&input["tool_input"], "command")
        }
        Tool::Antigravity if input["toolCall"]["name"] == "run_command" => {
            (&input["toolCall"]["args"], "CommandLine")
        }
        _ => return None,
    };
    // Antigravity's own mark for something that keeps running.
    if args["IsDaemon"] == true {
        return None;
    }
    let folder = args["Cwd"].as_str().or(input["cwd"].as_str())?;
    let folder = Path::new(folder);
    if config
        .skip_folders
        .iter()
        .any(|skip| folder.starts_with(skip))
    {
        return None;
    }
    let time_limit = background_limit(tool, args);
    let limit = time_limit.map_or(String::new(), |ms| {
        format!("--time-limit {} ", ms.div_ceil(1_000))
    });
    let labels = RefCell::new(Vec::new());
    let command = rewrite(args[name].as_str()?, folder, |label| {
        labels.borrow_mut().push(label.to_owned());
        format!(
            "{} run --fail-open {limit}--label {} -- ",
            quote(program),
            quote(label)
        )
    })?;

    if tool == Tool::Antigravity {
        return Some(json!({ "overwrite": { name: command } }));
    }
    // Both tools replace the whole input, so the other fields go back too.
    let mut args = args.clone();
    args[name] = command.into();
    if time_limit.is_some() {
        args["timeout"] = LONGEST_BACKGROUND_LIMIT_MS.into();
    }
    let mut output = json!({ "hookEventName": "PreToolUse", "updatedInput": args });
    if tool == Tool::Codex {
        // Codex ignores a changed command without this. Claude Code does not
        // need it, and there it would skip the user's own approval.
        output["permissionDecision"] = "allow".into();
    } else if !config.observe
        && let Some(note) = long_line(&jobs(), &labels.into_inner())
    {
        output["additionalContext"] = note.into();
    }
    Some(json!({ "hookSpecificOutput": output }))
}

/// The limit a background command in Claude Code would have had, if there is
/// room to give it a longer one. Slow commands in front only move to the
/// background, so they keep theirs.
fn background_limit(tool: Tool, args: &Value) -> Option<u64> {
    if tool != Tool::Claude || args["run_in_background"] != true {
        return None;
    }
    let limit = match &args["timeout"] {
        Value::Null => BACKGROUND_LIMIT_MS,
        given => given.as_u64()?,
    };
    (limit > 0 && limit < LONGEST_BACKGROUND_LIMIT_MS).then_some(limit)
}

/// What an agent should know before it adds to a long line.
fn long_line(jobs: &[Job], labels: &[String]) -> Option<String> {
    let left = time_left_ms(jobs);
    if jobs.len() < LONG_LINE_JOBS && left < LONG_LINE_MS {
        return None;
    }
    let work = match left {
        0 => String::new(),
        ms => format!(", roughly {} of work", duration(ms)),
    };
    let same: Vec<String> = jobs
        .iter()
        .filter(|job| job.state == State::Waiting && labels.contains(&job.label))
        .map(|job| format!("#{} {} in {}", job.id, job.label, job.project))
        .collect();
    let same = if same.is_empty() {
        String::new()
    } else {
        format!(
            " The same kind of job is already waiting: {}. If one of those is yours and this \
             replaces it, stop the old one first.",
            same.join(", ")
        )
    };
    Some(format!(
        "Oriv Layer: {} heavy job(s) are running or waiting on this machine{work}. This command \
         waits for its turn, so run it in the background, and do not start it again while it \
         waits.{same}",
        jobs.len()
    ))
}

fn quote(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-:".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.into()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "/bin/oriv-layer run --fail-open --label 'go test' -- ";

    fn ask(tool: Tool, input: &Value) -> Option<Value> {
        let config = Config {
            skip_folders: vec!["/work/live".into()],
            ..Config::default()
        };
        respond(tool, input, &config, "/bin/oriv-layer", Vec::new)
    }

    fn waiting(id: u64, label: &str, typical_ms: Option<u64>) -> Job {
        Job {
            id,
            state: State::Waiting,
            label: label.into(),
            project: "app".into(),
            queued_at_ms: 0,
            started_at_ms: None,
            command: None,
            typical_ms,
            longest_ms: typical_ms,
            passed_ms: 0,
        }
    }

    #[test]
    fn waiting_does_not_use_up_a_background_time_limit() {
        let changed = |input: Value| {
            let input = json!({ "tool_name": "Bash", "cwd": "/work/app", "tool_input": input });
            let answer = ask(Tool::Claude, &input).unwrap();
            let input = &answer["hookSpecificOutput"]["updatedInput"];
            let command = input["command"].as_str().unwrap().to_owned();
            (command, input["timeout"].as_u64())
        };
        let (command, limit) = changed(json!({ "command": "go test", "run_in_background": true }));
        assert!(command.contains(" --time-limit 1800 "), "{command}");
        assert_eq!(limit, Some(LONGEST_BACKGROUND_LIMIT_MS));

        let (command, limit) =
            changed(json!({ "command": "go test", "run_in_background": true, "timeout": 90_500 }));
        assert!(command.contains(" --time-limit 91 "), "{command}");
        assert_eq!(limit, Some(LONGEST_BACKGROUND_LIMIT_MS));

        for untouched in [
            json!({ "command": "go test", "timeout": 90_000 }),
            json!({ "command": "go test", "run_in_background": true, "timeout": 7_200_000 }),
            json!({ "command": "go test", "run_in_background": true, "timeout": "soon" }),
        ] {
            let given = untouched["timeout"].as_u64();
            let (command, limit) = changed(untouched);
            assert!(!command.contains("--time-limit"), "{command}");
            assert_eq!(limit, given);
        }
    }

    #[test]
    fn tells_the_agent_when_the_line_is_long() {
        let labels = ["go test".to_owned()];
        assert_eq!(long_line(&[], &labels), None);
        assert_eq!(long_line(&[waiting(1, "tsc", Some(5_000))], &labels), None);
        let slow = long_line(&[waiting(1, "tsc", Some(LONG_LINE_MS))], &labels).unwrap();
        assert!(slow.contains("1 heavy job(s)"), "{slow}");
        assert!(slow.contains("roughly 10m 0s"), "{slow}");
        assert!(!slow.contains("already waiting"), "{slow}");
        let jobs = [
            waiting(1, "tsc", None),
            waiting(2, "go test", None),
            waiting(3, "go test", None),
        ];
        let many = long_line(&jobs, &labels).unwrap();
        assert!(!many.contains("roughly"), "{many}");
        assert!(
            many.contains("#2 go test in app, #3 go test in app"),
            "{many}"
        );
    }

    #[test]
    fn answers_claude_without_approving_for_the_user() {
        let input = json!({
            "tool_name": "Bash",
            "cwd": "/work/app",
            "tool_input": { "command": "cd a && go test", "timeout": 5, "description": "x" },
        });
        assert_eq!(
            ask(Tool::Claude, &input).unwrap(),
            json!({ "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "updatedInput": {
                    "command": format!("cd a && {RUN}go test"),
                    "timeout": 5,
                    "description": "x",
                },
            }})
        );
    }

    #[test]
    fn answers_codex_and_antigravity_in_their_own_format() {
        let codex = json!({
            "tool_name": "Bash", "cwd": "/work/app", "tool_input": { "command": "go test" },
        });
        let answer = ask(Tool::Codex, &codex).unwrap();
        assert_eq!(answer["hookSpecificOutput"]["permissionDecision"], "allow");
        let antigravity = json!({
            "cwd": "/work/app",
            "toolCall": { "name": "run_command", "args": { "CommandLine": "go test", "WaitMsBeforeAsync": 1 } },
        });
        assert_eq!(
            ask(Tool::Antigravity, &antigravity).unwrap(),
            json!({ "overwrite": { "CommandLine": format!("{RUN}go test") } })
        );
    }

    #[test]
    fn stays_silent_when_there_is_nothing_to_do() {
        let bash = |command: &str, folder: &str| json!({ "tool_name": "Bash", "cwd": folder, "tool_input": { "command": command } });
        assert_eq!(ask(Tool::Claude, &bash("git status", "/work/app")), None);
        assert_eq!(ask(Tool::Claude, &bash("go test", "/work/live/api")), None);
        assert_eq!(ask(Tool::Claude, &json!({ "tool_name": "Read" })), None);
        assert_eq!(ask(Tool::Claude, &json!([])), None);
        let daemon = json!({
            "cwd": "/work/app",
            "toolCall": { "name": "run_command", "args": { "CommandLine": "go test", "IsDaemon": true } },
        });
        assert_eq!(ask(Tool::Antigravity, &daemon), None);
    }

    #[test]
    fn quotes_for_the_shell() {
        assert_eq!(quote("/a/b-c"), "/a/b-c");
        assert_eq!(quote("it's $x"), r"'it'\''s $x'");
    }
}
