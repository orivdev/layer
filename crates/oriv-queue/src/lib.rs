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
    /// The longest of its latest runs, whether or not they succeeded.
    #[serde(default)]
    pub longest_ms: Option<u64>,
    /// How much time quick jobs that arrived later have taken from this one.
    #[serde(default)]
    pub passed_ms: u64,
}

impl Job {
    /// Only a job that has been quick every time lately counts. A wrong guess
    /// would hold up others.
    fn is_quick(&self) -> bool {
        self.typical_ms.is_some() && self.longest_ms.is_some_and(|ms| ms <= QUICK_MS)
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
    /// Stopped while it was still waiting, so the command never started.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub never_ran: bool,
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
        let usual = usual(&self.read_history().unwrap_or_default(), label, project);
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
                typical_ms: usual.map(|usual| usual.typical_ms),
                longest_ms: usual.map(|usual| usual.longest_ms),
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
                    longest_ms: None,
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

/// Roughly how long until every one of these jobs is done, one after another.
/// Jobs that never ran before are left out, so it can take longer.
pub fn time_left_ms(jobs: &[Job]) -> u64 {
    let now = now_ms();
    jobs.iter()
        .filter_map(|job| {
            let spent = job
                .started_at_ms
                .map_or(0, |started| now.saturating_sub(started));
            Some(job.typical_ms?.saturating_sub(spent))
        })
        .sum()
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
        // A guess for now, so a second slot sees it too. The end corrects it.
        self.charge_passed_jobs(others, |passed| passed + self.job.typical_ms.unwrap_or(0))?;
        Ok(Ok(()))
    }

    /// Updates the time lost by jobs that arrived earlier and still wait.
    fn charge_passed_jobs(&self, jobs: Vec<Job>, lost: impl Fn(u64) -> u64) -> io::Result<()> {
        for mut job in jobs {
            if job.state == State::Waiting && job.id < self.job.id {
                job.passed_ms = lost(job.passed_ms);
                self.queue.write(&job)?;
            }
        }
        Ok(())
    }

    /// Replaces the guess made at the start with the time really taken. Jobs
    /// that arrived earlier and wait now were also waiting then.
    fn correct_the_charge(&self) -> io::Result<()> {
        let Some(started) = self.job.started_at_ms else {
            return Ok(());
        };
        let guess = self.job.typical_ms.unwrap_or(0);
        let took = now_ms().saturating_sub(started);
        self.charge_passed_jobs(self.queue.scan()?, |passed| {
            passed.saturating_sub(guess) + took
        })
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
            // If this fails, the guess stays, which is close enough.
            let _ = self.correct_the_charge();
            self.queue.remove(self.job.id);
        }
    }
}

/// What earlier runs say about how long a job takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Usual {
    /// The middle of the latest successful runs. Failed runs often stop early,
    /// so they say little here.
    typical_ms: u64,
    /// The longest of the latest runs. A slow failure holds others up as much
    /// as a slow success.
    longest_ms: u64,
}

/// Looks at runs from the same project if any succeeded there, or at all runs.
fn usual(history: &[Finished], label: &str, project: &str) -> Option<Usual> {
    let runs = |same_project: bool| {
        let latest = |succeeded: bool| -> Vec<u64> {
            history
                .iter()
                .rev()
                .filter(|run| run.label == label && !run.never_ran)
                .filter(|run| !succeeded || run.exit_code == 0)
                .filter(|run| !same_project || run.project == project)
                .take(TYPICAL_RUNS)
                .map(|run| run.ran_ms)
                .collect()
        };
        let mut good = latest(true);
        good.sort_unstable();
        Some(Usual {
            typical_ms: *good.get(good.len() / 2)?,
            longest_ms: latest(false).into_iter().max()?,
        })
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
            never_ran: false,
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
            job.job.started_at_ms = Some(now_ms() - minutes(2));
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
        let typical =
            |label, project| usual(&history, label, project).map(|usual| usual.typical_ms);
        assert_eq!(typical("test", "a"), Some(30));
        assert_eq!(typical("test", "b"), Some(5_000));
        assert_eq!(typical("test", "new"), Some(900));
        assert_eq!(typical("broken", "a"), None);
        assert_eq!(typical("other", "a"), None);
    }

    #[test]
    fn a_job_that_was_slow_lately_is_not_quick() {
        let quick = |history: &[Finished]| {
            let scratch = Scratch::new();
            for run in history {
                scratch.0.record(run).unwrap();
            }
            scratch.0.join("test", "p").unwrap().job.is_quick()
        };
        let fast = || finished("test", "p", 30_000, 0);
        let slow = |exit_code| finished("test", "p", QUICK_MS + 1, exit_code);
        assert!(quick(&[fast(), fast()]));
        assert!(!quick(&[fast(), slow(0), fast()]));
        assert!(!quick(&[fast(), slow(1), fast()]), "slow failures count");
        assert!(!quick(&[finished("test", "p", 1, 1)]), "never succeeded");
        let gave_up = Finished {
            never_ran: true,
            ..slow(143)
        };
        assert!(quick(&[fast(), gave_up]), "it never ran");
        // Old slow runs are forgotten.
        let mut later = vec![slow(0)];
        later.extend((0..TYPICAL_RUNS).map(|_| fast()));
        assert!(quick(&later));
    }

    #[test]
    fn a_passed_job_is_charged_for_the_time_really_taken() {
        let scratch = Scratch::new();
        scratch.0.record(&finished("quick", "p", 1_000, 0)).unwrap();
        let mut long = scratch.0.join("long", "p").unwrap();
        let mut quick = scratch.0.join("quick", "p").unwrap();
        let later = scratch.0.join("later", "p").unwrap();
        let passed = |ticket: &Ticket| {
            let jobs = scratch.0.jobs().unwrap();
            let job = jobs.iter().find(|job| job.id == ticket.job.id).unwrap();
            job.passed_ms
        };
        assert_eq!(start(&mut quick, 1), Ok(()));
        assert_eq!(passed(&long), 1_000, "a guess while it runs");
        // It took far longer than usual.
        quick.job.started_at_ms = Some(now_ms() - MAX_PASSED_MS);
        drop(quick);
        assert!(passed(&long) >= MAX_PASSED_MS);
        assert_eq!(passed(&later), 0, "it arrived after the quick job");
        // So the next quick job no longer gets ahead of it.
        let mut next = scratch.0.join("quick", "p").unwrap();
        assert_eq!(start(&mut next, 1), Err(Wait::BehindOthers(1)));
        assert_eq!(start(&mut long, 1), Ok(()));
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
