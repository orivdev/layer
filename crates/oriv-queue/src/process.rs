//! Looking up processes through `ps`, which works the same on macOS and Linux.

use std::io;
use std::process::Command;

use serde::{Deserialize, Serialize};

/// A process, told apart from a later one that reuses its number by start time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessId {
    pub pid: u32,
    pub(crate) started: String,
}

struct Row {
    id: ProcessId,
    parent: u32,
}

/// Every live process. Finished ones that nobody has collected are left out.
fn table() -> io::Result<Vec<Row>> {
    let out = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,stat=,lstart="])
        .env("LC_ALL", "C")
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other("`ps` failed"));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid = words.next()?.parse().ok()?;
            let parent = words.next()?.parse().ok()?;
            if words.next()?.starts_with('Z') {
                return None;
            }
            let started = words.collect::<Vec<_>>().join(" ");
            Some(Row {
                id: ProcessId { pid, started },
                parent,
            })
        })
        .collect())
}

/// The process with this number, if it is alive.
pub fn find(pid: u32) -> io::Result<Option<ProcessId>> {
    Ok(table()?
        .into_iter()
        .find(|row| row.id.pid == pid)
        .map(|row| row.id))
}

/// Those of `wanted` that are still alive.
pub fn alive(wanted: &[ProcessId]) -> io::Result<Vec<ProcessId>> {
    let rows = table()?;
    Ok(wanted
        .iter()
        .filter(|id| rows.iter().any(|row| row.id == **id))
        .cloned()
        .collect())
}

/// A process and everything started under it.
pub fn tree(root: u32) -> io::Result<Vec<ProcessId>> {
    let rows = table()?;
    let mut found: Vec<ProcessId> = rows
        .iter()
        .filter(|row| row.id.pid == root)
        .map(|row| row.id.clone())
        .collect();
    let mut next = 0;
    while next < found.len() {
        let parent = found[next].pid;
        for row in &rows {
            if row.parent == parent && !found.contains(&row.id) {
                found.push(row.id.clone());
            }
        }
        next += 1;
    }
    Ok(found)
}

/// A running program of this user, with the command line `ps` shows for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub pid: u32,
    pub parent: u32,
    /// How long it has run, as `ps` writes it: `[[days-]hours:]minutes:seconds`.
    pub elapsed: String,
    pub words: Vec<String>,
}

pub fn programs() -> io::Result<Vec<Program>> {
    let out = Command::new("ps")
        .args(["-x", "-ww", "-o", "pid=,ppid=,etime=,command="])
        .env("LC_ALL", "C")
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other("`ps` failed"));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            Some(Program {
                pid: words.next()?.parse().ok()?,
                parent: words.next()?.parse().ok()?,
                elapsed: words.next()?.into(),
                words: words.map(Into::into).collect(),
            })
        })
        .collect())
}
