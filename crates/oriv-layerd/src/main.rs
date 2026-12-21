use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use oriv_core::ResourceKind;
use oriv_leases::LeaseManager;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Deserialize)]
struct RpcRequest {
    id: serde_json::Value,
    method: String,
    #[serde(default)]
    params: serde_json::Value,
}

#[derive(Debug, Serialize)]
struct RpcResponse {
    id: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn default_socket_path() -> PathBuf {
    let base = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".oriv-layer")))
        .unwrap_or_else(env::temp_dir);
    base.join("oriv-layerd.sock")
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn handle_request(manager: &LeaseManager, req: RpcRequest) -> RpcResponse {
    match req.method.as_str() {
        "ping" => RpcResponse {
            id: req.id,
            result: Some(json!({
                "status": "ok",
                "version": env!("CARGO_PKG_VERSION"),
                "os": env::consts::OS,
                "arch": env::consts::ARCH,
            })),
            error: None,
        },
        "leases.list" => RpcResponse {
            id: req.id,
            result: Some(json!({ "leases": manager.list() })),
            error: None,
        },
        "leases.acquire" => {
            let resource_id = req.params.get("resource_id").and_then(|v| v.as_str());
            let owner = req.params.get("owner").and_then(|v| v.as_str());
            let ttl = req
                .params
                .get("ttl_secs")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(60);
            let kind: ResourceKind = req
                .params
                .get("kind")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or(ResourceKind::HeavyBuildSlot);

            match (resource_id, owner) {
                (Some(id), Some(owner)) => {
                    match manager.acquire(id, kind, owner, ttl, now_unix_secs()) {
                        Ok(record) => RpcResponse {
                            id: req.id,
                            result: Some(json!({ "lease": record })),
                            error: None,
                        },
                        Err(err) => RpcResponse {
                            id: req.id,
                            result: None,
                            error: Some(err.to_string()),
                        },
                    }
                }
                _ => RpcResponse {
                    id: req.id,
                    result: None,
                    error: Some("missing required fields: resource_id, owner".into()),
                },
            }
        }
        "leases.release" => {
            let resource_id = req.params.get("resource_id").and_then(|v| v.as_str());
            let owner = req.params.get("owner").and_then(|v| v.as_str());
            let generation = req
                .params
                .get("generation")
                .and_then(serde_json::Value::as_u64);

            match (resource_id, owner, generation) {
                (Some(id), Some(owner), Some(generation)) => {
                    match manager.release(id, owner, generation) {
                        Ok(record) => RpcResponse {
                            id: req.id,
                            result: Some(json!({ "lease": record })),
                            error: None,
                        },
                        Err(err) => RpcResponse {
                            id: req.id,
                            result: None,
                            error: Some(err.to_string()),
                        },
                    }
                }
                _ => RpcResponse {
                    id: req.id,
                    result: None,
                    error: Some("missing required fields: resource_id, owner, generation".into()),
                },
            }
        }
        other => RpcResponse {
            id: req.id,
            result: None,
            error: Some(format!("unknown method '{other}'")),
        },
    }
}

fn handle_client(manager: &LeaseManager, stream: UnixStream) -> std::io::Result<()> {
    let mut writer = stream.try_clone()?;
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<RpcRequest>(&line) {
            Ok(req) => handle_request(manager, req),
            Err(err) => RpcResponse {
                id: serde_json::Value::Null,
                result: None,
                error: Some(format!("invalid JSON-RPC request: {err}")),
            },
        };
        let encoded = serde_json::to_string(&response)?;
        writeln!(writer, "{encoded}")?;
        writer.flush()?;
    }
    Ok(())
}

fn bind_private_socket(path: &Path) -> std::io::Result<UnixListener> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if path.exists() {
        fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn main() -> ExitCode {
    let mut socket_path = default_socket_path();
    let mut once = false;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => {
                if let Some(p) = args.next() {
                    socket_path = PathBuf::from(p);
                } else {
                    eprintln!("error: --socket requires a path");
                    return ExitCode::FAILURE;
                }
            }
            "--once" => once = true,
            "--version" | "-V" => {
                println!("oriv-layerd {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" => {
                println!(
                    "oriv-layerd {}\n\nUSAGE:\n  oriv-layerd [--socket <path>] [--once]",
                    env!("CARGO_PKG_VERSION")
                );
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("error: unknown argument '{other}'");
                return ExitCode::FAILURE;
            }
        }
    }

    let listener = match bind_private_socket(&socket_path) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("error: failed to bind {}: {err}", socket_path.display());
            return ExitCode::FAILURE;
        }
    };
    eprintln!(
        "oriv-layerd {} listening on {}",
        env!("CARGO_PKG_VERSION"),
        socket_path.display()
    );

    let manager = LeaseManager::new();
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                if let Err(err) = handle_client(&manager, s) {
                    eprintln!("client error: {err}");
                }
                if once {
                    break;
                }
            }
            Err(err) => {
                eprintln!("accept error: {err}");
                return ExitCode::FAILURE;
            }
        }
    }

    let _ = fs::remove_file(&socket_path);
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpc_ping_and_lease_roundtrip() {
        let manager = LeaseManager::new();
        let ping = handle_request(
            &manager,
            RpcRequest {
                id: json!(1),
                method: "ping".into(),
                params: serde_json::Value::Null,
            },
        );
        assert!(ping.error.is_none());
        assert_eq!(ping.result.unwrap()["status"], "ok");

        let acq = handle_request(
            &manager,
            RpcRequest {
                id: json!(2),
                method: "leases.acquire".into(),
                params: json!({
                    "resource_id": "heavy-build-0",
                    "owner": "cli-test",
                    "kind": "heavy-build-slot",
                    "ttl_secs": 30
                }),
            },
        );
        assert!(acq.error.is_none());
        let generation = acq.result.unwrap()["lease"]["generation"].as_u64().unwrap();
        assert_eq!(generation, 1);

        let rel = handle_request(
            &manager,
            RpcRequest {
                id: json!(3),
                method: "leases.release".into(),
                params: json!({
                    "resource_id": "heavy-build-0",
                    "owner": "cli-test",
                    "generation": generation
                }),
            },
        );
        assert!(rel.error.is_none());
    }
}
