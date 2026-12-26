//! `status` and `report`.

use std::collections::{HashMap, HashSet};
use std::io;

use oriv_core::Host;
use oriv_detect::{Kind, classify};
use oriv_queue::{Finished, Job, Program, State, now_ms, programs};
use serde::Serialize;
use serde_json::json;

use crate::{Config, open_queue};

pub fn status(as_json: bool) -> io::Result<()> {
    let queue = open_queue()?;
    let host = Host::sample();
    let slots = Config::load(&queue)?.slots(&host);
    let jobs = queue.jobs()?;
    let missed = outside_the_queue(&programs()?, &jobs);
    if as_json {
        let all =
            json!({ "host": host, "slots": slots, "jobs": jobs, "outside_the_queue": missed });
        println!("{}", serde_json::to_string_pretty(&all)?);
        return Ok(());
    }

    let gib = |mib: Option<u64>| {
        mib.map_or("unknown".into(), |mib| {
            format!("{}.{} GiB", mib / 1_024, mib % 1_024 * 10 / 1_024)
        })
    };
    println!(
        "Memory:  {} available of {}{}",
        gib(host.available_memory_mib),
        gib(host.total_memory_mib),
        if host.memory_is_low() { " (low)" } else { "" }
    );
    if let Some(usable) = host.usable_cpus {
        let all = host.logical_cpus;
        let note = if usable < all {
            " (macOS is holding some back)"
        } else {
            ""
        };
        println!("Cores:   {usable} of {all} usable{note}");
    }
    println!(
        "Power:   {}",
        if host.on_battery { "battery" } else { "mains" }
    );
    println!("Slots:   {slots} heavy job(s) at a time");
    if jobs.is_empty() {
        println!("Jobs:    none");
    } else {
        println!("Jobs:");
    }
    let now = now_ms();
    for job in jobs {
        let (state, since) = match job.state {
            State::Waiting => ("waiting", Some(job.queued_at_ms)),
            State::Running => ("running", job.started_at_ms),
            State::Orphaned => ("running (its oriv-layer was killed)", job.started_at_ms),
        };
        let since = since.map_or("unknown time".into(), |at| duration(now.saturating_sub(at)));
        let usual = job.typical_ms.map_or(String::new(), |ms| {
            format!(" (usually takes {})", duration(ms))
        });
        println!(
            "  #{} {} in {}: {state} for {since}{usual}",
            job.id, job.label, job.project
        );
    }
    if !missed.is_empty() {
        println!("Heavy work outside the queue:");
        for job in missed {
            println!(
                "  {} (process {}, running for {})",
                job.label, job.pid, job.elapsed
            );
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct Missed {
    pid: u32,
    label: String,
    elapsed: String,
}

/// Heavy programs that no job started, without the ones they started themselves.
fn outside_the_queue(running: &[Program], jobs: &[Job]) -> Vec<Missed> {
    let is_ours = |program: &Program| {
        let is_wrapper = program
            .words
            .first()
            .is_some_and(|name| name.ends_with("oriv-layer"));
        is_wrapper
            || jobs
                .iter()
                .any(|job| job.command.as_ref().is_some_and(|id| id.pid == program.pid))
    };
    let by_pid: HashMap<u32, &Program> = running.iter().map(|p| (p.pid, p)).collect();
    running
        .iter()
        .filter_map(|program| {
            let label = heavy_label(program)?;
            let mut seen = HashSet::new();
            let mut next = Some(program);
            while let Some(current) = next.filter(|current| seen.insert(current.pid)) {
                let inside_another = current.pid != program.pid && heavy_label(current).is_some();
                if is_ours(current) || inside_another {
                    return None;
                }
                next = by_pid.get(&current.parent).copied();
            }
            Some(Missed {
                pid: program.pid,
                label,
                elapsed: program.elapsed.clone(),
            })
        })
        .collect()
}

fn heavy_label(program: &Program) -> Option<String> {
    let words: Vec<&str> = program.words.iter().map(String::as_str).collect();
    match classify(&words) {
        Kind::Heavy(label) => Some(label),
        _ => None,
    }
}

pub fn report(as_json: bool) -> io::Result<()> {
    let history = open_queue()?.history()?;
    let never_ran = history.iter().filter(|job| job.never_ran).count();
    let blocked: Vec<&Finished> = history.iter().filter(|job| job.was_blocked).collect();
    let observed = history.iter().filter(|job| job.observed).count();
    let short: Vec<&Finished> = history
        .iter()
        .filter(|job| job.short_of_cores_ms > 0)
        .collect();
    let short_ms: u64 = short.iter().map(|job| job.short_of_cores_ms).sum();
    let ran_ms: u64 = history.iter().map(|job| job.ran_ms).sum();
    let waited: u64 = history.iter().map(|job| job.waited_ms).sum();
    let longest = history.iter().map(|job| job.waited_ms).max().unwrap_or(0);
    if as_json {
        let summary = json!({
            "jobs": history.len() - never_ran,
            "observed": observed,
            "never_ran": never_ran,
            "blocked": blocked.len(),
            "short_of_cores": short.len(),
            "short_of_cores_ms": short_ms,
            "ran_ms": ran_ms,
            "waited_ms": waited,
            "longest_wait_ms": longest,
            "history": history,
        });
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }
    println!("Jobs finished:        {}", history.len() - never_ran);
    println!("Arrived while busy:   {}", blocked.len());
    println!(
        "Short of cores:       {} (for {} of {} run)",
        short.len(),
        duration(short_ms),
        duration(ran_ms)
    );
    println!("Total time waited:    {}", duration(waited));
    println!("Longest single wait:  {}", duration(longest));
    if never_ran > 0 {
        println!("Stopped while waiting: {never_ran} (never started)");
    }
    if observed > 0 {
        println!("Observed, not queued: {observed}");
    }
    Ok(())
}

pub fn duration(ms: u64) -> String {
    let secs = ms / 1_000;
    match (secs / 3_600, secs % 3_600 / 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_the_outermost_heavy_work_that_was_not_queued() {
        let program = |pid, parent, line: &str| Program {
            pid,
            parent,
            elapsed: "01:00".into(),
            words: line.split_whitespace().map(Into::into).collect(),
        };
        let running = [
            program(1, 0, "launchd"),
            program(10, 1, "/usr/bin/xcodebuild -scheme App build"),
            program(11, 10, "swift build"),
            program(20, 1, "/x/oriv-layer run -- sh -c things"),
            program(21, 20, "sh -c things"),
            program(22, 21, "go test ./..."),
            program(30, 1, "ng serve"),
        ];
        let missed = outside_the_queue(&running, &[]);
        assert_eq!(missed.len(), 1, "{missed:?}");
        assert_eq!(
            (missed[0].pid, missed[0].label.as_str()),
            (10, "xcodebuild build")
        );
    }
}
