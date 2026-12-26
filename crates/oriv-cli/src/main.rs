//! The `oriv-layer` command.

mod hook;
mod run;
mod view;

use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use oriv_core::Host;
use oriv_queue::Queue;
use serde::Deserialize;

const HELP: &str = "\
oriv-layer - run heavy jobs in turn, so coding agents don't overload one machine

USAGE:
  oriv-layer run [OPTIONS] -- <command> [args...]
  oriv-layer status [--json]    Show this machine and the jobs in the queue
  oriv-layer report [--json]    Show how often jobs waited
  oriv-layer hook <claude|codex|antigravity>
                                Queue an agent's heavy commands (see docs/HOOKS.md)
  oriv-layer --version

OPTIONS FOR run:
  --label <text>      Name shown to others (default: the program's name)
  --max-wait <secs>   Give up with exit code 75 if it is not our turn by then
  --time-limit <secs> Stop the command after it has run this long, with exit code
                      124; waiting does not count
  --observe           Never wait; only record whether the job would have waited
  --fail-open         If the queue itself fails, run the command anyway

The queue lives in ~/.oriv-layer. Settings go in ~/.oriv-layer/config.json:
  {\"slots\": 2, \"observe\": false, \"skip_folders\": [\"/path/to/project\"],
   \"offer\": {\"to\": \"/path/to/program\", \"labels\": [\"check.sh\"]}}";

/// Bad usage, as in `sysexits.h`.
const EXIT_USAGE: u8 = 64;
/// `oriv-layer` itself failed, so the command was not run.
const EXIT_INTERNAL: u8 = 70;

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    /// How many heavy jobs may run at once.
    slots: Option<usize>,
    /// Make every job behave as if it had `--observe`.
    observe: bool,
    /// The hook leaves commands in these folders alone.
    skip_folders: Vec<PathBuf>,
    offer: Option<Offer>,
}

/// Jobs to offer to another program, such as one that runs them on a second
/// machine, before they line up here.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
    to: PathBuf,
    labels: Vec<String>,
}

impl Config {
    fn load(queue: &Queue) -> io::Result<Self> {
        let path = queue.dir().join("config.json");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err),
        };
        let config: Self = serde_json::from_str(&text)
            .map_err(|err| io::Error::other(format!("{}: {err}", path.display())))?;
        if config.slots == Some(0) {
            return Err(io::Error::other(format!(
                "{}: slots must be at least 1",
                path.display()
            )));
        }
        Ok(config)
    }

    fn slots(&self, host: &Host) -> usize {
        self.slots.unwrap_or_else(|| host.default_slots())
    }
}

fn open_queue() -> io::Result<Queue> {
    let dir = env::var_os("ORIV_LAYER_HOME")
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join(".oriv-layer")))
        .ok_or_else(|| io::Error::other("no home directory"))?;
    Queue::open(&dir).map_err(|err| io::Error::other(format!("{}: {err}", dir.display())))
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let first = args.first().and_then(|arg| arg.to_str());
    let as_json = args.get(1).is_some_and(|arg| arg == "--json");
    let known = args.len() == 1 || (args.len() == 2 && as_json);
    let outcome = match first {
        None | Some("--help" | "-h" | "help") => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Some("--version" | "-V") => {
            println!("oriv-layer {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("run") => match run::Options::parse(&args[1..]) {
            Ok(options) => run::run(&options),
            Err(message) => return usage(&message),
        },
        Some("hook") if args.len() == 2 => match hook::Tool::parse(&args[1]) {
            Some(tool) => {
                hook::run(tool);
                return ExitCode::SUCCESS;
            }
            None => return usage("hook needs claude, codex or antigravity"),
        },
        Some("status") if known => view::status(as_json).map(|()| 0),
        Some("report") if known => view::report(as_json).map(|()| 0),
        _ => return usage("unknown command"),
    };
    match outcome {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            eprintln!("oriv-layer: {err}");
            ExitCode::from(EXIT_INTERNAL)
        }
    }
}

fn usage(message: &str) -> ExitCode {
    eprintln!("oriv-layer: {message} (see `oriv-layer --help`)");
    ExitCode::from(EXIT_USAGE)
}
