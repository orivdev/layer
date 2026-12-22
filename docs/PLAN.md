# Plan

Oriv Layer does one thing: it stops heavy jobs on one machine from overlapping. It grows only when measurements show a need.

## Now

- [x] `run`, `status` and `report`, with no daemon
- [x] Hooks for Claude Code, Codex and Antigravity
- [x] Record when macOS holds cores back, to tell heat from overlap
- [ ] Record only (`observe`) on one busy machine for a few days
- [ ] Turn on waiting for a few projects for a week
- [ ] Compare `oriv-layer report` with how the machine felt

**Stop rule:** if two weeks of use show few real clashes, stop here.

## Next, only if the week shows clashes

- Hold new heavy jobs while macOS is holding cores back, if the records show heat matters more than overlap
- `--detach`, for agents whose shell commands time out before a long job ends
- `run --on <host>`, which starts the job over SSH and lets that machine's own queue decide

## Dropped

| Idea | Why |
|---|---|
| Always-on daemon and lease timeouts | File locks do the job, and a crash needs no cleanup |
| MCP server | Agents already have a shell |
| Simulator pool | [Simlock](https://github.com/callstackincubator/simlock) already does this |
| Own container runtime or macOS VM helper | Years of upkeep, and good runtimes exist |
| Peer-to-peer scheduling across machines | Too much for a handful of machines; SSH is enough |
