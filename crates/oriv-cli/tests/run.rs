//! Runs the real program, including killing it at bad moments.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

struct Bench(PathBuf);

impl Bench {
    /// One slot, whatever machine the tests run on.
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "oriv-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(dir.join("home")).unwrap();
        let bench = Self(dir);
        bench.config(r#"{"slots": 1}"#);
        bench
    }

    fn config(&self, text: &str) {
        fs::write(self.0.join("home/config.json"), text).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_oriv-layer"));
        command
            .args(args)
            .current_dir(&self.0)
            .env("ORIV_LAYER_HOME", self.0.join("home"))
            .env_remove("ORIV_LAYER_JOB")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn shell(&self, script: &str) -> Child {
        self.command(&["run", "--", "sh", "-c", script])
            .spawn()
            .unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn exists(path: &Path) -> impl FnMut() -> bool {
    let path = path.to_owned();
    move || path.exists()
}

fn kill(signal: &str, pid: u32) {
    let status = Command::new("kill")
        .args([signal, &pid.to_string()])
        .status();
    assert!(status.unwrap().success());
}

fn is_alive(pid: &str) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    !state.is_empty() && !state.starts_with('Z')
}

#[test]
fn many_jobs_at_once_never_overlap() {
    let bench = Bench::new();
    // `mkdir` fails if another job is inside.
    let script =
        "mkdir inside || { touch overlap; exit 9; }; sleep 0.02; rmdir inside; echo x >> done";
    let jobs: Vec<Child> = (0..12).map(|_| bench.shell(script)).collect();
    for mut job in jobs {
        assert!(job.wait().unwrap().success());
    }
    assert!(!bench.path("overlap").exists());
    assert_eq!(
        fs::read_to_string(bench.path("done"))
            .unwrap()
            .lines()
            .count(),
        12
    );
    let report = String::from_utf8(bench.run(&["report"]).stdout).unwrap();
    assert!(report.contains("Jobs finished:        12"), "{report}");
}

#[test]
fn passes_output_and_exit_codes_through() {
    let bench = Bench::new();
    let out = bench.run(&["run", "--", "sh", "-c", "echo hello; exit 7"]);
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(out.stdout, b"hello\n");
    assert_eq!(out.stderr, b"", "quiet when there is no wait");
    let killed = bench.run(&["run", "--", "sh", "-c", "kill -TERM $$"]);
    assert_eq!(killed.status.code(), Some(128 + 15));
    let missing = bench.run(&["run", "--", "no-such-program-here"]);
    assert_eq!(missing.status.code(), Some(127));
}

#[test]
fn a_killed_wrapper_keeps_its_place_until_its_command_ends() {
    let bench = Bench::new();
    let mut first = bench.shell("echo $$ > pid; exec sleep 60");
    // The place is recorded just after the command starts.
    until("the command to be recorded", || {
        let json = String::from_utf8(bench.run(&["status", "--json"]).stdout).unwrap();
        json.contains("\"started\"")
    });
    until("the pid", exists(&bench.path("pid")));
    first.kill().unwrap();
    first.wait().unwrap();

    let blocked = bench.run(&["run", "--max-wait", "1", "--", "touch", "ran"]);
    assert_eq!(blocked.status.code(), Some(75));
    assert!(!bench.path("ran").exists());

    let pid = fs::read_to_string(bench.path("pid")).unwrap();
    kill("-KILL", pid.trim().parse().unwrap());
    assert!(bench.run(&["run", "--", "touch", "ran"]).status.success());
    assert!(bench.path("ran").exists());
}

#[test]
fn a_killed_waiter_does_not_block_the_next_one() {
    let bench = Bench::new();
    let mut running = bench.shell("touch started; until [ -e go ]; do sleep 0.05; done");
    until("the first job", exists(&bench.path("started")));
    let mut waiter = bench.shell("touch waiter-ran");
    let mut byte = [0];
    waiter
        .stderr
        .as_mut()
        .unwrap()
        .read_exact(&mut byte)
        .unwrap();
    waiter.kill().unwrap();
    waiter.wait().unwrap();
    let mut next = bench.shell("touch next-ran");
    fs::write(bench.path("go"), "").unwrap();
    assert!(running.wait().unwrap().success());
    assert!(next.wait().unwrap().success());
    assert!(bench.path("next-ran").exists());
    assert!(!bench.path("waiter-ran").exists());
}

#[test]
fn stopping_the_wrapper_stops_everything_it_started() {
    let bench = Bench::new();
    let mut job = bench.shell("sh -c 'echo $$ > inner; sleep 60; true' & wait");
    until("the inner process", || {
        fs::read_to_string(bench.path("inner")).is_ok_and(|pid| pid.ends_with('\n'))
    });
    let asked = Instant::now();
    kill("-TERM", job.id());
    assert_eq!(job.wait().unwrap().code(), Some(128 + 15));
    // Asked to stop, not killed when the 10 second grace period ran out.
    assert!(asked.elapsed() < Duration::from_secs(5));
    let inner = fs::read_to_string(bench.path("inner")).unwrap();
    assert!(!is_alive(inner.trim()));
}

#[test]
fn a_command_that_ignores_stop_is_killed_on_the_second_signal() {
    let bench = Bench::new();
    let mut job = bench.shell("trap '' TERM; touch ready; while :; do sleep 0.1; done");
    until("the trap", exists(&bench.path("ready")));
    kill("-TERM", job.id());
    thread::sleep(Duration::from_millis(500));
    assert!(
        job.try_wait().unwrap().is_none(),
        "still in its grace period"
    );
    kill("-TERM", job.id());
    assert_eq!(job.wait().unwrap().code(), Some(128 + 9));
}

#[test]
fn a_time_limit_counts_running_but_not_waiting() {
    let bench = Bench::new();
    let mut running = bench.shell("touch started; until [ -e go ]; do sleep 0.05; done");
    until("the first job", exists(&bench.path("started")));
    let limited = |script| {
        bench
            .command(&["run", "--time-limit", "2", "--", "sh", "-c", script])
            .spawn()
            .unwrap()
    };
    let quick = limited("touch quick-ran");
    let slow = limited("touch slow-ran; sleep 60");
    // Longer than the limit, all of it spent waiting.
    thread::sleep(Duration::from_secs(3));
    fs::write(bench.path("go"), "").unwrap();
    assert!(running.wait().unwrap().success());
    assert!(quick.wait_with_output().unwrap().status.success());
    let slow = slow.wait_with_output().unwrap();
    assert!(bench.path("slow-ran").exists());
    assert_eq!(slow.status.code(), Some(124));
    let said = String::from_utf8(slow.stderr).unwrap();
    assert!(said.contains("its time limit"), "{said}");
}

#[test]
fn a_job_stopped_while_waiting_is_recorded() {
    let bench = Bench::new();
    let mut running = bench.shell("touch started; until [ -e go ]; do sleep 0.05; done");
    until("the first job", exists(&bench.path("started")));
    let mut waiter = bench.shell("touch waiter-ran");
    let mut byte = [0];
    waiter
        .stderr
        .as_mut()
        .unwrap()
        .read_exact(&mut byte)
        .unwrap();
    kill("-TERM", waiter.id());
    assert_eq!(waiter.wait().unwrap().code(), Some(128 + 15));
    fs::write(bench.path("go"), "").unwrap();
    running.wait().unwrap();
    assert!(!bench.path("waiter-ran").exists());
    let report = String::from_utf8(bench.run(&["report"]).stdout).unwrap();
    assert!(report.contains("Jobs finished:        1"), "{report}");
    assert!(report.contains("Stopped while waiting: 1"), "{report}");
}

#[test]
fn a_job_can_call_oriv_layer_again() {
    let bench = Bench::new();
    let program = env!("CARGO_BIN_EXE_oriv-layer");
    let script = format!("'{program}' run --max-wait 2 -- touch nested");
    assert!(
        bench
            .run(&["run", "--", "sh", "-c", &script])
            .status
            .success()
    );
    assert!(bench.path("nested").exists());
}

#[test]
fn observe_mode_never_waits_but_records_the_clash() {
    let bench = Bench::new();
    let mut running = bench.shell("touch started; until [ -e go ]; do sleep 0.05; done");
    until("the first job", exists(&bench.path("started")));
    let out = bench.run(&["run", "--observe", "--", "true"]);
    assert!(out.status.success());
    let report = String::from_utf8(bench.run(&["report"]).stdout).unwrap();
    assert!(report.contains("Arrived while busy:   1"), "{report}");
    assert!(report.contains("Total time waited:    0s"), "{report}");
    fs::write(bench.path("go"), "").unwrap();
    running.wait().unwrap();
}

#[test]
fn a_broken_config_stops_the_run_instead_of_guessing() {
    let bench = Bench::new();
    for bad in [r#"{"slots": 0}"#, r#"{"slot": 2}"#, "slots=2"] {
        bench.config(bad);
        let out = bench.run(&["run", "--", "touch", "ran"]);
        assert_eq!(out.status.code(), Some(70), "{bad}");
    }
    assert!(!bench.path("ran").exists());
}

#[test]
fn two_slots_let_two_jobs_overlap() {
    let bench = Bench::new();
    bench.config(r#"{"slots": 2}"#);
    let host = String::from_utf8(bench.run(&["status"]).stdout).unwrap();
    if host.contains("(low)") {
        return; // The second job is meant to wait on a machine this full.
    }
    // Each job finishes only once it has seen the other.
    let mut a = bench.shell("touch a; until [ -e b ]; do sleep 0.05; done");
    let mut b = bench.shell("touch b; until [ -e a ]; do sleep 0.05; done");
    assert!(a.wait().unwrap().success());
    assert!(b.wait().unwrap().success());
}

#[test]
fn fail_open_runs_the_command_when_the_queue_is_broken() {
    let bench = Bench::new();
    bench.config("broken");
    let out = bench.run(&["run", "--fail-open", "--", "sh", "-c", "exit 3"]);
    assert_eq!(out.status.code(), Some(3));
}

#[test]
fn observe_in_the_config_applies_to_every_job() {
    let bench = Bench::new();
    let mut running = bench.shell("touch started; until [ -e go ]; do sleep 0.05; done");
    until("the first job", exists(&bench.path("started")));
    bench.config(r#"{"slots": 1, "observe": true}"#);
    assert!(bench.run(&["run", "--", "true"]).status.success());
    fs::write(bench.path("go"), "").unwrap();
    running.wait().unwrap();
}

/// Offers jobs labelled `check` to a script with this text.
fn offering(script: &str) -> Bench {
    let bench = Bench::new();
    let path = bench.path("taker");
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    bench.config(&format!(
        r#"{{"slots": 1, "offer": {{"to": "{}", "labels": ["check"]}}}}"#,
        path.display()
    ));
    bench
}

#[test]
fn a_taken_offer_skips_the_line_and_does_not_run_here() {
    let bench = offering(r#"echo "took $*"; exit 3"#);
    let mut running = bench.shell("touch started; until [ -e go ]; do sleep 0.05; done");
    until("the first job", exists(&bench.path("started")));
    let out = bench.run(&["run", "--label", "check", "--", "touch", "ran here"]);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(out.stdout, b"took touch ran here\n");
    assert!(!bench.path("ran here").exists());
    fs::write(bench.path("go"), "").unwrap();
    running.wait().unwrap();
}

#[test]
fn a_job_nobody_takes_runs_here() {
    let bench = offering("touch asked; exit 75");
    let run = |label: &str| bench.run(&["run", "--label", label, "--", "sh", "-c", "exit 4"]);
    assert_eq!(run("other").status.code(), Some(4));
    assert!(!bench.path("asked").exists(), "only named jobs are offered");
    assert_eq!(run("check").status.code(), Some(4));
    assert!(bench.path("asked").exists());
    fs::remove_file(bench.path("taker")).unwrap();
    assert_eq!(run("check").status.code(), Some(4));
}

#[test]
fn a_job_inside_another_one_is_offered_too() {
    let program = env!("CARGO_BIN_EXE_oriv-layer");
    let inner = format!("'{program}' run --max-wait 2 --label check -- touch ran; exit $?");
    let bench = offering("touch asked; exit 6");
    let run = || bench.run(&["run", "--", "sh", "-c", &inner]).status.code();
    assert_eq!(run(), Some(6));
    assert!(bench.path("asked").exists());
    assert!(!bench.path("ran").exists());
    // Refused, it runs under the outer job's place instead of waiting for it.
    fs::write(bench.path("taker"), "#!/bin/sh\nexit 75\n").unwrap();
    assert_eq!(run(), Some(0));
    assert!(bench.path("ran").exists());
}

#[test]
fn stopping_an_offered_job_does_not_start_it_here() {
    let bench = offering("trap 'exit 75' TERM; touch asked; while :; do sleep 0.05; done");
    let mut job = bench
        .command(&["run", "--label", "check", "--", "touch", "ran"])
        .spawn()
        .unwrap();
    until("the offer", exists(&bench.path("asked")));
    kill("-TERM", job.id());
    assert_eq!(job.wait().unwrap().code(), Some(128 + 15));
    assert!(!bench.path("ran").exists());
}

#[test]
fn the_hook_changes_a_command_into_one_that_still_works() {
    let bench = Bench::new();
    // A stand-in for a heavy tool, reached through a script.
    fs::write(
        bench.path("fake.sh"),
        "#!/bin/sh\necho \"ran $1\"; exit 4; go build\n",
    )
    .unwrap();
    let folder = bench.0.to_str().unwrap();
    let ask = |command: &str| {
        let input = format!(
            r#"{{"tool_name":"Bash","cwd":"{folder}","tool_input":{{"command":"{command}"}}}}"#
        );
        let mut hook = bench
            .command(&["hook", "claude"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        hook.stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = hook.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(ask("git status"), "");
    let answer: serde_json::Value = serde_json::from_str(&ask("X=1 sh fake.sh 'a  b'")).unwrap();
    let changed = answer["hookSpecificOutput"]["updatedInput"]["command"]
        .as_str()
        .unwrap();
    assert!(
        changed.contains("--label fake.sh -- sh fake.sh"),
        "{changed}"
    );
    let out = Command::new("sh")
        .args(["-c", changed])
        .current_dir(&bench.0)
        .env("ORIV_LAYER_HOME", bench.path("home"))
        .output()
        .unwrap();
    assert_eq!(out.stdout, b"ran a  b\n");
    assert_eq!(out.status.code(), Some(4));

    bench.config("broken");
    assert_eq!(
        ask("go build"),
        "",
        "a broken setup must not touch commands"
    );
}
