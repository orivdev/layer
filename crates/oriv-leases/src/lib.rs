use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use oriv_core::ResourceKind;
use serde::{Deserialize, Serialize};

/// Lifecycle state of a broker-managed resource lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LeaseState {
    Available,
    Reserved,
    Active,
    Releasing,
    /// Heartbeat/TTL elapsed; workload may still be alive (e.g., laptop sleep or VPN drop).
    /// Must NEVER be reassigned until reconciliation verifies termination.
    Suspect,
    /// Reconciliation could not prove the workload terminated cleanly.
    Quarantined,
}

/// Result of verifying the underlying OS process, container, or device session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReconcileOutcome {
    StillAlive,
    VerifiedDead,
    Uncertain,
}

/// Durable representation of one resource's lease record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseRecord {
    pub resource_id: String,
    pub kind: ResourceKind,
    pub state: LeaseState,
    pub owner: Option<String>,
    pub generation: u64,
    pub expires_at_unix_secs: Option<u64>,
}

/// Errors produced by lease acquisition, renewal, release, or reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseError {
    AlreadyLeased {
        resource_id: String,
        owner: String,
        generation: u64,
    },
    RequiresReconciliation {
        resource_id: String,
        state: LeaseState,
    },
    NotFound(String),
    NotOwner {
        resource_id: String,
        expected: Option<String>,
        actual: String,
    },
    StaleGeneration {
        resource_id: String,
        expected: u64,
        actual: u64,
    },
    InvalidTransition {
        resource_id: String,
        from: LeaseState,
        action: &'static str,
    },
}

impl fmt::Display for LeaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyLeased {
                resource_id,
                owner,
                generation,
            } => write!(
                f,
                "resource '{resource_id}' is already leased by '{owner}' (gen {generation})"
            ),
            Self::RequiresReconciliation { resource_id, state } => write!(
                f,
                "resource '{resource_id}' is in state {state:?} and requires reconciliation before reuse"
            ),
            Self::NotFound(id) => write!(f, "resource '{id}' not found"),
            Self::NotOwner {
                resource_id,
                expected,
                actual,
            } => write!(
                f,
                "owner mismatch on '{resource_id}': expected {expected:?}, got '{actual}'"
            ),
            Self::StaleGeneration {
                resource_id,
                expected,
                actual,
            } => write!(
                f,
                "stale generation on '{resource_id}': expected {expected}, got {actual}"
            ),
            Self::InvalidTransition {
                resource_id,
                from,
                action,
            } => write!(
                f,
                "cannot perform '{action}' on '{resource_id}' from state {from:?}"
            ),
        }
    }
}

impl std::error::Error for LeaseError {}

/// Thread-safe, node-local lease authority with monotonic generation fencing.
///
/// Phase 1 backs this state machine with durable SQLite transactions on disk.
#[derive(Debug, Default)]
pub struct LeaseManager {
    records: Mutex<HashMap<String, LeaseRecord>>,
}

impl LeaseManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires an exclusive lease on `resource_id`.
    ///
    /// Fails if the resource is currently `Reserved`, `Active`, `Releasing`,
    /// `Suspect`, or `Quarantined`.
    pub fn acquire(
        &self,
        resource_id: impl Into<String>,
        kind: ResourceKind,
        owner: impl Into<String>,
        ttl_secs: u64,
        now_unix_secs: u64,
    ) -> Result<LeaseRecord, LeaseError> {
        let resource_id = resource_id.into();
        let owner = owner.into();
        let mut map = self.records.lock().expect("lease lock poisoned");

        let next_gen = match map.get(&resource_id) {
            None => 1,
            Some(existing) => match existing.state {
                LeaseState::Available => existing.generation + 1,
                LeaseState::Reserved | LeaseState::Active | LeaseState::Releasing => {
                    return Err(LeaseError::AlreadyLeased {
                        resource_id,
                        owner: existing
                            .owner
                            .clone()
                            .unwrap_or_else(|| "unknown".to_string()),
                        generation: existing.generation,
                    });
                }
                LeaseState::Suspect | LeaseState::Quarantined => {
                    return Err(LeaseError::RequiresReconciliation {
                        resource_id,
                        state: existing.state,
                    });
                }
            },
        };

        let record = LeaseRecord {
            resource_id: resource_id.clone(),
            kind,
            state: LeaseState::Active,
            owner: Some(owner),
            generation: next_gen,
            expires_at_unix_secs: Some(now_unix_secs.saturating_add(ttl_secs)),
        };
        map.insert(resource_id, record.clone());
        Ok(record)
    }

    /// Renews an active lease heartbeat, rejecting stale generations or mismatched owners.
    pub fn renew(
        &self,
        resource_id: &str,
        owner: &str,
        generation: u64,
        ttl_secs: u64,
        now_unix_secs: u64,
    ) -> Result<LeaseRecord, LeaseError> {
        let mut map = self.records.lock().expect("lease lock poisoned");
        let record = map
            .get_mut(resource_id)
            .ok_or_else(|| LeaseError::NotFound(resource_id.to_string()))?;

        if record.generation != generation {
            return Err(LeaseError::StaleGeneration {
                resource_id: resource_id.to_string(),
                expected: record.generation,
                actual: generation,
            });
        }
        if record.owner.as_deref() != Some(owner) {
            return Err(LeaseError::NotOwner {
                resource_id: resource_id.to_string(),
                expected: record.owner.clone(),
                actual: owner.to_string(),
            });
        }
        if record.state != LeaseState::Active {
            return Err(LeaseError::InvalidTransition {
                resource_id: resource_id.to_string(),
                from: record.state,
                action: "renew",
            });
        }

        record.expires_at_unix_secs = Some(now_unix_secs.saturating_add(ttl_secs));
        Ok(record.clone())
    }

    /// Transitions expired active leases to `Suspect`.
    ///
    /// Never moves an expired lease directly to `Available`.
    pub fn sweep_expired(&self, now_unix_secs: u64) -> Vec<String> {
        let mut map = self.records.lock().expect("lease lock poisoned");
        let mut marked_suspect = Vec::new();

        for record in map.values_mut() {
            if record.state == LeaseState::Active
                && let Some(expires_at) = record.expires_at_unix_secs
                && now_unix_secs >= expires_at
            {
                record.state = LeaseState::Suspect;
                marked_suspect.push(record.resource_id.clone());
            }
        }
        marked_suspect.sort();
        marked_suspect
    }

    /// Applies the verified outcome of inspecting a `Suspect` or `Quarantined` resource.
    pub fn reconcile(
        &self,
        resource_id: &str,
        generation: u64,
        outcome: ReconcileOutcome,
        renew_ttl_secs: u64,
        now_unix_secs: u64,
    ) -> Result<LeaseRecord, LeaseError> {
        let mut map = self.records.lock().expect("lease lock poisoned");
        let record = map
            .get_mut(resource_id)
            .ok_or_else(|| LeaseError::NotFound(resource_id.to_string()))?;

        if record.generation != generation {
            return Err(LeaseError::StaleGeneration {
                resource_id: resource_id.to_string(),
                expected: record.generation,
                actual: generation,
            });
        }
        if !matches!(record.state, LeaseState::Suspect | LeaseState::Quarantined) {
            return Err(LeaseError::InvalidTransition {
                resource_id: resource_id.to_string(),
                from: record.state,
                action: "reconcile",
            });
        }

        match outcome {
            ReconcileOutcome::StillAlive => {
                record.state = LeaseState::Active;
                record.expires_at_unix_secs = Some(now_unix_secs.saturating_add(renew_ttl_secs));
            }
            ReconcileOutcome::VerifiedDead => {
                record.state = LeaseState::Available;
                record.owner = None;
                record.expires_at_unix_secs = None;
            }
            ReconcileOutcome::Uncertain => {
                record.state = LeaseState::Quarantined;
            }
        }

        Ok(record.clone())
    }

    /// Cleanly releases an active lease owned by `owner` at `generation`.
    pub fn release(
        &self,
        resource_id: &str,
        owner: &str,
        generation: u64,
    ) -> Result<LeaseRecord, LeaseError> {
        let mut map = self.records.lock().expect("lease lock poisoned");
        let record = map
            .get_mut(resource_id)
            .ok_or_else(|| LeaseError::NotFound(resource_id.to_string()))?;

        if record.generation != generation {
            return Err(LeaseError::StaleGeneration {
                resource_id: resource_id.to_string(),
                expected: record.generation,
                actual: generation,
            });
        }
        if record.owner.as_deref() != Some(owner) {
            return Err(LeaseError::NotOwner {
                resource_id: resource_id.to_string(),
                expected: record.owner.clone(),
                actual: owner.to_string(),
            });
        }
        if record.state != LeaseState::Active {
            return Err(LeaseError::InvalidTransition {
                resource_id: resource_id.to_string(),
                from: record.state,
                action: "release",
            });
        }

        record.state = LeaseState::Available;
        record.owner = None;
        record.expires_at_unix_secs = None;
        Ok(record.clone())
    }

    /// Returns a sorted snapshot of all tracked lease records.
    pub fn list(&self) -> Vec<LeaseRecord> {
        let map = self.records.lock().expect("lease lock poisoned");
        let mut records: Vec<_> = map.values().cloned().collect();
        records.sort_by(|a, b| a.resource_id.cmp(&b.resource_id));
        records
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};
    use std::thread;

    use super::*;

    /// Phase 0 gate: 100 concurrent requests for one exclusive resource, 0 double grants.
    #[test]
    fn phase0_hundred_concurrent_acquires_yield_zero_double_grants() {
        let manager = Arc::new(LeaseManager::new());
        let barrier = Arc::new(Barrier::new(100));
        let mut handles = Vec::with_capacity(100);

        for idx in 0..100 {
            let mgr = Arc::clone(&manager);
            let bar = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                bar.wait();
                mgr.acquire(
                    "heavy-build-slot-0",
                    ResourceKind::HeavyBuildSlot,
                    format!("agent-{idx}"),
                    60,
                    1_000,
                )
            }));
        }

        let mut granted = 0usize;
        let mut rejected = 0usize;
        for handle in handles {
            match handle.join().expect("thread panicked") {
                Ok(_) => granted += 1,
                Err(LeaseError::AlreadyLeased { .. }) => rejected += 1,
                Err(other) => panic!("unexpected error: {other}"),
            }
        }

        assert_eq!(granted, 1, "expected exactly 1 exclusive grant");
        assert_eq!(rejected, 99, "expected 99 rejections");
    }

    /// Phase 0 gate: TTL expiry marks SUSPECT and blocks theft until verified dead.
    #[test]
    fn expired_lease_becomes_suspect_and_cannot_be_stolen_without_reconciliation() {
        let manager = LeaseManager::new();
        let lease = manager
            .acquire("sim-iphone-17", ResourceKind::Device, "agent-a", 30, 1_000)
            .expect("initial acquire");
        assert_eq!(lease.generation, 1);

        let suspect = manager.sweep_expired(1_031);
        assert_eq!(suspect, vec!["sim-iphone-17"]);

        let attempt = manager.acquire("sim-iphone-17", ResourceKind::Device, "agent-b", 30, 1_032);
        assert_eq!(
            attempt,
            Err(LeaseError::RequiresReconciliation {
                resource_id: "sim-iphone-17".into(),
                state: LeaseState::Suspect,
            })
        );

        // Uncertain probe moves to Quarantined and still blocks reassignment.
        let quarantined = manager
            .reconcile(
                "sim-iphone-17",
                lease.generation,
                ReconcileOutcome::Uncertain,
                30,
                1_033,
            )
            .expect("quarantine");
        assert_eq!(quarantined.state, LeaseState::Quarantined);

        // Once verified dead, a new generation can safely acquire it.
        let freed = manager
            .reconcile(
                "sim-iphone-17",
                lease.generation,
                ReconcileOutcome::VerifiedDead,
                30,
                1_034,
            )
            .expect("verified dead");
        assert_eq!(freed.state, LeaseState::Available);

        let next = manager
            .acquire("sim-iphone-17", ResourceKind::Device, "agent-b", 30, 1_035)
            .expect("re-acquire after verified death");
        assert_eq!(next.generation, 2);

        // Stale generation from old owner must be rejected.
        let stale = manager.release("sim-iphone-17", "agent-a", lease.generation);
        assert_eq!(
            stale,
            Err(LeaseError::StaleGeneration {
                resource_id: "sim-iphone-17".into(),
                expected: 2,
                actual: 1,
            })
        );
    }
}
