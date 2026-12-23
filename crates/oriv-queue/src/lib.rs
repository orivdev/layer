//! Crash-safe queue of heavy jobs, built on file locks.
//!
//! Each job owns two files: `<id>.lock`, which its `oriv-layer` process keeps
//! locked for as long as it lives, and `<id>.json`, which describes it. The
//! operating system drops the lock when that process ends for any reason, so a
//! crash needs no timeout or cleanup service. `queue.lock` is held only while
//! the files are read or changed.

mod process;

use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use oriv_core::{Wait, admit};
use serde::{Deserialize, Serialize};

pub use process::{
    ProcessId, Program, alive, find as find_process, programs, tree as process_tree,
};

const HISTORY_LIMIT_BYTES: u64 = 1_048_576;
/// Jobs that usually finish within this time go before longer ones.
const QUICK_MS: u64 = 120_000;
/// Once quick jobs have taken this much time from a longer one, it goes next.
const MAX_PASSED_MS: u64 = 600_000;
/// How many earlier runs say how long a job usually takes.
const TYPICAL_RUNS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Waiting,
    Running,
    /// `oriv-layer` died but the command it started is still going, so the job
    /// keeps its place until the command ends.
    Orphaned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    pub state: State,
    pub label: String,
    pub project: String,
    pub queued_at_ms: u64,
    pub started_at_ms: Option<u64>,
    pub command: Option<ProcessId>,
    /// How long this job usually runs, if it has run before.
    #[serde(default)]
    pub typical_ms: Option<u64>,
    /// How much time quick jobs that arrived later have taken from this one.
    #[serde(default)]
    pub passed_ms: u64,
}

impl Job {
    /// Only a job known to be quick counts. A wrong guess would hold up others.
    fn is_quick(&self) -> bool {
        self.typical_ms.is_some_and(|ms| ms <= QUICK_MS)
    }

    /// Lowest goes first: quick jobs and those passed for long enough, then the
    /// rest, each in the order they arrived.
    fn place(&self) -> (bool, u64) {
        let lets_others_pass = !self.is_quick() && self.passed_ms < MAX_PASSED_MS;
        (lets_others_pass, self.id)
    }
}

/// One finished job, kept so the user can see whether the queue is worth it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finished {
    pub at_ms: u64,
    pub label: String,
    pub project: String,
    pub waited_ms: u64,
    pub ran_ms: u64,
    pub exit_code: u8,
    /// Ran in observe mode, where jobs never wait.
    pub observed: bool,
    /// Something was in the way when the job arrived.
    pub was_blocked: bool,
    /// The fewest cores the system allowed while the job ran, if it says.
    #[serde(default)]
    pub fewest_cores: Option<usize>,
    /// How long the job ran with fewer cores than the machine has.
    #[serde(default)]
    pub short_of_cores_ms: u64,
}

#[derive(Debug, Clone)]
pub struct Queue {
    dir: PathBuf,
}

impl Queue {
    pub fn open(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Adds a job to the line.
    pub fn join(&self, label: &str, project: &str) -> io::Result<Ticket> {
        let _guard = self.guard()?;
        let id = self.next_id()?;
        // Without a history the job just keeps its place in line.
        let typical_ms = typical_ms(&self.read_history().unwrap_or_default(), label, project);
        let lock = open_private(&self.dir.join(format!("{id}.lock")))?;
        lock.lock()?;
        let ticket = Ticket {
            queue: self.clone(),
            job: Job {
                id,
                state: State::Waiting,
                label: label.into(),
                project: project.into(),
                queued_at_ms: now_ms(),
                started_at_ms: None,
                command: None,
                typical_ms,
                passed_ms: 0,
            },
            _lock: lock,
        };
        self.write(&ticket.job)?;
        Ok(ticket)
    }

    /// Every live job, oldest first. Files left by dead ones are removed.
    pub fn jobs(&self) -> io::Result<Vec<Job>> {
        let _guard = self.guard()?;
        self.scan()
    }

    pub fn record(&self, entry: &Finished) -> io::Result<()> {
        let _guard = self.guard()?;
        let path = self.history_path();
        if fs::metadata(&path).is_ok_and(|meta| meta.len() > HISTORY_LIMIT_BYTES) {
            fs::rename(&path, self.dir.join("history.old.jsonl"))?;
        }
        let mut line = serde_json::to_vec(entry)?;
        line.push(b'\n');
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)?
            .write_all(&line)
    }

    /// Finished jobs, oldest first. Damaged lines are skipped.
    pub fn history(&self) -> io::Result<Vec<Finished>> {
        let _guard = self.guard()?;
        self.read_history()
    }

    fn read_history(&self) -> io::Result<Vec<Finished>> {
        let mut entries = Vec::new();
        for path in [self.dir.join("history.old.jsonl"), self.history_path()] {
            match fs::read_to_string(path) {
                Ok(text) => entries.extend(
                    text.lines()
                        .filter_map(|line| serde_json::from_str::<Finished>(line).ok()),
                ),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        Ok(entries)
    }

    fn history_path(&self) -> PathBuf {
        self.dir.join("history.jsonl")
    }

    fn guard(&self) -> io::Result<File> {
        let file = open_private(&self.dir.join("queue.lock"))?;
        file.lock()?;
        Ok(file)
    }

    fn ids(&self) -> io::Result<Vec<u64>> {
        let mut ids = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let name = entry?.file_name();
            if let Some(id) = name
                .to_str()
                .and_then(|name| name.strip_suffix(".lock"))
                .and_then(|id| id.parse().ok())
            {
                ids.push(id);
            }
        }
        ids.sort_unstable();
        Ok(ids)
    }

    /// Numbers only go up, so a number never means two different jobs.
    fn next_id(&self) -> io::Result<u64> {
        let path = self.dir.join("last-id");
        let last = fs::read_to_string(&path)
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0);
        let id = last.max(self.ids()?.last().copied().unwrap_or(0)) + 1;
        self.replace(&path, id.to_string().as_bytes())?;
        Ok(id)
    }

    fn scan(&self) -> io::Result<Vec<Job>> {
        let mut jobs = Vec::new();
        for id in self.ids()? {
            let owner_is_alive = match open_private(&self.lock_path(id))?.try_lock() {
                Ok(()) => false,
                Err(TryLockError::WouldBlock) => true,
                Err(TryLockError::Error(err)) => return Err(err),
            };
            let job = fs::read(self.job_path(id))
                .ok()
                .and_then(|text| serde_json::from_slice::<Job>(&text).ok());
            match (owner_is_alive, job) {
                (true, Some(job)) => jobs.push(job),
                // Alive but unreadable: count it, so nothing overlaps it.
                (true, None) => jobs.push(Job {
                    id,
                    state: State::Running,
                    label: "unknown".into(),
                    project: "unknown".into(),
                    queued_at_ms: 0,
                    started_at_ms: None,
                    command: None,
                    typical_ms: None,
                    passed_ms: 0,
                }),
                (false, Some(mut job)) if is_running(job.command.as_ref()) => {
                    job.state = State::Orphaned;
                    jobs.push(job);
                }
                (false, _) => self.remove(id),
            }
        }
        Ok(jobs)
    }

    fn write(&self, job: &Job) -> io::Result<()> {
        self.replace(&self.job_path(job.id), &serde_json::to_vec(job)?)
    }

    /// Replaces a file in one step, so a crash never leaves half of it.
    fn replace(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
        let temporary = self.dir.join("write.tmp");
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(contents)?;
        fs::rename(temporary, path)
    }

    fn remove(&self, id: u64) {
        // The description goes first: a lock file alone is cleaned up later.
        let _ = fs::remove_file(self.job_path(id));
        let _ = fs::remove_file(self.lock_path(id));
    }

    fn lock_path(&self, id: u64) -> PathBuf {
        self.dir.join(format!("{id}.lock"))
    }

    fn job_path(&self, id: u64) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }
}

/// A place in the queue. Dropping it gives the place up.
#[derive(Debug)]
pub struct Ticket {
    queue: Queue,
    job: Job,
    _lock: File,
}

impl Ticket {
    pub fn job(&self) -> &Job {
        &self.job
    }

    /// Starts the job if it is its turn, otherwise says why not and who is in
    /// the way.
    pub fn try_start(
        &mut self,
        slots: usize,
        memory_is_low: impl FnOnce() -> bool,
    ) -> io::Result<Result<(), (Wait, Vec<Job>)>> {
        let _guard = self.queue.guard()?;
        let mut others = self.queue.scan()?;
        // Jobs that pass us note it in our file.
        if let Some(saved) = others.iter().find(|job| job.id == self.job.id) {
            self.job.passed_ms = saved.passed_ms;
        }
        others.retain(|job| job.id != self.job.id);
        let place = self.job.place();
        let waiting_ahead = |job: &Job| job.state == State::Waiting && job.place() < place;
        let ahead = others.iter().filter(|job| waiting_ahead(job)).count();
        let running = others
            .iter()
            .filter(|job| job.state != State::Waiting)
            .count();
        if let Some(wait) = admit(running, ahead, slots, memory_is_low) {
            others.retain(|job| job.state != State::Waiting || waiting_ahead(job));
            return Ok(Err((wait, others)));
        }
        self.mark_started()?;
        let passed = others
            .iter_mut()
            .filter(|job| job.state == State::Waiting && job.id < self.job.id);
        for job in passed {
            job.passed_ms += self.job.typical_ms.unwrap_or(0);
            self.queue.write(job)?;
        }
        Ok(Ok(()))
    }

    /// Starts the job whatever else is running. Used by observe mode.
    pub fn start_now(&mut self) -> io::Result<()> {
        let _guard = self.queue.guard()?;
        self.mark_started()
    }

    /// Remembers the command, so it still counts if `oriv-layer` is killed.
    pub fn set_command(&mut self, pid: u32) -> io::Result<()> {
        self.job.command = process::find(pid)?;
        let _guard = self.queue.guard()?;
        self.queue.write(&self.job)
    }

    fn mark_started(&mut self) -> io::Result<()> {
        self.job.state = State::Running;
        self.job.started_at_ms = Some(now_ms());
        self.queue.write(&self.job)
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        // Without the guard the files stay, and the next scan removes them.
        if let Ok(_guard) = self.queue.guard() {
            self.queue.remove(self.job.id);
        }
    }
}

/// The middle of the latest successful runs, from the same project if it has
/// any. Failed runs often stop early, so they say little.
fn typical_ms(history: &[Finished], label: &str, project: &str) -> Option<u64> {
    let runs = |same_project: bool| {
        let mut times: Vec<u64> = history
            .iter()
            .rev()
            .filter(|run| run.label == label && run.exit_code == 0)
            .filter(|run| !same_project || run.project == project)
            .take(TYPICAL_RUNS)
            .map(|run| run.ran_ms)
            .collect();
        times.sort_unstable();
        times.get(times.len() / 2).copied()
    };
    runs(true).or_else(|| runs(false))
}

/// If `ps` cannot be asked, assume the command is alive: waiting is safer than
/// overlapping.
fn is_running(command: Option<&ProcessId>) -> bool {
    command
        .is_some_and(|id| alive(std::slice::from_ref(id)).map_or(true, |living| !living.is_empty()))
}

fn open_private(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| elapsed.as_millis().try_into().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    struct Scratch(Queue);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!(
                "oriv-queue-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            Self(Queue::open(std::env::temp_dir().join(name)).expect("open queue"))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0.dir);
        }
    }

    fn start(ticket: &mut Ticket, slots: usize) -> Result<(), Wait> {
        ticket
            .try_start(slots, || false)
            .expect("try_start")
            .map_err(|(wait, _)| wait)
    }

    #[test]
    fn jobs_start_in_the_order_they_arrived() {
        let scratch = Scratch::new();
        let mut first = scratch.0.join("a", "p").unwrap();
        let mut second = scratch.0.join("b", "p").unwrap();
        let mut third = scratch.0.join("c", "p").unwrap();
        assert_eq!(start(&mut third, 1), Err(Wait::BehindOthers(2)));
        assert_eq!(start(&mut first, 1), Ok(()));
        assert_eq!(start(&mut second, 1), Err(Wait::SlotsBusy));
        drop(first);
        assert_eq!(start(&mut third, 1), Err(Wait::BehindOthers(1)));
        assert_eq!(start(&mut second, 1), Ok(()));
        drop(second);
        assert_eq!(start(&mut third, 1), Ok(()));
        drop(third);
        assert_eq!(scratch.0.jobs().unwrap(), []);
    }

    fn finished(label: &str, project: &str, ran_ms: u64, exit_code: u8) -> Finished {
        Finished {
            at_ms: 0,
            label: label.into(),
            project: project.into(),
            waited_ms: 0,
            ran_ms,
            exit_code,
            observed: false,
            was_blocked: false,
            fewest_cores: None,
            short_of_cores_ms: 0,
        }
    }

    #[test]
    fn quick_jobs_go_first_until_a_longer_one_has_waited_enough() {
        let scratch = Scratch::new();
        let minutes = |count: u64| count * 60_000;
        for (label, ran_ms) in [("quick", minutes(2)), ("long", minutes(30))] {
            scratch.0.record(&finished(label, "p", ran_ms, 0)).unwrap();
        }
        let mut running = scratch.0.join("long", "p").unwrap();
        assert_eq!(start(&mut running, 1), Ok(()));
        let mut long = scratch.0.join("long", "p").unwrap();
        let mut unknown = scratch.0.join("never seen", "p").unwrap();
        let mut quick: Vec<Ticket> = (0..6)
            .map(|_| scratch.0.join("quick", "p").unwrap())
            .collect();
        let mut last = quick.pop().unwrap();

        // Nobody interrupts a running job.
        assert_eq!(start(&mut quick[0], 1), Err(Wait::SlotsBusy));
        drop(running);
        assert_eq!(start(&mut quick[1], 1), Err(Wait::BehindOthers(1)));
        for mut job in quick {
            assert!(matches!(start(&mut long, 1), Err(Wait::BehindOthers(_))));
            assert_eq!(start(&mut job, 1), Ok(()));
        }

        // Five quick jobs took ten minutes, so now the longer ones go.
        assert_eq!(start(&mut last, 1), Err(Wait::BehindOthers(2)));
        assert_eq!(start(&mut unknown, 1), Err(Wait::BehindOthers(1)));
        assert_eq!(start(&mut long, 1), Ok(()));
        drop(long);
        assert_eq!(start(&mut last, 1), Err(Wait::BehindOthers(1)));
        assert_eq!(start(&mut unknown, 1), Ok(()));
        drop(unknown);
        assert_eq!(start(&mut last, 1), Ok(()));
    }

    #[test]
    fn usual_time_comes_from_successful_runs_in_the_same_project() {
        let history = [
            finished("test", "a", 10, 0),
            finished("test", "a", 900, 0),
            finished("test", "a", 30, 0),
            finished("test", "a", 1, 1),
            finished("test", "b", 5_000, 0),
            finished("broken", "a", 1, 1),
        ];
        assert_eq!(typical_ms(&history, "test", "a"), Some(30));
        assert_eq!(typical_ms(&history, "test", "b"), Some(5_000));
        assert_eq!(typical_ms(&history, "test", "new"), Some(900));
        assert_eq!(typical_ms(&history, "broken", "a"), None);
        assert_eq!(typical_ms(&history, "other", "a"), None);
    }

    #[test]
    fn reads_jobs_written_by_an_older_version() {
        let old = r#"{"id":1,"state":"waiting","label":"a","project":"p",
            "queued_at_ms":1,"started_at_ms":null,"command":null}"#;
        let job: Job = serde_json::from_str(old).unwrap();
        assert_eq!((job.typical_ms, job.passed_ms), (None, 0));
    }

    #[test]
    fn a_dead_owner_frees_its_place_unless_its_command_lives() {
        let scratch = Scratch::new();
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        let orphan = scratch.0.join("orphan", "p").unwrap();
        let mut job = orphan.job.clone();
        job.state = State::Running;
        job.command = process::find(child.id()).unwrap();
        assert!(job.command.is_some());
        drop(orphan);
        // An unlocked ticket on disk is what a killed owner leaves behind.
        fs::write(scratch.0.lock_path(job.id), "").unwrap();
        scratch.0.write(&job).unwrap();

        let mut next = scratch.0.join("next", "p").unwrap();
        assert_eq!(start(&mut next, 1), Err(Wait::SlotsBusy));
        assert_eq!(scratch.0.jobs().unwrap()[0].state, State::Orphaned);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(start(&mut next, 1), Ok(()));
    }

    #[test]
    fn a_reused_process_number_is_not_the_same_process() {
        let mut me = process::find(std::process::id()).unwrap().unwrap();
        assert!(is_running(Some(&me)));
        me.started = "Thu Jan  1 00:00:00 1970".into();
        assert!(!is_running(Some(&me)));
    }

    #[test]
    fn numbers_are_never_reused() {
        let scratch = Scratch::new();
        let first = scratch.0.join("a", "p").unwrap().job.id;
        let second = scratch.0.join("b", "p").unwrap().job.id;
        assert!(second > first);
    }

    #[test]
    fn an_unreadable_live_job_still_counts() {
        let scratch = Scratch::new();
        let damaged = scratch.0.join("a", "p").unwrap();
        fs::write(scratch.0.job_path(damaged.job.id), "{").unwrap();
        let mut next = scratch.0.join("b", "p").unwrap();
        assert_eq!(start(&mut next, 1), Err(Wait::SlotsBusy));
    }

    use std::process::Command;
}
