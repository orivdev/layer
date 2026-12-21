# Long-term maintenance

## Keeping solo-developer maintenance sustainable

The single biggest maintenance trap in developer infrastructure is owning a custom macOS hypervisor, Linux OCI runtime, and distributed orchestrator all at once. Oriv Layer avoids that trap by design:

1. **Own the coordination layer in Rust; plug in mature container engines underneath** (Docker, Rootless Docker, OrbStack, Colima/Lima, Kiri, Podman).
2. **Never own a custom Linux OCI/containerd implementation.**
3. **Never write a custom macOS `Virtualization.framework` helper unless Phase 0 benchmarks prove existing open-source runtimes fail a hard requirement.**
4. **Stay lean and dogfood locally through Phase 2** before supporting external fleet deployments.

## Recurring work

| Area | What | Cadence |
|---|---|---|
| Rust dependencies & MSRV | Audit crates (`cargo audit` / `cargo deny`), keep dependency tree minimal | Monthly |
| Container engine compatibility | Verify Docker CLI/Compose, Kiri, Colima/Lima, OrbStack, and Podman discovery adapters | Quarterly |
| Agent & MCP compatibility | Keep `oriv-layer mcp` and Codex / Claude Code hook schemas aligned with upstream protocol updates | Quarterly |
| Xcode / Android SDK changes | Verify `simctl` / `devicectl` / `adb` inventory parsing after major Xcode & Android releases | Yearly (June–Sept betas) |
| Security & policy audits | Review lease fencing, snapshot secret exclusions, Unix socket permissions, and Tailscale/mTLS auth | Every release |
| macOS app release engineering *(Phase 5)* | Developer ID signing, notarization, Homebrew cask, Sparkle feed on `oriv.dev` | Every release |

## Security responsibilities

- **Private local socket (`0600`):** `oriv-layerd` only listens on an owner-only Unix socket locally; remote fleet endpoints require mutual authentication (Tailscale/mTLS) and explicit host-local policy.
- **No repo-granted privilege:** `.oriv-layer.yml` inside a repository can never authorize arbitrary shell execution, host mounts, secret transfer, or access to production hosts.
- **Zero secret transfer in snapshots:** Remote snapshot bundles strictly exclude `.env`, private keys, signing identities, and ignored local files.
- **Safe reconciliation:** Lease expiry never steals active workloads; personal devices and externally owned interactive simulator sessions are never reset.
- Provide a `SECURITY.md` disclosure policy before public v0.5 release.

## Recurring costs

| Item | Cost |
|---|---|
| CI on macOS & Linux (`macos-26` + `ubuntu-latest`) | **$0** on GitHub-hosted runners for public MIT repos |
| Apple Developer Program *(Phase 5 signed app)* | $99 / year (shared across Oriv apps) |
| Domain, docs, Sparkle update feed | Shared with `oriv.dev` |
| Test hardware | Existing Apple Silicon Macs + dev-only Linux VM/VPS |

## Metrics to track

| Metric | Target |
|---|---|
| Daemon idle RSS & CPU | `< 30 MiB` RSS, `< 0.2%` of one core |
| Local lease acquisition p95 | `< 50 ms` |
| Double-grant / unsafe reassignment count | `0` |
| Overlapping heavy-build OOM incidents | `0` |
| Orphan test containers & leaked CI simulators | `0` after reconciliation |
| Agent participation rate (Codex, Claude Code, T3 Code) | `≥ 95%` |
| Remote snapshot end-to-end speedup *(Phase 4)* | `≥ 20%` median improvement |

## End-of-life & portability

Because Oriv Layer sits cleanly on top of standard Docker/Compose, Xcode/Android SDKs, and native Linux tooling, developers can stop using `oriv-layerd` at any time without migrating container volumes, images, or repositories.
