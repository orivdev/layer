# Long-term maintenance

## Recurring work

| Area | What | Cadence |
|---|---|---|
| macOS releases | Test betas from WWDC (June); fix Virtualization.framework, Rosetta, networking, permission changes before September | Yearly + point releases |
| Apple Silicon | Validate new chips/features | ~Yearly |
| Guest kernel | Security patches; memory features the governor relies on (PSI, MGLRU, balloon) | Monthly |
| Docker / containerd / runc | CVE fixes; Docker API versions expected by the `docker` CLI | Monthly–quarterly |
| Lima upstream | Merge releases; minimise local patches | Every few weeks |
| Governor tuning | Edge cases from real workloads (OOM kills, oscillation) | Continuous early, then rarer |
| Release engineering | Signing, notarization, Homebrew cask, Sparkle feed (`oriv.dev`), notes | Every release |
| Support | Issues, repros, docs; spike after each macOS release | Continuous |

## Security responsibilities

- Docker socket permissions (socket access ≈ root in the VM).
- Local HTTPS CA: key in Keychain, scoped, revocable — a leak lets an attacker mint trusted certs.
- Fast response to VM-escape / kernel CVEs.
- Signed, verified auto-updates.
- Pinned, checksummed guest components; `SECURITY.md` with a disclosure process.

## Recurring costs

| Item | Cost |
|---|---|
| Apple Developer Program | $99 / year (shared across Oriv apps) |
| CI on macOS | $0 on GitHub-hosted public macOS runners (plus optional Apple Silicon runner for VM/virtualization integration tests) |
| Test hardware | Existing Apple Silicon Macs |
| Domain, docs, update feed | Shared with `oriv.dev` |

## Time, by scenario (estimates)

| Scenario | Users | Hours / week |
|---|---|---|
| A. Personal tool | 1 | 1–3 |
| B. Small OSS project | dozens–hundreds | 5–10 (+2–4 weeks each September) |
| C. Popular project | thousands+ | 20–40; needs co-maintainers and funding |

## Metrics to track

| Metric | Why |
|---|---|
| Memory returned to macOS; idle footprint | The core promise |
| Cold start / resume time | Perceived speed |
| Crash / VM-failure rate per macOS version | Regressions after Apple updates |
| OOM kills inside VMs | Governor too aggressive |
| VirtioFS I/O (`npm install`, `go build`) | Most common complaint category |
| Issue first-response time, open issues | Project health |
| Homebrew installs, stars, active installs (opt-in) | Adoption: scenario A → B → C |

## Sustainability

- Bus factor: recruit at least one co-maintainer before scenario B.
- Funding options if popular: GitHub Sponsors, OpenCollective. Keep licensing
  stance clear and consistent across the Oriv family.
- End-of-life plan: documented export of volumes/images back to Colima or Docker.

## Strategy to keep maintenance low

1. Stay in scenario A until the governor is proven on real workloads (2–3 months).
2. Keep custom code small; build on Lima where possible.
3. Upstream the governor to Lima so its maintainers share the load.
