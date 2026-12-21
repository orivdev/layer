use serde::{Deserialize, Serialize};

/// Category of development resource coordinated by Oriv Layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResourceKind {
    HeavyBuildSlot,
    ContainerStack,
    Database,
    Device,
}

/// Ownership classification for simulators and emulators.
///
/// Enforces safety boundaries so personal devices and externally owned
/// interactive sessions are never erased or terminated automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceOwnershipClass {
    /// Owned by the user for personal use; never auto-reset or stopped.
    Personal,
    /// Shared across runs within the same trusted project.
    ProjectPersistent,
    /// Ephemeral test target; exclusively leased with verified clean state.
    DisposableTesting,
}

impl DeviceOwnershipClass {
    /// Returns true only when automated teardown or reset is permitted.
    pub fn allows_automated_reset(self) -> bool {
        matches!(self, Self::DisposableTesting)
    }

    /// Returns true when the device may be recommended for project reuse.
    pub fn allows_project_reuse(self) -> bool {
        matches!(self, Self::ProjectPersistent | Self::DisposableTesting)
    }
}

/// Explicit database isolation tiers to prevent cross-worktree corruption.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DatabaseIsolation {
    /// Shared compatible cluster with an isolated database and scoped role.
    SharedCluster,
    /// Dedicated disposable database for schema and migration tests.
    DisposableDb,
    /// Exclusive disposable cluster for privileged or role-mutating suites.
    ExclusiveCluster,
    /// Persistent project-owned volume for interactive local development.
    ProjectVolume,
}

/// Explicit job execution modes (avoiding fragile bidirectional remote sync).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutionMode {
    Local,
    Snapshot,
    Workspace,
}

/// Live host telemetry used by the autonomous scheduler to protect headroom.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostHeadroom {
    pub os: String,
    pub arch: String,
    pub logical_cpus: usize,
    pub total_memory_mib: u64,
    pub available_memory_mib: u64,
    pub swap_used_mib: u64,
    pub disk_free_gib: u64,
    pub on_ac_power: bool,
    pub hosts_production: bool,
}

impl HostHeadroom {
    /// Computes the safe number of concurrent heavy build slots without manual tuning.
    pub fn recommended_heavy_build_slots(&self) -> usize {
        if self.hosts_production || self.disk_free_gib < 10 {
            return 0;
        }
        if !self.on_ac_power || self.available_memory_mib < 4_096 || self.swap_used_mib > 3_072 {
            return 1;
        }
        if self.total_memory_mib >= 32_768 && self.logical_cpus >= 10 {
            2
        } else {
            1
        }
    }

    /// Returns true only when this host may accept automated remote dev jobs.
    pub fn eligible_for_automated_remote_jobs(&self) -> bool {
        !self.hosts_production
            && self.on_ac_power
            && self.disk_free_gib >= 20
            && self.available_memory_mib >= 4_096
    }
}

/// Minimal host-agnostic job specification (declared in `.oriv-layer.yml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobSpec {
    pub project: String,
    pub name: String,
    pub execution: ExecutionMode,
    pub heavy_build_slots: usize,
    pub database_isolation: Option<DatabaseIsolation>,
}

/// Deterministic, human-readable explanation returned by `oriv-layer explain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementExplanation {
    pub job: String,
    pub eligible: bool,
    pub recommended_slots: usize,
    pub reasons: Vec<String>,
}

/// Evaluates whether a local host can safely run a job right now.
pub fn explain_local_placement(headroom: &HostHeadroom, job: &JobSpec) -> PlacementExplanation {
    let mut reasons = Vec::new();
    let slots = headroom.recommended_heavy_build_slots();

    if headroom.hosts_production && job.execution == ExecutionMode::Snapshot {
        reasons.push("host runs production workloads; automated remote snapshots blocked".into());
    }
    if headroom.disk_free_gib < 10 {
        reasons.push(format!(
            "disk headroom critically low ({} GiB free < 10 GiB minimum)",
            headroom.disk_free_gib
        ));
    }
    if !headroom.on_ac_power {
        reasons.push("running on battery; capping concurrency to 1 heavy slot".into());
    }
    if job.heavy_build_slots > slots {
        reasons.push(format!(
            "requested {} heavy slot(s), but host currently allows {}",
            job.heavy_build_slots, slots
        ));
    }

    let eligible = reasons
        .iter()
        .all(|r| !r.contains("blocked") && !r.contains("critically low"))
        && job.heavy_build_slots <= slots;

    if eligible {
        reasons.push(format!(
            "eligible on {}/{} ({} MiB RAM available, {} GiB disk free)",
            headroom.os, headroom.arch, headroom.available_memory_mib, headroom.disk_free_gib
        ));
    }

    PlacementExplanation {
        job: format!("{}:{}", job.project, job.name),
        eligible,
        recommended_slots: slots,
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_devices_never_allow_automated_reset() {
        assert!(!DeviceOwnershipClass::Personal.allows_automated_reset());
        assert!(!DeviceOwnershipClass::Personal.allows_project_reuse());
        assert!(!DeviceOwnershipClass::ProjectPersistent.allows_automated_reset());
        assert!(DeviceOwnershipClass::ProjectPersistent.allows_project_reuse());
        assert!(DeviceOwnershipClass::DisposableTesting.allows_automated_reset());
    }

    #[test]
    fn production_host_is_never_eligible_for_automated_remote_jobs() {
        let prod = HostHeadroom {
            os: "linux".into(),
            arch: "x86_64".into(),
            logical_cpus: 8,
            total_memory_mib: 16_384,
            available_memory_mib: 12_000,
            swap_used_mib: 0,
            disk_free_gib: 80,
            on_ac_power: true,
            hosts_production: true,
        };
        assert!(!prod.eligible_for_automated_remote_jobs());
        assert_eq!(prod.recommended_heavy_build_slots(), 0);
    }

    #[test]
    fn battery_laptop_avoids_remote_offload_and_caps_concurrency() {
        let laptop = HostHeadroom {
            os: "macos".into(),
            arch: "aarch64".into(),
            logical_cpus: 14,
            total_memory_mib: 36_864,
            available_memory_mib: 18_000,
            swap_used_mib: 256,
            disk_free_gib: 200,
            on_ac_power: false,
            hosts_production: false,
        };
        assert!(!laptop.eligible_for_automated_remote_jobs());
        assert_eq!(laptop.recommended_heavy_build_slots(), 1);
    }

    #[test]
    fn explain_blocks_snapshot_on_production_host() {
        let prod = HostHeadroom {
            os: "linux".into(),
            arch: "x86_64".into(),
            logical_cpus: 4,
            total_memory_mib: 16_384,
            available_memory_mib: 10_000,
            swap_used_mib: 0,
            disk_free_gib: 60,
            on_ac_power: true,
            hosts_production: true,
        };
        let job = JobSpec {
            project: "geospatial-api".into(),
            name: "integration".into(),
            execution: ExecutionMode::Snapshot,
            heavy_build_slots: 1,
            database_isolation: Some(DatabaseIsolation::ExclusiveCluster),
        };
        let decision = explain_local_placement(&prod, &job);
        assert!(!decision.eligible);
    }
}
