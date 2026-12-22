# Maintenance

| Area | What | When |
|---|---|---|
| Dependencies | Run `cargo audit`. Keep the list short: `serde`, `serde_json`, `rustix`, `signal-hook` | Monthly |
| macOS releases | Check that `vm_stat`, `pmset` and `sysctl` output still parses. Tests on the real machine cover memory and cores | Yearly betas |
| Hook formats | Run one build through each tool and check `oriv-layer report`. A changed format fails silently | After tool updates |
| Rust version | `rust-version` is 1.89, the first with file locks in the standard library | When a dependency needs newer |

CI runs formatting, Clippy and all tests on macOS and Ubuntu.

GitHub sometimes has no free Mac and drops the job. `retry-no-machine.yml` starts such a run again, up to six attempts in all, and leaves real failures alone. After a merge, CI skips the tests if the pull request already passed them on exactly the same code.

## Rules

- No `unsafe` code. The workspace forbids it.
- Never store command arguments. They can hold secrets.
- Never signal a process that `oriv-layer` did not start.
- When unsure whether a job is alive, wait. A late start is cheaper than an overlap.

## Removing it

Delete the program and `~/.oriv-layer`. Nothing else is installed.
