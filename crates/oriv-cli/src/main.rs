use std::env;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::thread;

use oriv_core::{DatabaseIsolation, ExecutionMode, HostHeadroom, JobSpec, explain_local_placement};
use serde_json::{Value, json};

fn command_exists(name: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {name} >/dev/null 2>&1")])
        .status()
        .is_ok_and(|s| s.success())
}

fn probe_tools() -> Vec<&'static str> {
    ["docker", "orb", "colima", "kiri", "podman", "xcrun", "adb"]
        .into_iter()
        .filter(|tool| command_exists(tool))
        .collect()
}

fn default_socket_path() -> PathBuf {
    let base = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".oriv-layer")))
        .unwrap_or_else(env::temp_dir);
    base.join("oriv-layerd.sock")
}

fn sample_local_headroom() -> HostHeadroom {
    let cpus = thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    HostHeadroom {
        os: env::consts::OS.into(),
        arch: env::consts::ARCH.into(),
        logical_cpus: cpus,
        total_memory_mib: 16_384,
        available_memory_mib: 8_192,
        swap_used_mib: 0,
        disk_free_gib: 64,
        on_ac_power: true,
        hosts_production: false,
    }
}

fn local_summary_json() -> Value {
    let cpus = thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let socket = default_socket_path();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "os": env::consts::OS,
        "arch": env::consts::ARCH,
        "logical_cpus": cpus,
        "daemon_socket": socket.display().to_string(),
        "daemon_socket_present": socket.exists(),
        "detected_providers": probe_tools(),
    })
}

fn mcp_tools_catalog() -> Value {
    json!({
        "tools": [
            {
                "name": "list_resources",
                "description": "Inspect local host capabilities, detected container/device providers, and daemon status.",
                "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
            },
            {
                "name": "plan_job",
                "description": "Explain deterministic placement and resource requirements for a declared project job.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": { "type": "string" },
                        "job": { "type": "string" }
                    },
                    "required": ["project", "job"]
                }
            }
        ]
    })
}

fn handle_mcp_tool_call(req: &Value) -> Result<Value, String> {
    let tool_name = req
        .pointer("/params/name")
        .and_then(Value::as_str)
        .unwrap_or("");
    match tool_name {
        "list_resources" => Ok(json!({
            "content": [{
                "type": "text",
                "text": serde_json::to_string_pretty(&local_summary_json()).unwrap_or_default()
            }]
        })),
        "plan_job" => {
            let project = req
                .pointer("/params/arguments/project")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let job = req
                .pointer("/params/arguments/job")
                .and_then(Value::as_str)
                .unwrap_or("default");
            let spec = JobSpec {
                project: project.into(),
                name: job.into(),
                execution: ExecutionMode::Local,
                heavy_build_slots: 1,
                database_isolation: Some(DatabaseIsolation::SharedCluster),
            };
            let explanation = explain_local_placement(&sample_local_headroom(), &spec);
            Ok(json!({
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&explanation).unwrap_or_default()
                }]
            }))
        }
        other => Err(format!("unknown tool '{other}'")),
    }
}

fn handle_mcp_line(line: &str) -> Option<Value> {
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(err) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("parse error: {err}") }
            }));
        }
    };

    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let id = req.get("id").cloned()?;

    let outcome = match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "oriv-layer",
                "version": env!("CARGO_PKG_VERSION")
            }
        })),
        "tools/list" => Ok(mcp_tools_catalog()),
        "tools/call" => handle_mcp_tool_call(&req),
        other => Err(format!("method not found: '{other}'")),
    };

    match outcome {
        Ok(result) => Some(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
        Err(message) => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": message }
        })),
    }
}

fn run_mcp_stdio() -> ExitCode {
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            return ExitCode::FAILURE;
        };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(resp) = handle_mcp_line(&line)
            && (writeln!(stdout, "{resp}").is_err() || stdout.flush().is_err())
        {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

fn print_help() {
    println!(
        "oriv-layer {} — autonomous development resource manager & agent broker\n\n\
         USAGE:\n  \
           oriv-layer status              Show local host capabilities & detected providers\n  \
           oriv-layer doctor              Check daemon socket and provider readiness\n  \
           oriv-layer explain <job>       Explain placement policy for a job\n  \
           oriv-layer mcp                 Run narrow stdio MCP server for coding agents\n  \
           oriv-layer --version           Print version",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("--help" | "-h" | "help") => {
            print_help();
            ExitCode::SUCCESS
        }
        Some("--version" | "-V") => {
            println!("oriv-layer {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("status") => {
            println!(
                "{}",
                serde_json::to_string_pretty(&local_summary_json()).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        Some("doctor") => {
            let summary = local_summary_json();
            let socket_present = summary["daemon_socket_present"].as_bool().unwrap_or(false);
            println!(
                "oriv-layer doctor ({}/{})",
                env::consts::OS,
                env::consts::ARCH
            );
            println!(
                "  daemon socket: {} ({})",
                summary["daemon_socket"].as_str().unwrap_or(""),
                if socket_present {
                    "present"
                } else {
                    "not running"
                }
            );
            println!("  providers:     {}", summary["detected_providers"]);
            ExitCode::SUCCESS
        }
        Some("explain") => {
            let job_name = args.get(1).map_or("default", String::as_str);
            let spec = JobSpec {
                project: "local".into(),
                name: job_name.into(),
                execution: ExecutionMode::Local,
                heavy_build_slots: 1,
                database_isolation: Some(DatabaseIsolation::SharedCluster),
            };
            let decision = explain_local_placement(&sample_local_headroom(), &spec);
            println!(
                "{}",
                serde_json::to_string_pretty(&decision).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        Some("mcp") => run_mcp_stdio(),
        Some(other) => {
            eprintln!("error: unknown subcommand '{other}' (try `oriv-layer --help`)");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_initialize_and_tools_list() {
        let init = handle_mcp_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#)
            .expect("initialize response");
        assert_eq!(init["result"]["serverInfo"]["name"], "oriv-layer");

        let tools = handle_mcp_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#)
            .expect("tools/list response");
        let list = tools["result"]["tools"].as_array().expect("tools array");
        assert!(list.iter().any(|t| t["name"] == "list_resources"));
        assert!(list.iter().any(|t| t["name"] == "plan_job"));

        let call = handle_mcp_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_resources","arguments":{}}}"#,
        )
        .expect("list_resources response");
        assert!(call["result"]["content"][0]["text"].is_string());
    }

    #[test]
    fn mcp_notification_produces_no_response() {
        let notif = handle_mcp_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        assert!(notif.is_none());
    }
}
