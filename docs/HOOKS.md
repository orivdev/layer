# Hooks

A hook lets Claude Code, Codex and Antigravity use the queue without being told to. The tool shows `oriv-layer` each shell command before running it. If part of it is heavy, that part is put behind `oriv-layer run`:

```
cd api && go test ./... | tail
cd api && oriv-layer run --fail-open --label 'go test' -- go test ./... | tail
```

This also works inside apps that start these tools, such as T3 Code.

**It helps, but it does not enforce.** When a command cannot be read, or the queue is broken, the command runs as usual.

## Set up

Try it on one project first. Use the full path to `oriv-layer`, and add to existing files rather than replacing them.

**Claude Code:** `.claude/settings.json` in the project, or `~/.claude/settings.json` for everything.

```json
{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [
  {"type": "command", "command": "/path/to/oriv-layer hook claude", "timeout": 10}
]}]}}
```

**Codex:** `.codex/hooks.json` in the project, or `~/.codex/hooks.json`.

```json
{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [
  {"type": "command", "command": "/path/to/oriv-layer hook codex", "timeout": 10}
]}]}}
```

Codex silently skips a new hook until you approve it. Trust the project, then run `/hooks` in the Codex terminal app and approve it. Do this again whenever the hook line changes.

**Antigravity:** `.agents/hooks.json` in the project, or `~/.gemini/config/hooks.json`.

```json
{"oriv-layer": {"PreToolUse": [{"matcher": "run_command", "hooks": [
  {"type": "command", "command": "/path/to/oriv-layer hook antigravity", "timeout": 10}
]}]}}
```

## Start by only recording

Put this in `~/.oriv-layer/config.json`. Nothing waits, and `oriv-layer report` shows how often jobs would have:

```json
{"observe": true}
```

To leave some projects alone, add `"skip_folders": ["/full/path"]`.

## When the line is long

With 3 or more jobs in the line, or 10 minutes of work, Claude Code gets a short note with its command: how long the line is, and whether the same kind of job is already waiting. The command still runs. Codex and Antigravity only see the messages from `oriv-layer run`.

## What counts as heavy

Builds, tests and type checks from Xcode, Swift, Cargo, Go, Node tools, Python, Gradle, Maven, .NET, Flutter, CMake, Make and Docker. Scripts are read too, including one written earlier in the same command. The list is in [`rules.rs`](../crates/oriv-detect/src/rules.rs).

Dev servers and watchers are never queued, because they would hold their place forever.

## Check that it works

Run a build through the agent, then `oriv-layer report`. `oriv-layer status` also lists heavy work running outside the queue, which is how to spot a tool that is skipping the hook.

## Limits

- **Codex's sandbox** cannot write to `~/.oriv-layer`, so commands run without the queue and say so. Add that folder to `writable_roots` under `[sandbox_workspace_write]` in Codex's `config.toml`, or use full access. The sandbox also hides process details, so if `oriv-layer` itself is killed there, its place frees up early.
- **Permission rules** may no longer match. A rule that allows `go test` sees `oriv-layer run ... go test` instead. In Codex, the hook has to answer "allow" for its change to count.
- **Not seen:** work started by shell functions, Python or Node scripts, over SSH, by Xcode itself, or typed in your own terminal.
- **Waiting counts towards a tool's time limit.** For background commands in Claude Code, the hook raises that limit to 2 hours and passes the original one to `run --time-limit`, which counts running time only. Claude Code moves slow commands in front to the background instead of stopping them. Codex and Antigravity keep their own limits.

## Remove it

Delete the hook lines. Commands then run as before.
