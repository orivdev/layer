//! `hook`: reads a command an agent is about to run and queues its heavy parts.
//!
//! Whatever goes wrong here, the agent's command must still run unchanged, so
//! every failure simply prints nothing.

use std::env;
use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::Path;

use oriv_detect::rewrite;
use serde_json::{Value, json};

use crate::{Config, open_queue};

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
    let config = Config::load(&open_queue().ok()?).ok()?;
    let program = env::current_exe().ok()?;
    respond(tool, &input, &config, program.to_str()?)
}

fn respond(tool: Tool, input: &Value, config: &Config, program: &str) -> Option<Value> {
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
    let command = rewrite(args[name].as_str()?, folder, |label| {
        format!(
            "{} run --fail-open --label {} -- ",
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
    let mut output = json!({ "hookEventName": "PreToolUse", "updatedInput": args });
    if tool == Tool::Codex {
        // Codex ignores a changed command without this. Claude Code does not
        // need it, and there it would skip the user's own approval.
        output["permissionDecision"] = "allow".into();
    }
    Some(json!({ "hookSpecificOutput": output }))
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
        respond(tool, input, &config, "/bin/oriv-layer")
    }

    #[test]
    fn answers_claude_without_approving_for_the_user() {
        let input = json!({
            "tool_name": "Bash",
            "cwd": "/work/app",
            "tool_input": { "command": "cd a && go test", "timeout": 5, "run_in_background": true },
        });
        assert_eq!(
            ask(Tool::Claude, &input).unwrap(),
            json!({ "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "updatedInput": {
                    "command": format!("cd a && {RUN}go test"),
                    "timeout": 5,
                    "run_in_background": true,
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
