# Architecture

`oriv-layer run` waits for a turn, runs a command and gives the turn back. There is no daemon. Each `oriv-layer` process reads and changes shared files in `~/.oriv-layer`.

| Crate | Responsibility |
|---|---|
| `oriv-core` | Reads memory, usable cores and power, and holds the rule for when a job may start |
| `oriv-queue` | The queue on disk |
| `oriv-detect` | Finds heavy commands in shell text |
| `oriv-cli` | The `oriv-layer` command |

## The queue on disk

| File | Purpose |
|---|---|
| `queue.lock` | Held briefly while anything below is read or changed |
| `<id>.lock` | Kept locked by the `oriv-layer` process that owns job `<id>` |
| `<id>.json` | The job's label, project, state and command process |
| `last-id` | Highest number used, so numbers are never reused |
| `history.jsonl` | Finished jobs, and jobs stopped while they waited, for `oriv-layer report` |
| `config.json` | Optional user settings |

**Why file locks.** The operating system releases a lock when its process ends for any reason. A held lock therefore proves the owner is alive, with no heartbeats, timeouts or cleanup service. A sleeping laptop is not a special case either: the process still exists, so the lock is still held.

**When only the wrapper dies.** The command it started may still be running. The job file holds that command's process number and start time, so the job keeps its place until the command ends. The start time tells it apart from a later process with the same number.

There is one known gap. If `oriv-layer` is killed with `SIGKILL` in the few milliseconds between starting the command and recording it, the place is freed early.

## When a job may start

1. Jobs ahead of it in line go first. The line is in order of arrival, except that jobs known to be quick go before longer ones. Quick means it has succeeded before and none of its last 8 runs took over 2 minutes, failed ones included. A running job is never interrupted. Once quick jobs have taken 10 minutes from a longer job, it goes next. That counts the time they really took, so only the last one can push it past 10 minutes.
2. If nothing is running, it starts. This holds even when memory is low, so the queue can never stall because of something outside it.
3. If all slots are taken, it waits.
4. If a slot is free but memory is low, it waits. An unknown reading counts as low.

## Heat

A hot Mac is slow for a reason a queue cannot see: macOS stops using some cores. While a job runs, `oriv-layer` reads `kern.sched_recommended_cores` every 10 seconds and saves the fewest cores and the time spent short of them. macOS can also drop cores briefly for other reasons, so a few seconds mean little. It only records this; it never delays a job because of it.

## Hooks

`oriv-layer hook` reads one command as JSON, puts `oriv-layer run --fail-open` in front of its heavy parts and prints the result. Three rules keep it safe:

- **Anything unclear is left alone.** The shell reader gives up on syntax it does not know, and any error prints nothing.
- **`--fail-open`** runs the command without the queue if the queue cannot be used.
- **One place per pipe.** If both sides waited separately, the first could block forever on output nobody reads yet.

A heavy script gets one place for its whole run. A script that leaves a server running in front is not queued.

## Stopping

On `SIGINT`, `SIGTERM` or `SIGHUP`, the signal goes to the command and everything started under it. After 10 seconds, or on a second signal, whatever is left is killed. When a command ends normally, anything it left in the background is not touched, because build daemons are meant to stay.

A process that detached from its parent before the stop is not found.

## Nested runs

A job may call `oriv-layer run` itself. `ORIV_LAYER_JOB` marks the outer job, and the inner run goes ahead under its place instead of waiting for itself.

## Offering jobs elsewhere

`"offer": {"to": "/path/to/program", "labels": ["check.sh"]}` in `config.json` offers jobs with those labels to another program before they line up. It is meant for a program that runs them on a second machine. It gets the command as its arguments, in the same folder.

- **Exit code 75** means it did not do the job, even if it had started. The job then lines up here as usual. The same happens if the program is missing.
- **Any other exit code** is the job's own result.
- `--time-limit` applies to it, and stopping the job stops it without starting the command here.

A job done elsewhere takes no place in the line and is not in `history.jsonl`. A job inside another one is offered too; the outer job keeps its place meanwhile.
