# Implementation plan

Product: **Oriv Layer**. CLI/MCP binary: `oriv-layer`. Daemon: `oriv-layerd`.
Targets: **macOS (Apple Silicon, macOS 15+)** and **Linux (arm64 / x86_64)**.
Language: **Rust** (single cross-platform workspace; optional Swift helpers/UI on macOS only where Apple SDKs require it).

Estimates assume one developer, part-time, with AI assistance, and stop gates between phases so every phase stands on its own.

| Phase | Outcome | Estimate |
|---|---|---|
| 0. Feasibility & benchmarks | Prove lease safety under crashes/sleep and benchmark open-source container engines | 2–3 weeks |
| 1. Local Rust broker | Daily-drivable `oriv-layerd` + `oriv-layer`: Docker discovery, `heavy_build_slots`, auto-hygiene | 4–6 weeks |
| 2. Isolation & agent integration | DB isolation tiers, `oriv-layer mcp`, Codex/Claude hooks, T3 commands, T3-safe simulator recommendations | 4–6 weeks |
| 3. Fleet visibility | Read-only fleet inventory across Macs & Linux nodes + `oriv-layer explain <job>` | 3–4 weeks |
| 4. Hardened remote execution | One approved remote-snapshot job workflow to dev-only workers with strict policy & zero secret leaks | 4–8 weeks |
| 5. Evidence-driven extras | Optional SwiftUI menu-bar app (`OrivKit`), advanced scheduling, and custom Swift `oriv-vz-helper` *only* if Phase 0 benchmarks justify it | As needed |

**Milestone check:** Stopping after **Phase 2** already delivers a complete, daily-drivable autonomous development helper (preventing overlapping heavy builds, safely reusing containers/DBs, coordinating simulators without disturbing T3 Code, and giving Codex, Claude Code, T3 Code, and terminals one entry point).

---

## Phase 0 — Feasibility & concrete go/no-go gates (2–3 weeks)

Before writing broad features, prove every hard systems boundary with reproducible tests.

### Track 0A — Broker, lease, and isolation proof

| Experiment | Pass condition | Failure decision |
|---|---|---|
| Local broker races | 100 concurrent requests for one exclusive resource, **0 double grants** | Fix before adding providers |
| Crash recovery | 100 randomized client/daemon kills, **0 unsafe reassignments** | Do not enable fleet execution |
| Sleep & partition | Repeated laptop sleep and network loss, **0 active workloads stolen** | Keep remote execution disabled |
| Simulator sharing | Two competing interactive sessions, **0 unintended session interference** | Keep device layer recommendation-only |
| Database isolation | Parallel worktrees running migrations and role changes without cross-contamination | Default privileged suites to `exclusive-cluster` |
| Agent compliance | 30 representative Codex, Claude Code, and T3 jobs, **≥ 95% automatic participation** | Strengthen hooks/wrappers before expanding |
| Remote snapshots | Dirty worktree reproduced accurately, **0 secret canaries transferred**, **0 unintended mounts** | Local-only execution |
| Remote benefit | **≥ 20% median end-to-end speedup** on heavy jobs including transfer & setup | Keep placement manual |
| Broker overhead | Idle CPU **< 0.2%** of one core, daemon RSS **< 30 MiB**, local lease p95 **< 50 ms** | Simplify before adding features |
| Production isolation | Adversarial job declarations cannot reach production sockets, credentials, or hosts | Block fleet release |

### Track 0B — Independent container-engine benchmark (`docs/spikes/0001-runtime-benchmark.md`)

Benchmark **Kiri**, **Colima/Lima** (including adaptive ballooning work), and **OrbStack** (plus Docker Desktop baseline) on representative **PostGIS/GIS**, **Node/web**, and **mixed-arch (`amd64` + `arm64`)** stacks:

- Measure usable host memory recovery (not just process `phys_footprint`), host compressor/swap pressure, guest PSI, cold start vs. wake latency, and a **24-hour mixed-workload soak** with zero governor-induced OOM kills.
- Retain the target of **≥ 70% memory recovery within 60 seconds** under controlled pressure.
- **ADR-0001 decision gate:** If an existing open-source runtime passes, adopt it as a pluggable provider under Oriv Layer. Only fund a separate Swift `oriv-vz-helper` if existing open-source runtimes fail a documented requirement and a prototype beats them cleanly.

---

## Phase 1 — Local Rust broker & zero-intervention hygiene (4–6 weeks)

| Milestone | Scope | Done when |
|---|---|---|
| M1 Durable leases | SQLite-backed `oriv-leases` with generation fencing, TTL → `SUSPECT`, and live process/container reconciliation | Passes 100-race and 100-kill harnesses |
| M2 Inventory & headroom | Read-only discovery of Docker/OrbStack/Colima/Kiri/Podman, simulators/emulators, ports, RAM/swap/disk/battery | `oriv-layer status` answers in < 50 ms |
| M3 Job supervision | `.oriv-layer.yml` loader + `oriv-layer run <job>` with automatic `heavy_build_slots` queuing and heartbeat renewal | Two parallel heavy builds serialize cleanly without manual locks or OOMs |
| M4 Autonomous hygiene | `oriv-layer doctor` + background reconciler parking idle broker stacks and flagging leaked simulators/orphan test containers | Zero orphan test containers or leaked CI simulators after 1 week of daily use |

Exit: daily-drive `oriv-layer` locally across active Mac projects for 2 weeks.

---

## Phase 2 — Isolation, simulators & agent integration (4–6 weeks)

| Milestone | Scope |
|---|---|
| M5 DB isolation tiers | Automatic allocation for `shared-cluster`, `disposable-db`, `exclusive-cluster`, and `project-volume` with loopback ports and verified volume ownership |
| M6 Device coordination | `personal` / `project-persistent` / `disposable-testing` registry; T3-safe simulator recommendations (never closing or stealing external sessions) |
| M7 MCP server | `oriv-layer mcp` stdio mode exposing `list_resources`, `plan_job`, `run_approved_job`, `job_status`, `cancel_owned_job` |
| M8 Agent hooks & scripts | Turnkey setups for Codex hooks, Claude Code `PreToolUse` hooks, and T3 Code project commands |

---

## Phase 3 — Read-only fleet visibility & manual placement (3–4 weeks)

- Pair Macs and Linux dev machines over Tailscale / mTLS with explicit host-local policy.
- `oriv-layer fleet status` shows live capacity, warm stacks, and battery/AC status across every linked dev node.
- `oriv-layer explain <job>` evaluates constraints and ranks nodes transparently (locality, warm resources, queue wait, architecture, AC power, memory/disk pressure).

---

## Phase 4 — Hardened remote-snapshot execution (4–8 weeks)

- Immutable content-hashed source bundles (base commit + tracked diffs; strict deny-list for `.env`, SSH keys, signing identities, and cloud creds).
- Dedicated dev-only worker nodes (never production hosts) running under unprivileged accounts with Linux rootless Docker + `systemd-run --user` cgroup v2 quotas.
- Automatic log streaming, approved artifact retrieval, and clean workspace teardown.

---

## Phase 5 — Evidence-driven UI & optional runtime ownership

- Native SwiftUI + `OrivKit` menu-bar app (`Oriv Layer.app`) showing fleet nodes, active leases, per-project memory, and 1-click sleep/wake.
- Homebrew cask + Developer ID signing/notarization + Sparkle updates via `oriv.dev`.
- Optional Swift `oriv-vz-helper` process over Unix socket **only if** Phase 0 benchmarks prove existing open-source runtimes fall short.

---

## Key risks & mitigations

| Risk | Mitigation |
|---|---|
| Trying to build a hypervisor and fleet broker simultaneously | Pluggable providers; benchmark Kiri & Colima/Lima first; stop-gate after Phase 2 |
| Agents bypassing the broker | Make `oriv-layer run` the easiest path + Codex/Claude hooks + T3 scripts + narrow MCP |
| Shared DB corruption across worktrees | Explicit isolation tiers; default role-mutating suites to `exclusive-cluster` |
| Stolen active workloads on laptop sleep/VPN drop | Durable node-local leases; TTL expiry marks `SUSPECT`, never auto-grants |
| Untrusted repo touching production hosts | Strict host-local policy; exclude production hosts; no raw remote `exec` |
