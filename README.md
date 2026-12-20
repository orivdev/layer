<p align="center">
  <img src="Assets/Brand/previews/Light.png" width="128" height="128" alt="Oriv Layer icon">
</p>

<h1 align="center">Oriv Layer</h1>

<p align="center">
  An open-source, Mac-native container and Linux VM runtime for Apple Silicon.<br>
  Part of the <a href="https://oriv.dev">Oriv</a> app family alongside <a href="https://github.com/orivdev/browser">Oriv Browser</a> and <a href="https://github.com/orivdev/pulse">Oriv Pulse</a>.
</p>

Oriv Layer combines **Colima's openness** (free for any use, CLI-first, profiles, built on Apple Virtualization / Lima) with **OrbStack-style behaviour** (unused memory returns to macOS, native SwiftUI menu-bar app, `*.layer.local` domains, fast resume) and adds **project-aware profiles**.

> Unused container memory should return to macOS when your stacks don't need it.

## Status

**Phase 0 — feasibility spike (not started).** Nothing to install yet.

## Why

Measured on Apple Silicon (Docker Desktop 4.73, 2026-12-01):

- Docker Desktop: 12 processes, **3.5 GB** in Activity Monitor, 5–8 % idle CPU,
  while the containers themselves used **~160 MB**.
- The Linux VM held its 3.07 GB peak even after Linux had 7.2 GB of its 8 GB free —
  freed guest memory is never returned to macOS.
- Colima has the same limitation; OrbStack solves it but is closed-source and paid
  for commercial use.

See [docs/RESEARCH.md](docs/RESEARCH.md) for the full measurements and landscape comparison.

## Goals

1. Drop-in `docker` / `docker compose` on macOS (Apple Silicon, macOS 15+).
2. **Dynamic memory**: unused guest memory returns to macOS within ~1 minute.
3. **Auto-sleep**: idle VMs are saved and stopped; resume in ~1–2 s on next use.
4. Fast `amd64` emulation via Rosetta; fast file sharing via VirtioFS.
5. Project-aware profiles: a repo declares its VM size in `.oriv-layer.yml`; heavy stacks get their own isolated VM.
6. Native SwiftUI menu-bar app (`Oriv Layer.app`) and `*.layer.local` domains with local HTTPS.
7. Free and open source ([MIT](LICENSE)) for any use.

## Non-goals (for now)

Intel Macs, Windows/Linux hosts, Kubernetes-first workflows, macOS guest VMs,
and reimplementing a hypervisor.

## Docs

- [docs/PLAN.md](docs/PLAN.md) — implementation plan, architecture, and roadmap
- [docs/RESEARCH.md](docs/RESEARCH.md) — measurements, comparisons, and sources
- [docs/MAINTENANCE.md](docs/MAINTENANCE.md) — long-term maintenance, costs, and metrics
- [Assets/Brand/README.md](Assets/Brand/README.md) — icon, menu-bar template, and brand guidelines
