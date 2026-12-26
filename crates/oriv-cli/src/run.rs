//! `run`: wait for a turn, run the command, and stop what it started if asked.

use std::env;
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use oriv_core::{Host, Wait, usable_cpus};
use oriv_queue::{
    Finished, Job, ProcessId, Queue, State, Ticket, now_ms, process_tree, time_left_ms,
};
use rustix::process::{Pid, Signal, kill_process};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

use crate::view::duration;
use crate::{Config, open_queue};

/// Tells a nested `oriv-layer run` that a job already holds its place.
const JOB_VARIABLE: &str = "ORIV_LAYER_JOB";
/// "Try again later", as in `sysexits.h`.
const EXIT_NOT_OUR_TURN: u8 = 75;
/// How a program that was offered a job says no, even after it has started.
const EXIT_NOT_TAKEN: u8 = 75;
/// The same as `timeout`.
const EXIT_TIME_LIMIT: u8 = 124;

const QUEUE_CHECK: Duration = Duration::from_millis(250);
const EXIT_CHECK: Duration = Duration::from_millis(50);
/// Coding agents give up on silent commands, so say something this often.
const REMINDER: Duration = Duration::from_secs(20);
const HOST_READING_AGE: Duration = Duration::from_secs(10);
/// How long a stopped command gets to clean up before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    label: Option<String>,
    max_wait: Option<Duration>,
    /// Counts only while the command runs, not while it waits.
    time_limit: Option<Duration>,
    observe: bool,
    fail_open: bool,
    command: Vec<OsString>,
}

impl Options {
    pub fn parse(args: &[OsString]) -> Result<Self, String> {
        let split = args
            .iter()
            .position(|arg| arg == "--")
            .ok_or("put `--` before the command")?;
        let command = args[split + 1..].to_vec();
        if command.is_empty() {
            return Err("no command after `--`".into());
        }
        let mut options = Self {
            label: None,
            max_wait: None,
            time_limit: None,
            observe: false,
            fail_open: false,
            command,
        };
        let mut rest = args[..split].iter();
        while let Some(flag) = rest.next() {
            let mut value = || {
                rest.next()
                    .and_then(|value| value.to_str())
                    .ok_or(format!("{} needs a value", flag.display()))
            };
            match flag.to_str() {
                Some("--observe") => options.observe = true,
                Some("--fail-open") => options.fail_open = true,
                Some("--label") => options.label = Some(value()?.into()),
                Some("--max-wait") => {
                    let secs = value()?.parse().map_err(|_| "--max-wait needs seconds")?;
                    options.max_wait = Some(Duration::from_secs(secs));
                }
                Some("--time-limit") => {
                    let secs = value()?
                        .parse()
                        .ok()
                        .filter(|secs| *secs > 0)
                        .ok_or("--time-limit needs seconds")?;
                    options.time_limit = Some(Duration::from_secs(secs));
                }
                _ => return Err(format!("unknown option {}", flag.display())),
            }
        }
        Ok(options)
    }

    /// Only the program's name: arguments can hold secrets, and this is stored.
    fn label(&self) -> String {
        self.label.clone().unwrap_or_else(|| {
            let program = Path::new(&self.command[0]);
            let name = program.file_name().unwrap_or(program.as_os_str());
            name.to_string_lossy().into_owned()
        })
    }
}

pub fn run(options: &Options) -> io::Result<u8> {
    let signals = Signals::watch()?;
    if let Some(code) = offer(options, &signals)? {
        return Ok(code);
    }
    let place = match take_place(options, &signals) {
        Ok(Turn::GaveUp(code)) => return Ok(code),
        Ok(Turn::Ours(place)) => Some(place),
        Ok(Turn::Nested) => None,
        Err(err) if options.fail_open => {
            eprintln!("oriv-layer: {err}; running without the queue");
            None
        }
        Err(err) => return Err(err),
    };
    let Some(mut place) = place else {
        return Ok(match spawn(options, None) {
            Ok(child) => supervise(child, &signals, options.time_limit, || {})?,
            Err(code) => code,
        });
    };

    let started = Instant::now();
    let mut cores = Cores::new(place.logical_cpus);
    let key = job_key(&place.queue, place.ticket.job().id);
    let code = match spawn(options, Some(key)) {
        Ok(child) => {
            // Only matters if we are killed later, so it must not stop the job.
            if let Err(err) = place.ticket.set_command(child.id()) {
                eprintln!("oriv-layer: could not record the command: {err}");
            }
            supervise(child, &signals, options.time_limit, || cores.check())?
        }
        Err(code) => code,
    };

    cores.settle(Instant::now());
    place.finish(code, Some((started.elapsed(), &cores)));
    Ok(code)
}

/// Lets another program run the command, if the settings name one for it. `None`
/// means it did not, for whatever reason, so the command still has to run here.
fn offer(options: &Options, signals: &Signals) -> io::Result<Option<u8>> {
    // Problems with the queue or its settings are reported when we line up.
    let Ok(queue) = open_queue() else {
        return Ok(None);
    };
    let Some(offer) = Config::load(&queue).ok().and_then(|config| config.offer) else {
        return Ok(None);
    };
    // A job inside another one is offered too: agents often wrap a check in a
    // script of their own, which then holds its place for a shorter time.
    if !offer.labels.contains(&options.label()) {
        return Ok(None);
    }
    let child = match Command::new(&offer.to).args(&options.command).spawn() {
        Ok(child) => child,
        Err(err) => {
            eprintln!("oriv-layer: cannot run {}: {err}", offer.to.display());
            return Ok(None);
        }
    };
    let code = supervise(child, signals, options.time_limit, || {})?;
    // Told to stop, even if the program answered with a "no" of its own.
    if let Some(signal) = signals.ever_received() {
        return Ok(Some(signal_code(signal)));
    }
    Ok((code != EXIT_NOT_TAKEN).then_some(code))
}

/// Our turn, with what is needed to give it back.
struct Place {
    queue: Queue,
    ticket: Ticket,
    observed: bool,
    was_blocked: bool,
    logical_cpus: usize,
}

impl Place {
    /// Gives the turn back and saves what happened. Without `ran`, the job was
    /// stopped before its turn came.
    fn finish(self, code: u8, ran: Option<(Duration, &Cores)>) {
        let job = self.ticket.job().clone();
        drop(self.ticket);
        let now = now_ms();
        let entry = Finished {
            at_ms: now,
            waited_ms: job
                .started_at_ms
                .unwrap_or(now)
                .saturating_sub(job.queued_at_ms),
            ran_ms: ran.map_or(0, |(time, _)| millis(time)),
            label: job.label,
            project: job.project,
            exit_code: code,
            observed: self.observed,
            was_blocked: self.was_blocked,
            fewest_cores: ran.and_then(|(_, cores)| cores.fewest),
            short_of_cores_ms: ran.map_or(0, |(_, cores)| millis(cores.short)),
            never_ran: ran.is_none(),
        };
        if let Err(err) = self.queue.record(&entry) {
            eprintln!("oriv-layer: could not save the history: {err}");
        }
    }
}

/// Notes how long a job runs while the system holds cores back.
struct Cores {
    all: usize,
    fewest: Option<usize>,
    short: Duration,
    is_short: bool,
    read: Option<Instant>,
}

impl Cores {
    fn new(all: usize) -> Self {
        Self {
            all,
            fewest: None,
            short: Duration::ZERO,
            is_short: false,
            read: None,
        }
    }

    fn check(&mut self) {
        if self.read.is_none_or(|at| at.elapsed() >= HOST_READING_AGE) {
            self.note(usable_cpus(), Instant::now());
        }
    }

    fn note(&mut self, usable: Option<usize>, now: Instant) {
        self.settle(now);
        self.is_short = usable.is_some_and(|cores| cores < self.all);
        self.fewest = match (self.fewest, usable) {
            (Some(old), Some(new)) => Some(old.min(new)),
            (old, new) => old.or(new),
        };
    }

    /// Counts the time since the last reading, which held until now.
    fn settle(&mut self, now: Instant) {
        if let Some(at) = self.read.replace(now)
            && self.is_short
        {
            self.short += now.saturating_duration_since(at);
        }
    }
}

enum Turn {
    Ours(Box<Place>),
    /// We are part of a job that already has a place.
    Nested,
    GaveUp(u8),
}

fn take_place(options: &Options, signals: &Signals) -> io::Result<Turn> {
    let queue = open_queue()?;
    let config = Config::load(&queue)?;
    if inside_running_job(&queue)? {
        return Ok(Turn::Nested);
    }
    let project = env::current_dir()
        .ok()
        .and_then(|dir| Some(dir.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "unknown".into());
    let ticket = queue.join(&options.label(), &project)?;
    let place = Place {
        observed: options.observe || config.observe,
        queue,
        ticket,
        was_blocked: false,
        logical_cpus: 0,
    };
    wait_for_turn(place, options, &config, signals)
}

fn job_key(queue: &Queue, id: u64) -> OsString {
    let mut key = OsString::from(format!("{id}:"));
    key.push(queue.dir());
    key
}

/// A job that runs `oriv-layer run` again would otherwise wait for itself.
fn inside_running_job(queue: &Queue) -> io::Result<bool> {
    let Some(key) = env::var_os(JOB_VARIABLE) else {
        return Ok(false);
    };
    Ok(queue
        .jobs()?
        .iter()
        .any(|job| job.state != State::Waiting && job_key(queue, job.id) == key))
}

fn wait_for_turn(
    mut place: Place,
    options: &Options,
    config: &Config,
    signals: &Signals,
) -> io::Result<Turn> {
    let arrived = Instant::now();
    let mut host = Host::sample();
    place.logical_cpus = host.logical_cpus;
    let mut host_read = Instant::now();
    let mut last_message: Option<Instant> = None;
    loop {
        if let Some(signal) = signals.received() {
            let code = signal_code(signal);
            place.finish(code, None);
            return Ok(Turn::GaveUp(code));
        }
        if host_read.elapsed() >= HOST_READING_AGE {
            host = Host::sample();
            host_read = Instant::now();
        }
        let slots = config.slots(&host);
        let Err((wait, in_the_way)) = place.ticket.try_start(slots, || host.memory_is_low())?
        else {
            if last_message.is_some() {
                eprintln!(
                    "oriv-layer: our turn after {}",
                    duration(millis(arrived.elapsed()))
                );
            }
            return Ok(Turn::Ours(Box::new(place)));
        };
        place.was_blocked = true;
        if place.observed {
            place.ticket.start_now()?;
            return Ok(Turn::Ours(Box::new(place)));
        }
        let left = options
            .max_wait
            .map(|limit| limit.saturating_sub(arrived.elapsed()));
        if left == Some(Duration::ZERO) {
            eprintln!(
                "oriv-layer: still not our turn after {}, so the command was NOT run",
                duration(millis(arrived.elapsed()))
            );
            place.finish(EXIT_NOT_OUR_TURN, None);
            return Ok(Turn::GaveUp(EXIT_NOT_OUR_TURN));
        }
        if last_message.is_none_or(|at| at.elapsed() >= REMINDER) {
            eprintln!("oriv-layer: {}", explain(wait, &in_the_way));
            last_message = Some(Instant::now());
        }
        thread::sleep(left.unwrap_or(QUEUE_CHECK).min(QUEUE_CHECK));
    }
}

fn explain(wait: Wait, in_the_way: &[Job]) -> String {
    let now = now_ms();
    let running: Vec<String> = in_the_way
        .iter()
        .filter(|job| job.state != State::Waiting)
        .map(|job| {
            let since = job.started_at_ms.unwrap_or(now);
            let time = duration(now.saturating_sub(since));
            format!("{} in {} (#{}, {time})", job.label, job.project, job.id)
        })
        .collect();
    let running = running.join(", ");
    // Short waits need no guess, and unknown jobs give none.
    let left = match time_left_ms(in_the_way) {
        0..60_000 => String::new(),
        ms => format!(", roughly {} to go", duration(ms)),
    };
    match wait {
        Wait::BehindOthers(ahead) if running.is_empty() => {
            format!("waiting behind {ahead} other job(s){left}")
        }
        Wait::BehindOthers(ahead) => {
            format!("waiting behind {ahead} other job(s){left}; running now: {running}")
        }
        Wait::SlotsBusy => format!("waiting, next in line; running now: {running}"),
        Wait::MemoryLow => format!("waiting for free memory; running now: {running}"),
    }
}

/// Starts the command, or gives the exit code a shell would use.
fn spawn(options: &Options, job: Option<OsString>) -> Result<Child, u8> {
    let program = &options.command[0];
    let mut command = Command::new(program);
    command.args(&options.command[1..]);
    if let Some(key) = job {
        command.env(JOB_VARIABLE, key);
    }
    command.spawn().map_err(|err| {
        eprintln!("oriv-layer: cannot run {}: {err}", program.display());
        if err.kind() == io::ErrorKind::NotFound {
            127
        } else {
            126
        }
    })
}

/// Waits for the command, calling `meanwhile` often, and gives its exit code.
/// If we are told to stop or its time is up, stops everything it started.
fn supervise(
    mut child: Child,
    signals: &Signals,
    time_limit: Option<Duration>,
    mut meanwhile: impl FnMut(),
) -> io::Result<u8> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(exit_code(status));
        }
        if let Some(signal) = signals.received() {
            return stop(child, signal, signals).map(exit_code);
        }
        if let Some(limit) = time_limit.filter(|limit| started.elapsed() >= *limit) {
            eprintln!(
                "oriv-layer: stopped after running for {}, its time limit (waiting did not count)",
                duration(millis(limit))
            );
            stop(child, SIGTERM, signals)?;
            return Ok(EXIT_TIME_LIMIT);
        }
        meanwhile();
        thread::sleep(EXIT_CHECK);
    }
}

fn stop(mut child: Child, signal: i32, signals: &Signals) -> io::Result<ExitStatus> {
    let mut left = process_tree(child.id()).unwrap_or_default();
    // Ctrl-C in a terminal already reached the command; a second one would make
    // many tools skip their own cleanup.
    if !(signal == SIGINT && io::stdin().is_terminal()) {
        send(&left, signal);
    }
    signals.clear();
    let deadline = Instant::now() + STOP_GRACE;
    let mut status = None;
    loop {
        if status.is_none() {
            status = child.try_wait()?;
        }
        left = oriv_queue::alive(&left).unwrap_or_default();
        if let Some(status) = status
            && left.is_empty()
        {
            return Ok(status);
        }
        if Instant::now() >= deadline || signals.received().is_some() {
            for id in &left {
                deliver(id, Signal::KILL);
            }
            if let Some(status) = status {
                return Ok(status);
            }
            child.kill()?;
            return child.wait();
        }
        thread::sleep(EXIT_CHECK * 2);
    }
}

fn send(processes: &[ProcessId], signal: i32) {
    let signal = match signal {
        SIGINT => Signal::INT,
        SIGHUP => Signal::HUP,
        _ => Signal::TERM,
    };
    for id in processes {
        deliver(id, signal);
    }
}

fn deliver(id: &ProcessId, signal: Signal) {
    if let Some(pid) = i32::try_from(id.pid).ok().and_then(Pid::from_raw) {
        // It may have ended a moment ago, which is what we want anyway.
        let _ = kill_process(pid, signal);
    }
}

fn exit_code(status: ExitStatus) -> u8 {
    match (status.code(), status.signal()) {
        (Some(code), _) => u8::try_from(code).unwrap_or(1),
        (None, Some(signal)) => signal_code(signal),
        (None, None) => 1,
    }
}

fn signal_code(signal: i32) -> u8 {
    u8::try_from(128 + signal).unwrap_or(1)
}

fn millis(time: Duration) -> u64 {
    time.as_millis().try_into().unwrap_or(u64::MAX)
}

/// The last stop signal we got, if any.
struct Signals {
    last: Arc<AtomicUsize>,
    /// Unlike `last`, never cleared.
    ever: Arc<AtomicUsize>,
}

impl Signals {
    fn watch() -> io::Result<Self> {
        let signals = Self {
            last: Arc::default(),
            ever: Arc::default(),
        };
        for signal in [SIGINT, SIGTERM, SIGHUP] {
            let value = usize::try_from(signal).map_err(io::Error::other)?;
            for seen in [&signals.last, &signals.ever] {
                signal_hook::flag::register_usize(signal, Arc::clone(seen), value)?;
            }
        }
        Ok(signals)
    }

    fn received(&self) -> Option<i32> {
        Self::read(&self.last)
    }

    /// Any signal since the start, also one that was already passed on.
    fn ever_received(&self) -> Option<i32> {
        Self::read(&self.ever)
    }

    fn read(seen: &AtomicUsize) -> Option<i32> {
        match seen.load(Ordering::SeqCst) {
            0 => None,
            signal => i32::try_from(signal).ok(),
        }
    }

    fn clear(&self) {
        self.last.store(0, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Options, String> {
        let args: Vec<OsString> = line.split_whitespace().map(OsString::from).collect();
        Options::parse(&args)
    }

    #[test]
    fn reads_options_before_the_dashes_only() {
        let options = parse("--label build --max-wait 5 --time-limit 9 -- make --observe").unwrap();
        assert_eq!(options.time_limit, Some(Duration::from_secs(9)));
        assert_eq!(options.label(), "build");
        assert_eq!(options.max_wait, Some(Duration::from_secs(5)));
        assert!(!options.observe);
        assert_eq!(options.command, ["make", "--observe"]);
        for bad in [
            "make",
            "--",
            "--nope -- make",
            "--max-wait x -- make",
            "--time-limit 0 -- make",
            "--label -- make",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn counts_only_time_short_of_cores() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut cores = Cores::new(10);
        cores.note(Some(10), at(0));
        cores.note(Some(4), at(10));
        cores.note(Some(6), at(20));
        cores.note(Some(10), at(30));
        cores.settle(at(35));
        assert_eq!(cores.short, Duration::from_secs(20));
        assert_eq!(cores.fewest, Some(4));

        let mut unknown = Cores::new(10);
        unknown.note(None, at(0));
        unknown.settle(at(10));
        assert_eq!((unknown.short, unknown.fewest), (Duration::ZERO, None));
    }

    #[test]
    fn default_label_leaves_out_arguments() {
        let options = parse("-- /usr/bin/env TOKEN=secret make").unwrap();
        assert_eq!(options.label(), "env");
    }
}
