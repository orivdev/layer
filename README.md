<p align="center">
  <img src="Assets/Brand/previews/Light.png" width="128" height="128" alt="Oriv Layer icon">
</p>

<h1 align="center">Oriv Layer</h1>

<p align="center">
  Run several coding agents on one machine without overloading it.<br>
  Part of the <a href="https://oriv.dev">Oriv</a> app family alongside <a href="https://github.com/orivdev/browser">Oriv Browser</a> and <a href="https://github.com/orivdev/pulse">Oriv Pulse</a>.
</p>

Two agents start a big build at the same moment, and everything slows down, including whatever else the machine is serving. Oriv Layer puts heavy jobs in a line. Prefix a command and it runs when it is its turn:

```sh
oriv-layer run -- cargo test --workspace
```

Or [add a hook](docs/HOOKS.md) and Claude Code, Codex and Antigravity do this by themselves.

- **Fair:** jobs start in the order they arrived, across terminals, projects and agents. Jobs that have lately finished within 2 minutes every time go first. Once they have taken 10 minutes from a longer job, it goes next.
- **Crash-safe:** if a job or its agent is killed, its place frees up by itself. If only the wrapper dies, the job keeps its place until it really ends.
- **Transparent:** output and exit codes pass through, and waiting jobs say what they are waiting for every 20 seconds.
- **No background service.** It is one program and a folder, `~/.oriv-layer`.

## Status

**Early alpha.** Everything below works and is tested on macOS. Linux is only compile-checked. There are no releases yet, so build it from source with Rust 1.89 or newer:

```sh
cargo build --release    # target/release/oriv-layer
cargo test --workspace
```

## Commands

| Command | What it does |
|---|---|
| `oriv-layer run -- <command>` | Wait for a turn, then run the command |
| `oriv-layer run --observe -- <command>` | Never wait, but record whether it would have |
| `oriv-layer run --max-wait 60 -- <command>` | Give up after 60 seconds with exit code 75, without running it |
| `oriv-layer run --time-limit 600 -- <command>` | Stop the command after it has run for 10 minutes, with exit code 124. Waiting does not count |
| `oriv-layer status` | This machine's memory and usable cores, the jobs in line, and heavy work running outside it |
| `oriv-layer report` | How often jobs waited or ran short of cores, and for how long |
| `oriv-layer hook <tool>` | Used by coding agents, see [docs/HOOKS.md](docs/HOOKS.md) |

One heavy job runs at a time. Machines with 32 GB of memory and 10 cores run two while on mains power, if memory allows. To choose the number yourself, write `{"slots": 2}` to `~/.oriv-layer/config.json`.

Only the program's name is saved, never its arguments, because they can hold secrets. Use `--label` for a clearer name.

## Limits

- It only controls commands started through `oriv-layer run` or a hook.
- It decides when a job starts. It does not cap the memory a running job uses.
- One queue covers one user on one machine.

## Docs

- [docs/HOOKS.md](docs/HOOKS.md) - set up Claude Code, Codex and Antigravity
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) - how the queue works and why
- [docs/PLAN.md](docs/PLAN.md) - what comes next, and what was dropped
- [docs/RESEARCH.md](docs/RESEARCH.md) - measurements and sources
- [docs/MAINTENANCE.md](docs/MAINTENANCE.md) - upkeep
- [Assets/Brand/README.md](Assets/Brand/README.md) - icon and brand guidelines

Free and open source under the [MIT license](LICENSE).
