<p align="center">
  <img src="Assets/Brand/previews/Light.png" width="128" height="128" alt="Oriv Layer icon">
</p>

<h1 align="center">Oriv Layer</h1>

<p align="center">
  An open-source, Rust-powered development resource manager and fleet runtime for macOS and Linux — shared by developers and coding agents.<br>
  Part of the <a href="https://oriv.dev">Oriv</a> app family alongside <a href="https://github.com/orivdev/browser">Oriv Browser</a> and <a href="https://github.com/orivdev/pulse">Oriv Pulse</a>.
</p>

Modern development rarely happens in one terminal anymore. You have multiple projects, parallel Git worktrees, heavy databases, iOS Simulators, Android Emulators, and coding agents (**Codex**, **Claude Code**, **T3 Code**) competing for RAM, CPU, ports, and devices across your Macs and Linux machines.

**Oriv Layer** sits underneath your terminals and coding agents as one ultra-light Rust daemon (`oriv-layerd`) and single CLI/MCP binary (`oriv-layer`) that uses every connected resource as efficiently as possible **without manual intervention**:

- **Zero-intervention resource efficiency:** Automatically discovers connected container engines, simulators, emulators, and real-time host headroom (RAM, swap, disk, battery); queues overlapping heavy builds; parks idle stacks; and reconciles leaked resources automatically.
- **Safe reuse without collisions:** Reuses warm compatible containers, databases, and simulators when safe — and enforces strict isolation (`exclusive-cluster` databases, disposable test devices, never disturbing personal devices or active T3 Code sessions) when correctness demands it.
- **Built for coding agents from day one:** Exposes one clean entry point (`oriv-layer run <job>` + `oriv-layer mcp` + pre-tool hooks) so Codex, Claude Code, T3 Code, and human terminals share one source of truth instead of spawning duplicate containers, conflicting ports, or leaked simulators.
- **Mac + Linux native, single Rust codebase:** Designed for **< 30 MiB idle RSS** and **< 50 ms** local lease latency across Apple Silicon Macs and Linux servers.
- **Pluggable container runtime:** Coordinates existing engines (**Docker**, **OrbStack**, **Colima/Lima**, **Kiri**, **Podman**) immediately — with an independent Phase 0 benchmark deciding whether Oriv Layer adopts an open-source runtime or ships its own thin Swift macOS `Virtualization.framework` helper later.

## Status

**Phase 0 — Rust workspace scaffolded; lease safety harness and container-engine benchmarks underway.**

## Quick check (local development)

Requires Rust (`1.88+`, edition `2024`).

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p oriv-cli -- --help
```

## Goals

1. **Prevent overlapping heavy builds** across concurrent terminals and coding agents (`heavy_build_slots`).
2. **Safely reuse eligible containers, databases, and devices** with explicit isolation guarantees and zero manual babysitting.
3. **Coordinate existing simulators/emulators** without duplicating devices or disturbing active interactive sessions.
4. **Unify agent and human workflows** via `oriv-layer run`, `oriv-layer explain`, `oriv-layer doctor`, and `oriv-layer mcp`.
5. **Scale cleanly from one Mac to a personal Mac + Linux dev fleet** with strict policy boundaries and zero production exposure.
6. **Free and open source ([MIT](LICENSE))** for personal and commercial use.

## Non-goals (for now)

Windows hosts, Intel Macs, Kubernetes-first cluster orchestration, bidirectional remote filesystem sync, unrestricted remote shell execution, and reimplementing a Linux OCI runtime from scratch.

## Docs

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — Rust workspace, autonomous resource engine, lease state machine, `.oriv-layer.yml`, MCP & fleet security
- [docs/PLAN.md](docs/PLAN.md) — Phase 0 go/no-go experiments and phased solo-developer roadmap
- [docs/RESEARCH.md](docs/RESEARCH.md) — measurements, 2026 runtime/agent landscape, and sources
- [docs/MAINTENANCE.md](docs/MAINTENANCE.md) — long-term maintenance, security boundaries, and metrics
- [Assets/Brand/README.md](Assets/Brand/README.md) — icon, menu-bar template, and brand guidelines
