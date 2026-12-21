# Architecture

**Oriv Layer** is an open-source, Rust-powered development resource manager and fleet runtime for macOS and Linux, built to act as an autonomous software development helper for both humans and coding agents (**Codex**, **Claude Code**, **T3 Code**, and terminal workflows).

## 1. Core design philosophy: autonomous efficiency with hard safety boundaries

A great development helper should make the connected hardware feel effortless **without asking the developer to babysit containers, ports, simulators, or cleanup scripts**:

1. **Zero-intervention defaults:** Auto-discover connected container engines, Xcode/iOS Simulators, Android Emulators, and live host pressure (CPU, RAM, swap, disk, AC vs. battery) before scheduling work.
2. **Reuse when safe, isolate when required:** Replace naïve "share everything" with explicit isolation tiers — reuse compatible warm resources automatically, serialize heavy workloads, and spin up isolated clusters/devices whenever correctness demands it.
3. **Self-healing hygiene:** Reconcile crashed clients, sleep/disconnect events, orphan test containers, and leaked CI simulators automatically — while never destroying personal state, active interactive sessions, or rollback images.
4. **Explainable decisions:** Every automatic placement or wait decision is inspectable via `oriv-layer explain <job>` and structured logs.
5. **Repo declares requirements; host policy grants authority:** A repository's `.oriv-layer.yml` describes *what* a job needs; trusted host-local policy outside the repo controls *what is permitted*.

---

## 2. System overview

```text
   Codex       Claude Code       T3 Code       Terminal
     └───────────────┬──────────────┴─────────────┘
                     │
             oriv-layer (CLI / MCP stdio)
                     │
            Private local Unix socket
                     │
               oriv-layerd (Rust)
       ┌─────────────┼───────────────┐
     Policy     SQLite Leases   Job Supervisor
       └─────────────┼───────────────┘
          Autonomous Scheduler + Reconciler
                     │
       ┌─────────────┼──────────────────┐
    Containers     Devices         Native Jobs
       │              │                  │
 Docker / Colima   T3 handoff       systemd cgroup v2
 OrbStack / Kiri   simctl / adb     macOS process control
 Podman            inventory

           Optional authorized remote jobs (Phase 4)
                     │
         Dedicated dev-only worker (same Rust daemon)
```

Keep **one daemon (`oriv-layerd`) per machine** and **one CLI binary (`oriv-layer`)** that also serves `oriv-layer mcp` over stdio — avoiding redundant always-on sidecar processes.

---

## 3. Rust workspace layout

| Crate | Responsibility |
|---|---|
| `crates/oriv-core` | Resource types, capabilities, isolation tiers, host telemetry models, errors, and identifiers |
| `crates/oriv-leases` | Node-local durable lease store, generation fencing, TTL suspect transitions, and reconciliation |
| `crates/oriv-config` *(Phase 1)* | Versioned `.oriv-layer.yml` parsing, defaults, and strict validation |
| `crates/oriv-policy` *(Phase 1)* | Trusted host-local permissions, resource quotas, battery rules, and production exclusions |
| `crates/oriv-inventory` *(Phase 1)* | Read-only discovery of container engines, simulators/emulators, ports, and host headroom |
| `crates/oriv-jobs` *(Phase 1)* | Job supervision, automatic heartbeat renewal, graceful cancellation, and post-exit cleanup |
| `crates/oriv-providers` *(Phase 1–2)* | Pluggable adapters (`ResourceProvider`, `JobExecutor`, `VmController`) for Docker/OrbStack/Colima/Kiri/Podman, simulators, and native jobs |
| `crates/oriv-placement` *(Phase 3)* | Deterministic constraint filtering and explainable scoring across local & fleet nodes |
| `crates/oriv-fleet` *(Phase 3–4)* | Authenticated read-only fleet inventory and immutable remote-snapshot execution |
| `crates/oriv-layerd` | Node-local daemon exposing versioned JSON-RPC over a private Unix socket (`0600`) |
| `crates/oriv-cli` | `oriv-layer` binary (`status`, `doctor`, `run`, `explain`, `mcp`) |

Separate traits (`ResourceProvider`, `LeaseStore`, `JobExecutor`, `VmController`) keep container engines, database templates, device pools, native builds, and optional VMs cleanly decoupled.

---

## 4. Zero-duplication resource management & isolation

### 4.1 Durable lease state machine (node-local authority)

Each node is authoritative for its own resources using durable SQLite transactions, monotonic generation numbers, and owner identities (no fragile distributed consensus).

```text
AVAILABLE ──▶ RESERVED ──▶ ACTIVE ──▶ RELEASING ──▶ AVAILABLE
                             │
                             ▼ (TTL expired / disconnect)
                          SUSPECT
                             │
                       RECONCILIATION
                        /          \
                    ACTIVE      QUARANTINED (or AVAILABLE once verified dead)
```

**Critical invariant:** **TTL expiry never frees or reassigns a resource.** Laptop sleep, VPN drops, or client crashes transition a lease to `SUSPECT`. Only after verifying the real underlying process, container label, or simulator session has terminated can the reconciler mark the resource `AVAILABLE`; uncertain states move to `QUARANTINED` for inspection.

### 4.2 Simulators and emulators (iOS / Android)

A booted simulator is a candidate for reuse, **not** proof of availability — it may hold login sessions, Keychain items, local databases, or an active interactive session. Every device belongs to one of three ownership classes:

| Class | Automatic behavior |
|---|---|
| `personal` | Never automatically erased, reset, or terminated |
| `project-persistent` | Reusable within the same trusted project |
| `disposable-testing` | Exclusive lease with verified clean state before grant and automatic park/cleanup after idle |

**Cooperative boundary with T3 Code & interactive tools:**
- Oriv Layer inventories devices and **recommends** an eligible existing simulator/emulator (preventing leaked duplicate CI simulators).
- Interactive tools such as T3 Code's Device panel (`device_open`) retain direct session ownership; Oriv Layer never independently closes or resets an unknown or externally owned session.

### 4.3 Databases and containers (PostgreSQL / PostGIS / stacks)

Some integration suites mutate cluster-wide PostgreSQL roles or extensions, so naïve cluster sharing across parallel worktrees causes subtle corruption. Jobs declare explicit database isolation:

| Isolation tier | Allocation strategy |
|---|---|
| `shared-cluster` | Shared compatible engine/cluster, isolated database and scoped role per job/worktree |
| `disposable-db` | Dedicated ephemeral database for migration and schema tests |
| `exclusive-cluster` | Dedicated disposable container/cluster for privileged or role-mutating integration suites |
| `project-volume` | Explicit project-owned persistent volume for interactive local development |

All broker-managed stacks use unique Compose project identifiers, dynamically allocated loopback ports (`127.0.0.1`), and explicit volume-ownership checks.

### 4.4 Autonomous scheduling & headroom protection

Without developer intervention, `oriv-layerd` continuously tracks:
- Available RAM, swap pressure, disk free %, CPU load, and AC vs. battery power.
- Active `heavy_build_slots` (default: 1 heavy build per 16 GB node) so parallel agents queue cleanly instead of thrashing or triggering OOM kills.
- Idle duration on broker-started dev stacks and disposable simulators, automatically parking idle workloads when memory or battery pressure rises.

---

## 5. Project configuration (`.oriv-layer.yml`)

A repository declares *requirements* (never permissions or host credentials):

```yaml
version: 1
project: geospatial-api

jobs:
  integration:
    platform: linux/amd64
    execution: snapshot
    command: ["make", "ci-integration"]
    resources:
      cpu: 4
      memory: 6GiB
      heavy_build_slots: 1
      database:
        engine: postgis
        isolation: exclusive-cluster
        lifetime: disposable

  web-dev:
    execution: local
    command: ["npm", "start"]
    resources:
      database:
        engine: postgis
        isolation: project-volume

  ios-tests:
    platform: darwin/arm64
    execution: local
    command: ["xcodebuild", "test", "-scheme", "App"]
    resources:
      heavy_build_slots: 1
      device:
        platform: ios
        ownership: disposable-testing
        reuse_booted: true
```

---

## 6. Agent integration (Codex, Claude Code, T3 Code)

Optional prompts alone do not guarantee compliance. Oriv Layer layers four mechanisms so the easiest path is always the brokered path:

1. **Single ergonomic entry point:** `oriv-layer run <job>` acquires leases, supervises the child process, renews heartbeats, streams logs, and guarantees cleanup — agents rarely touch raw leases directly.
2. **Narrow MCP tools (`oriv-layer mcp`):**
   - `list_resources` — inspect live headroom, warm services, and eligible devices.
   - `plan_job` — deterministic placement & reuse explanation without mutating state.
   - `run_approved_job` — run a declared, policy-approved job with automatic leasing.
   - `job_status` / `cancel_owned_job` — observe or stop jobs started by this caller.
   - *Never exposed:* arbitrary `exec(host, cmd)`, arbitrary host mounts, secret reads, or unrestricted tunnels.
3. **Pre-tool hooks & project scripts:** First-class templates for Codex hooks, Claude Code `PreToolUse` hooks, and T3 Code 1-click project scripts.
4. **OS enforcement:** In strict setups, agents run under dedicated accounts without direct access to privileged or production Docker sockets.

---

## 7. Platform virtualization strategy (macOS & Linux)

### Linux (100% pure Rust orchestration over native primitives)
- Do **not** reimplement containerd/OCI.
- Manage **rootless Docker** (primary) and **Podman** (tested compatibility target), plus **`systemd-run --user`** scopes and cgroup v2 controls (verifying controller delegation before granting memory/CPU quotas).

### macOS (evidence-driven runtime ownership)
- **Phase 0 benchmark first:** Evaluate existing open-source runtimes (**Kiri**, **Colima/Lima**) and OrbStack against real PostGIS, Node, and mixed-arch workloads.
- **If an open-source runtime passes** the memory-reclamation and 24-hour soak bar, adopt it as a pluggable `VmController` / `ResourceProvider` backend.
- **If custom `Virtualization.framework` ownership is justified by benchmarks:** Isolate it in a **separate tiny Swift helper executable (`oriv-vz-helper`)** communicating with Rust `oriv-layerd` over a private Unix socket (`create`, `start`, `stop`, `status`, `setMemoryTarget`, `events`). Never embed `Virtualization.framework` inside Rust via in-process C-ABI FFI (avoids serial GCD queue deadlocks, Objective-C exception UB, and broker crashes).

---

## 8. Remote execution & fleet security

### Three explicit execution modes (no fragile bidirectional file sync)

| Mode | Source handling | Best for |
|---|---|---|
| `local` | Existing local worktree | Interactive dev, hot reload, local simulators |
| `snapshot` | Immutable, content-hashed bundle of base commit + tracked diffs (strictly excluding `.env`, keys, ignored secrets) | Remote builds, heavy integration tests, benchmarks |
| `workspace` | Persistent remote checkout on the target node | Long-running remote development |

### Hard security boundaries
- **Production hosts are excluded** from automated dev execution — never pair a machine hosting live production containers as an automatic remote dev worker.
- **Transport + authorization:** Tailscale / mTLS authenticates nodes; host-local policy (`~/.config/oriv-layer/policy.toml`) authorizes jobs, quotas, and allowed repositories.
- **Placement scoring (`oriv-placement`):** Hard constraints first (platform, arch, policy, production exclusion), then deterministic ranking across locality, warm compatible resources, queue wait, AC power (avoiding laptops on battery), memory pressure, disk availability, and transfer cost.
