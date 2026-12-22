//! Host readings and the rule that decides when a heavy job may start.

use std::env;
use std::fs;
use std::process::Command;
use std::thread;

use serde::Serialize;

/// Below this much available memory, a second heavy job has to wait.
const LOW_MEMORY_MIB: u64 = 4_096;

/// What this machine looks like right now. A reading that failed is `None`,
/// never a guess.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Host {
    pub os: String,
    pub arch: String,
    pub logical_cpus: usize,
    /// See [`usable_cpus`].
    pub usable_cpus: Option<usize>,
    pub total_memory_mib: Option<u64>,
    pub available_memory_mib: Option<u64>,
    /// The operating system itself reports memory pressure (macOS only).
    pub under_memory_pressure: bool,
    pub on_battery: bool,
}

impl Host {
    pub fn sample() -> Self {
        let mut host = Self {
            os: env::consts::OS.into(),
            arch: env::consts::ARCH.into(),
            logical_cpus: thread::available_parallelism().map_or(1, usize::from),
            usable_cpus: usable_cpus(),
            total_memory_mib: None,
            available_memory_mib: None,
            under_memory_pressure: false,
            on_battery: false,
        };
        if cfg!(target_os = "macos") {
            host.total_memory_mib = sysctl("hw.memsize").map(|bytes| bytes / 1_048_576);
            host.under_memory_pressure =
                sysctl("kern.memorystatus_vm_pressure_level").is_some_and(|level| level > 1);
            host.available_memory_mib =
                output("/usr/bin/vm_stat", &[]).and_then(|text| parse_vm_stat(&text));
            host.on_battery = output("/usr/bin/pmset", &["-g", "batt"])
                .is_some_and(|text| text.contains("'Battery Power'"));
        } else if let Ok(text) = fs::read_to_string("/proc/meminfo") {
            host.total_memory_mib = parse_meminfo(&text, "MemTotal:");
            host.available_memory_mib = parse_meminfo(&text, "MemAvailable:");
        }
        host
    }

    /// True when a second heavy job should not start. An unknown reading counts
    /// as low, because the only cost is a wait.
    pub fn memory_is_low(&self) -> bool {
        self.under_memory_pressure
            || self
                .available_memory_mib
                .is_none_or(|mib| mib < LOW_MEMORY_MIB)
    }

    /// How many heavy jobs may run at once when the user has not set a number.
    pub fn default_slots(&self) -> usize {
        let roomy = self.total_memory_mib.is_some_and(|mib| mib >= 32_768);
        if roomy && self.logical_cpus >= 10 && !self.on_battery {
            2
        } else {
            1
        }
    }
}

/// How many cores macOS lets programs use right now. It drops when the machine
/// is hot. Other systems do not report it.
pub fn usable_cpus() -> Option<usize> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    sysctl("kern.sched_recommended_cores").and_then(count_cores)
}

/// macOS gives a number with one bit set for each core.
fn count_cores(mask: u64) -> Option<usize> {
    usize::try_from(mask.count_ones())
        .ok()
        .filter(|count| *count > 0)
}

/// Why a job is waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    BehindOthers(usize),
    SlotsBusy,
    MemoryLow,
}

/// Decides whether a job may start. `None` means go.
///
/// With nothing running, the first job in line always starts, so the queue can
/// never stall because of something outside it.
pub fn admit(
    running: usize,
    ahead: usize,
    slots: usize,
    memory_is_low: impl FnOnce() -> bool,
) -> Option<Wait> {
    if ahead > 0 {
        Some(Wait::BehindOthers(ahead))
    } else if running == 0 {
        None
    } else if running >= slots {
        Some(Wait::SlotsBusy)
    } else if memory_is_low() {
        Some(Wait::MemoryLow)
    } else {
        None
    }
}

fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn sysctl(name: &str) -> Option<u64> {
    output("/usr/sbin/sysctl", &["-n", name])?
        .trim()
        .parse()
        .ok()
}

/// Memory macOS can hand out without swapping: free, speculative, inactive and
/// purgeable pages. Inactive pages may need compressing, so this is optimistic;
/// the pressure level covers the case where it is wrong.
fn parse_vm_stat(text: &str) -> Option<u64> {
    let page_size: u64 = text
        .split("page size of ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let pages = |name: &str| -> Option<u64> {
        text.lines()
            .find_map(|line| line.strip_prefix(name))?
            .trim()
            .trim_end_matches('.')
            .parse()
            .ok()
    };
    let total = pages("Pages free:")?
        + pages("Pages speculative:")?
        + pages("Pages inactive:")?
        + pages("Pages purgeable:")?;
    Some(total * page_size / 1_048_576)
}

fn parse_meminfo(text: &str, name: &str) -> Option<u64> {
    let kib: u64 = text
        .lines()
        .find_map(|line| line.strip_prefix(name))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some(kib / 1_024)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(total: u64, available: Option<u64>, cpus: usize) -> Host {
        Host {
            os: "macos".into(),
            arch: "aarch64".into(),
            logical_cpus: cpus,
            usable_cpus: Some(cpus),
            total_memory_mib: Some(total),
            available_memory_mib: available,
            under_memory_pressure: false,
            on_battery: false,
        }
    }

    #[test]
    fn small_or_unplugged_machines_run_one_heavy_job() {
        assert_eq!(host(16_384, Some(9_000), 10).default_slots(), 1);
        let mut big = host(36_864, Some(20_000), 14);
        assert_eq!(big.default_slots(), 2);
        big.on_battery = true;
        assert_eq!(big.default_slots(), 1);
    }

    #[test]
    fn unknown_memory_counts_as_low() {
        assert!(host(36_864, None, 14).memory_is_low());
        assert!(host(36_864, Some(1_000), 14).memory_is_low());
        assert!(!host(36_864, Some(20_000), 14).memory_is_low());
    }

    #[test]
    fn admission_keeps_order_and_never_stalls() {
        assert_eq!(admit(0, 0, 1, || true), None);
        assert_eq!(admit(0, 2, 1, || false), Some(Wait::BehindOthers(2)));
        assert_eq!(admit(1, 0, 1, || false), Some(Wait::SlotsBusy));
        assert_eq!(admit(1, 0, 2, || true), Some(Wait::MemoryLow));
        assert_eq!(admit(1, 0, 2, || false), None);
    }

    #[test]
    fn parses_memory_readings() {
        let vm = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
                  Pages free:                    64.\n\
                  Pages active:                 999.\n\
                  Pages inactive:                64.\n\
                  Pages speculative:             64.\n\
                  Pages purgeable:               64.\n";
        assert_eq!(parse_vm_stat(vm), Some(4));
        assert_eq!(parse_vm_stat("nonsense"), None);
        let mem = "MemTotal:       2048 kB\nMemAvailable:   1024 kB\n";
        assert_eq!(parse_meminfo(mem, "MemAvailable:"), Some(1));
    }

    #[test]
    fn counts_the_cores_in_use() {
        assert_eq!(count_cores(0b11_1111_1111), Some(10));
        assert_eq!(count_cores(0b00_1001_1111), Some(6));
        assert_eq!(count_cores(0), None);
    }

    #[test]
    fn this_machine_reports_real_cores() {
        let host = Host::sample();
        assert!(
            host.usable_cpus
                .is_none_or(|cores| (1..=host.logical_cpus).contains(&cores))
        );
    }

    #[test]
    fn this_machine_reports_real_memory() {
        let host = Host::sample();
        assert!(host.total_memory_mib.is_some_and(|mib| mib > 512));
        assert!(host.available_memory_mib.is_some());
    }
}
