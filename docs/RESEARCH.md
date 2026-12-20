# Research notes (2026-12-01)

## Measurements: Docker Desktop on Apple Silicon

Setup: Docker Desktop 4.73.0 (Engine 29.4.3), Apple Silicon, 24 GB RAM, 14 cores.
VM configured with 14 CPUs / 8 GB, gVisor networking, VirtioFS, Rosetta.

| Observation | Value |
|---|---|
| Host processes | 12 (backend ×3, build, sandbox, virtualization, Electron UI ×4, Apple VM process, vmnetd) |
| Activity Monitor total | 3.52 GB (sum of footprints: 3.53 GB) |
| Apple `Virtualization.VirtualMachine` process | 3,071 MB footprint (= its peak) |
| Containers' actual usage | ~160 MB (two Postgres/PostGIS) |
| Guest after `drop_caches` | 7.2 GB of 8 GB free — **host footprint unchanged after 30 s** |
| Idle CPU | ~5–8 % (VM 5.6 %, renderer 1.6 %, backend 0.7 %) |
| `Docker.raw` | 43 GB allocated (926 GB sparse max) |

Conclusion: freed guest memory is not returned to macOS; deleting workloads even
raised the footprint (page cache during deletion).

## Representative workloads to support

| Workload class | Typical stack | Notes |
|---|---|---|
| Heavy geospatial / enterprise web stack | Keycloak, TiTiler, MinIO, API, PostGIS, headless renderer | Forces `linux/amd64`; heaviest memory & CPU profile |
| Civic / GIS web backend | PostGIS, MinIO, Go API | PostGIS image often `amd64`-only → Rosetta |
| Standalone geospatial databases | PostGIS + spatial ingest workers | `amd64` |
| Standard web & media apps | Postgres, MinIO, Node, Go | `arm64` native |
| Edge / tunnel helpers | `cloudflared`, reverse proxies | `arm64` native, tiny footprint |

## Landscape

| | Docker Desktop | Colima | OrbStack | ArcBox | Apple `container` |
|---|---|---|---|---|---|
| Source | Closed | MIT | Closed | MIT/Apache-2.0 | Open source |
| Cost | Free personal/edu/small biz (<250 staff & <$10M) | Free | Free personal; $8/user/mo commercial | Free during beta | Free |
| Returns memory to macOS | No | No | **Yes** (since v1.7, 2024) | Balloon device exists; reclaim undocumented | VM per container; freed on stop |
| amd64 | Rosetta | Rosetta (vz) | Rosetta | FEX | Rosetta |
| GUI | Electron | None | Native | SwiftUI | None |
| Maturity | Mature | Mature | Mature | Public beta (Mar 2026) | Young; Compose via 3rd-party tools |

OrbStack's approach (per its blog): host-side tracking of which parts of the
lazily-allocated guest RAM are actually in use; mechanism not disclosed. Services
"purpose-built from scratch" in Swift, Go, Rust and C.

Virtualization.framework: `VZVirtioTraditionalMemoryBalloonDevice` — Apple's docs
state that lowering the target lets the guest return unused pages, which the VM
releases to the host. Third-party analyses of Apple's `container` claim VMs cannot
shrink. **This contradiction is what Phase 0 must resolve.**

## Sources

- OrbStack dynamic memory: https://orbstack.dev/blog/dynamic-memory
- OrbStack architecture: https://docs.orbstack.dev/architecture
- OrbStack pricing / licensing / FAQ: https://orbstack.dev/pricing, https://docs.orbstack.dev/licensing, https://docs.orbstack.dev/faq
- OrbStack vs Colima: https://docs.orbstack.dev/compare/colima
- Apple balloon device: https://developer.apple.com/documentation/virtualization/vzvirtiotraditionalmemoryballoondevice
- Apple VM memory: https://developer.apple.com/documentation/virtualization/memory
- ArcBox: https://github.com/arcboxlabs/arcbox
- ArcBox vs OrbStack: https://8e04acd2.arcbox-landing.pages.dev/docs/desktop/orbstack
- Apple Container Machines (memory not released): https://betterstack.com/community/guides/linux/apple-container-machines/
- Ballooning limits in Apple container (third-party): https://instagit.com/apple/container/limitations-of-memory-ballooning-apple-container/
- Compose on Apple container: https://github.com/mcrich23/container-compose
- Code-Hex/vz balloon helpers (reference): https://pkg.go.dev/github.com/tmc/apple@v0.6.4/x/vzkit/balloon
