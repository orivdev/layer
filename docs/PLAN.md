# Implementation plan

Product: **Oriv Layer**. CLI: `oriv-layer`. App: `Oriv Layer.app`. Target: Apple Silicon, macOS 15+.
Estimates assume one developer, part-time, with AI assistance. They are guesses
to be revised after Phase 0.

| Phase | Outcome | Estimate |
|---|---|---|
| 0. Feasibility spike | Proof (or disproof) that guest memory can be returned to macOS | 1–2 weeks |
| 1. Core runtime | Daily-drivable CLI: profiles, Docker, memory governor, auto-sleep | 6–8 weeks |
| 2. Mac experience | Menu-bar app, domains + HTTPS, Docker Desktop migration, project profiles | 6–8 weeks |
| 3. Release & hardening | Signed builds, Homebrew, updates, soak tests, docs | 4 weeks, then ongoing |

**v0.1 (personal daily driver) ≈ end of Phase 1. v0.5 (shareable) ≈ end of Phase 3.**

---

## Architecture

```
┌──────────────────────────── macOS host ─────────────────────────────┐
│  Oriv Layer.app (SwiftUI menu bar)         oriv-layer CLI           │
│              └──────── JSON-RPC over unix socket ────────┘          │
│                       oriv-layerd (Go daemon)                       │
│  profiles · VM lifecycle · memory governor · sleep/wake ·           │
│  socket proxy · port forwarding · DNS + HTTPS proxy · migration     │
│                              │                                      │
│        Virtualization.framework (via Code-Hex/vz and/or Lima)       │
│   balloon device · vsock · VirtioFS · Rosetta · save/restore state  │
└──────────────────────────────┼──────────────────────────────────────┘
          ┌────────── Linux VM (one per profile) ──────────┐
          │ minimal kernel (cgroup v2, PSI, MGLRU, balloon) │
          │ dockerd + containerd + Rosetta binfmt           │
          │ oriv-layer-agent: metrics + reclaim over vsock  │
          └─────────────────────────────────────────────────┘
```

### Components

| Component | Language | Responsibility |
|---|---|---|
| `oriv-layerd` | Go | Owns VMs and profiles; runs the governor, socket proxy, DNS, HTTPS proxy |
| `oriv-layer` | Go | CLI client for `oriv-layerd`; also manages `docker context` |
| `oriv-layer-agent` | Go (static, linux/arm64) | In-guest: reports memory/PSI/cgroup stats, executes reclaim |
| `Oriv Layer.app` | Swift/SwiftUI | Menu bar: profiles, per-project memory, start/stop, settings |
| Guest image | Alpine-based, built in CI | Kernel config + dockerd + agent; versioned and checksummed |

### Memory governor (the core differentiator)

Control loop in `oriv-layerd`, per running VM, every ~2 s:

1. Read from `oriv-layer-agent`: `MemAvailable`, PSI `memory some/full avg10`, page-cache size.
2. **Shrink path** (slow, conservative): if PSI ≈ 0 and available memory exceeds
   `headroom = max(256 MB, 15 % of used)`, ask the agent to reclaim page cache
   (`memory.reclaim` on the root cgroup), then lower the balloon target in small
   steps (e.g. 128 MB per tick).
3. **Grow path** (fast): if PSI rises above a threshold or available memory falls
   below headroom, deflate the balloon immediately by a large step.
4. Bounds and hysteresis: never below a profile floor, never above the profile max;
   cooldown after any grow to avoid oscillation.
5. Every decision is logged as structured metrics (used by tests and the app).

Fallback if ballooning doesn't release host memory (Phase 0 outcome B):
auto-sleep + small per-project VMs (profiles) remain the memory strategy.

### Auto-sleep and wake

- When a profile has no running containers for N minutes (default 10), `oriv-layerd`
  saves the VM state (Virtualization.framework save/restore, macOS 14+) and stops it.
- `oriv-layerd` owns the host-side Docker socket. A client connecting to a sleeping
  profile's socket triggers restore; the connection is held until the engine answers.

---

## Phase 0 — Feasibility spike (1–2 weeks)

**Question:** On Virtualization.framework, does shrinking the balloon actually reduce
the VM process's `phys_footprint` on macOS? (Apple's docs say yes; some third-party
write-ups say no.)

Tasks:

1. `spikes/balloon/`: minimal Go program using `github.com/Code-Hex/vz/v3` that boots
   an arm64 Linux kernel + initramfs with: virtio console, vsock, balloon device,
   one VirtioFS share. Sign ad-hoc with the `com.apple.security.virtualization`
   entitlement.
2. Guest workload script: allocate 4 GB (`stress-ng --vm-bytes 4G --vm-keep`), hold
   30 s, free it; also a page-cache workload (`cat` a 3 GB file).
3. Host sampler: log `footprint -p <pid>` and `vmmap --summary` every second to CSV.
4. Experiments (each run 3×):
   - A. Baseline: no reclaim.
   - B. Guest `drop_caches` only.
   - C. Balloon target lowered after the workload frees memory.
   - D. C + `memory.reclaim` before ballooning.
   - E. Save/restore: time to save, time to resume, footprint after resume.
5. Write `docs/spikes/0001-balloon.md` with charts and a recommendation.

**Go / no-go criteria**

| Result | Decision |
|---|---|
| Footprint drops by ≥ 70 % of freed memory within 60 s, guest stable | **Go**: governor is the core feature |
| Drops partly or slowly | Go with tuned expectations; prioritise auto-sleep too |
| No drop | **Pivot**: auto-sleep + per-project VMs; consider upstreaming to Lima only |

Also decide in Phase 0: **build on Lima** (extend its `vz` driver with balloon + agent)
**or** a thin own VM layer on `Code-Hex/vz` reusing Lima components
(`gvisor-tap-vsock`, image tooling). Record it as ADR-0001.

---

## Phase 1 — Core runtime (6–8 weeks)

| Milestone | Scope | Done when |
|---|---|---|
| M1 VM lifecycle | `oriv-layer start/stop/status/list/delete [profile]`; profile YAML (cpu, memory min/max, disk, mounts); Rosetta; VirtioFS for `/Users` | An `amd64` PostGIS container runs cleanly via Rosetta |
| M2 Docker | dockerd in guest; socket forwarded to `~/.oriv-layer/<profile>/docker.sock`; `docker context` created automatically | `docker compose up` works unchanged across both `amd64` and `arm64` full-stack apps |
| M3 Networking | Published ports reachable on `localhost`; outbound NAT; host reachable as `host.docker.internal` | Multi-service web + auth + tile-server stack is reachable from the host browser |
| M4 Agent | `oriv-layer-agent` over vsock: metrics + reclaim commands | Metrics visible via `oriv-layer stats` |
| M5 Governor v1 | Control loop above, with bounds and hysteresis | Host footprint returns to < 1 GB within 60 s after a heavy multi-container stack stops (if Phase 0 = go) |
| M6 Auto-sleep | Idle → save + stop; socket-triggered wake | `docker ps` against a sleeping profile answers in ≤ 2 s |

Exit: daily-drive Oriv Layer instead of Docker Desktop / OrbStack across real development projects for 2 weeks.

## Phase 2 — Mac experience (6–8 weeks)

| Milestone | Scope |
|---|---|
| M7 Menu-bar app | SwiftUI (sharing `OrivKit` patterns); profiles, containers, per-project memory graph, start/stop, settings |
| M8 Domains + HTTPS | DNS server in `oriv-layerd` + `/etc/resolver/layer.local`; `<service>.<project>.layer.local`; local CA in Keychain; HTTPS reverse proxy |
| M9 Project profiles | `.oriv-layer.yml` in a repo picks profile + sizes; auto-detected from compose `name:`; heavy stacks get their own VM |
| M10 Migration | Import images (`docker save`/`load`) and volumes (tar via helper container) from Docker Desktop; recreate compose projects |
| M11 amd64 advisor | Warn when a project runs `amd64` images; suggest `arm64` alternatives |

## Phase 3 — Release & hardening (4 weeks, then ongoing)

- Developer ID signing + notarization; Homebrew tap (`brew install --cask oriv-layer`); Sparkle updates via `oriv.dev`.
- Guest image build pipeline with pinned, checksummed kernel/dockerd versions.
- Soak test: 24 h cycling mixed `arm64` + `amd64` database and GIS stacks; zero governor-caused OOM kills.
- Docs site; security policy (`SECURITY.md`); opt-in telemetry only.
- Optional: k3s profile, Linux machines, VirtioFS caching tuning.

---

## Testing strategy

| Layer | How |
|---|---|
| Governor logic | Unit tests + replay of recorded metric traces (simulation, runs on Linux CI) |
| VM integration | macOS Apple Silicon runner: boot, compose up, ports, Rosetta |
| Memory benchmarks | Scripted workloads → footprint curves; regressions fail CI |
| Resume / startup | Timed cold start, sleep, wake |
| File I/O | `npm install` and `go build` on a VirtioFS mount vs native |
| Dogfooding | Heavy `amd64` GIS/auth stacks, PostGIS + MinIO + Go web apps, native `arm64` Node/Postgres services, and lightweight tunnel containers |

## Repository layout (target)

```
cmd/oriv-layer/         CLI
cmd/oriv-layerd/        daemon
agent/                  oriv-layer-agent (guest)
internal/vm/            VM lifecycle (vz / Lima adapter)
internal/governor/      memory governor
internal/net/           port forwarding, DNS, HTTPS proxy
internal/profile/       profile + .oriv-layer.yml handling
image/                  guest image build (kernel config, rootfs)
app/                    SwiftUI menu-bar app (Xcode project)
Assets/Brand/           AppIcon.icon, SVGs, menu-bar template, previews
spikes/                 throwaway experiments
docs/                   plan, ADRs, spike reports
```

## Key risks

| Risk | Mitigation |
|---|---|
| Balloon doesn't release host memory | Phase 0 go/no-go; fallback to auto-sleep + per-project VMs |
| Governor too aggressive → OOM kills in Postgres | Fast-grow path on PSI, floors per profile, soak tests |
| macOS updates break Virtualization.framework behaviour | Test betas from June; pin known-good guest image |
| Scope creep toward full OrbStack parity | Phase gates; Phase 1 exit = personal daily driver only |
| Maintenance burden | Build on Lima where possible; upstream the governor |

## Open decisions

1. Lima-based vs own thin layer on `Code-Hex/vz` — ADR-0001 after Phase 0.
2. License: currently MIT (matching `orivdev/browser`, `orivdev/pulse`, and `orivdev/kit`); revisit Apache-2.0 before v0.1 if upstreaming heavily into Lima.
3. Upstream the governor to Lima, keep it in Oriv Layer, or both.
4. Governor defaults (headroom, step sizes, sleep timeout) — tune in Phase 1.
5. Trademark / Homebrew cask conflict review before public v0.5 release.
