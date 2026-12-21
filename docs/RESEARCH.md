# Research notes (updated 2026-12-21)

## 1. Local container memory measurements (baseline)

Setup: Docker Desktop 4.73.0 (Engine 29.4.3), Apple Silicon, 24 GB RAM, 14 cores.
VM configured with 14 CPUs / 8 GB, gVisor networking, VirtioFS, Rosetta.

| Observation | Value |
|---|---|
| Host processes | 12 (backend ×3, build, sandbox, virtualization, Electron UI ×4, Apple VM process, vmnetd) |
| Activity Monitor total | 3.52 GB (sum of footprints: 3.53 GB) |
| Apple `Virtualization.VirtualMachine` process | 3,071 MB footprint (= its peak) |
| Containers' actual usage | ~160 MB (two Postgres/PostGIS instances) |
| Guest after `drop_caches` | 7.2 GB of 8 GB free — **host footprint unchanged after 30 s** |
| Idle CPU | ~5–8 % |
| `Docker.raw` | 43 GB allocated (926 GB sparse max) |

## 2. Observed multi-machine & coding-agent failure modes

Running parallel coding agents (Codex, Claude Code, T3 Code) across laptops, always-on Macs, and Linux VPSes exposes five recurring failure modes that local-only container tools do not solve:

1. **Overlapping heavy builds & OOM kills:** Concurrent integration tests, Docker builds, or Xcode builds saturate 16 GB machines without a shared `heavy_build_slots` coordinator.
2. **Leaked duplicate simulators & orphan containers:** Interrupted mobile CI/UI runs leave multi-gigabyte duplicate iOS Simulators and exited dev containers behind.
3. **Naive database sharing collisions:** Integration tests that mutate cluster-wide PostgreSQL roles corrupt parallel worktrees unless isolated into `exclusive-cluster` instances.
4. **Remote bind-mount illusions:** Pointing `DOCKER_HOST` at a remote Linux server does not transport local `./src` bind mounts or `.env` files.
5. **Agent tool bypass:** Optional instructions get skipped unless wrapped in a single ergonomic command (`oriv-layer run`), pre-tool hooks, and project scripts.

## 3. Representative workloads to support

| Workload class | Typical stack | Optimal execution profile |
|---|---|---|
| Heavy geospatial / enterprise web stack | Keycloak, TiTiler, MinIO, Go/Node API, PostGIS, headless browser | Native Linux `x86_64` rootless Docker (or Rosetta VM on Mac); `exclusive-cluster` DB for privileged tests |
| Civic / GIS web backend | PostGIS, MinIO, Go API, Angular frontend | `shared-cluster` or `project-volume` DB; serialized heavy builds |
| Native Apple apps (iOS / iPadOS / macOS) | SwiftUI, SwiftData, XcodeGen, iOS Simulators | Native Mac host (zero container VM); reusable simulator leasing with T3 ownership respect |
| Standard web & media apps | Postgres, MinIO, Node, Go | Lightweight `arm64` native container; aggressive idle parking |
| Edge / tunnel helpers | `cloudflared`, reverse proxies | Tiny `arm64` footprint |

## 4. 2026 landscape comparison

| Tool | Open Source | Mac + Linux | Dynamic Mac RAM return | Multi-machine personal fleet | Zero-duplicate Sim/DB leases | Agent-agnostic MCP |
|---|:---:|:---:|:---:|:---:|:---:|:---:|
| **Docker Desktop** | No | Yes | No | Cloud only (Docker Offload) | No | Toolkit only |
| **OrbStack** | No (paid commercial) | Mac only | **Yes** | No | No | No |
| **Colima / Lima** | MIT / Apache-2.0 | Mac only | Experimental (PR #4828) | No | No | No |
| **Kiri** | Open source (Rust) | Yes | Claimed (balloon + auto-stop) | No | No | No |
| **ArcBox / Apple `container`** | MIT / Apache-2.0 | Mac only | Varying / per-container VM | No | No | No |
| **Podman Desktop** | Apache-2.0 | Yes | No | Manual contexts | No | No |
| **DevPod / Daytona / Coder** | Open source | Linux-focused | N/A | Remote workspaces | No | Partial |
| **Oriv Layer** | **MIT (Rust)** | **Yes** | **Benchmark Kiri/Lima first; pluggable** | **Yes (Phases 3–4)** | **Yes (Phases 1–2)** | **Yes (Phase 2)** |

### Key technical findings to verify in Phase 0

- **Kiri (`github.com/libracoder/kiri`):** Implements a Rust Mac VM + native Linux container daemon with Docker API compatibility, Compose, buildx, balloon reclamation, and automatic VM shutdown. Must be independently benchmarked on real PostGIS and mixed-arch stacks before writing any custom VM code.
- **Apple `Virtualization.framework` queue & FFI contract:** `VZVirtualMachine` requires strict serial GCD `DispatchQueue` affinity; Objective-C exceptions crossing a Rust C-ABI boundary are undefined behavior. Any custom Mac VM runner should live in a separate Swift helper process over Unix socket, not in-process FFI.
- **Measurement methodology:** Lima issue #4220 reports cases where usable host memory recovers even when process `phys_footprint` lags; Phase 0 benchmarks must measure usable host memory, swap/compressor pressure, guest PSI, and OOM rate — not `phys_footprint` alone.
- **Save/restore caution:** `VZVirtualMachineConfiguration.validateSaveRestoreSupport()` must pass for the exact guest/VirtioFS/Rosetta/balloon config, and saved states can break across macOS updates; fast clean shutdown + cold boot is preferred if latency targets are met.

## 5. Sources

- Kiri runtime & memory ballooning: https://github.com/libracoder/kiri, https://docs.runkiri.com/kiri-runtime/memory/, https://runkiri.com/blog/posts/kiri-vm-memory-balloon/
- Lima adaptive ballooning & memory discussions: https://github.com/lima-vm/lima/issues/4220, https://github.com/lima-vm/lima/pull/4828
- OrbStack architecture & dynamic memory: https://orbstack.dev/blog/dynamic-memory, https://docs.orbstack.dev/architecture
- Apple Virtualization queue, save/restore, and Linux Intel translation: https://developer.apple.com/documentation/virtualization/vzvirtualmachine/queue, https://developer.apple.com/documentation/virtualization/vzvirtualmachineconfiguration/validatesaverestoresupport%28%29, https://developer.apple.com/documentation/virtualization/running-intel-binaries-in-linux-vms
- Docker rootless cgroup limits & Compose volumes: https://docs.docker.com/engine/security/rootless/tips/, https://docs.docker.com/reference/compose-file/volumes/
- PostgreSQL cluster-wide roles: https://www.postgresql.org/docs/current/database-roles.html
- Codex & Claude Code hooks: https://developers.openai.com/codex/hooks/, https://code.claude.com/docs/en/hooks
- Tailscale grants: https://tailscale.com/docs/reference/syntax/grants
