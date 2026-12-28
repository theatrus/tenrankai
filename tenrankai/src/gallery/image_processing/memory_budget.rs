//! How much memory the images that are processed at the same time may take
//! together. All galleries of the server share one budget.

use std::sync::{Arc, OnceLock};
use tokio::sync::{AcquireError, OwnedSemaphorePermit, Semaphore};

const MIB: u64 = 1024 * 1024;

pub const DEFAULT_FRACTION: f64 = 0.5;

/// For a system that doesn't say how much memory it has
const UNKNOWN_MEMORY: u64 = 4 * 1024 * MIB;

static SHARED: OnceLock<Arc<MemoryBudget>> = OnceLock::new();

pub struct MemoryBudget {
    /// One permit for each MiB. Whoever waits longest is next, so that small
    /// images can't keep a large one waiting forever.
    free: Arc<Semaphore>,
    /// For images that need more than half of the budget. They wait for each
    /// other here and not in line for memory, where they would hold up others.
    large: Arc<Semaphore>,
    total: u32,
}

/// Held while an image takes up memory
pub(crate) struct Reservation {
    _large: Option<OwnedSemaphorePermit>,
    _memory: OwnedSemaphorePermit,
}

impl MemoryBudget {
    pub(crate) fn new(bytes: u64) -> Self {
        let total = (bytes / MIB).clamp(1, (Semaphore::MAX_PERMITS as u64).min(u32::MAX.into()));
        Self {
            free: Arc::new(Semaphore::new(total as usize)),
            large: Arc::new(Semaphore::new(1)),
            total: total as u32,
        }
    }

    /// Set the shared budget to a part of the memory that is free now. Call it
    /// before the galleries are opened.
    pub fn set_shared(fraction: f64) {
        let fraction = match fraction.is_finite() {
            true => fraction.clamp(0.05, 1.0),
            false => DEFAULT_FRACTION,
        };
        let memory = available_memory().unwrap_or(UNKNOWN_MEMORY);
        let budget = Self::new((memory as f64 * fraction) as u64);
        tracing::info!(
            "Processing images in at most {} MiB of the {} MiB of memory that are free",
            budget.total,
            memory / MIB
        );
        let _ = SHARED.set(Arc::new(budget));
    }

    pub(crate) fn shared() -> Arc<Self> {
        SHARED
            .get_or_init(|| {
                let memory = available_memory().unwrap_or(UNKNOWN_MEMORY);
                Arc::new(Self::new((memory as f64 * DEFAULT_FRACTION) as u64))
            })
            .clone()
    }

    /// Wait until `bytes` are free. No image gets more than three quarters of
    /// the budget, so that small ones still have room next to a very large one.
    pub(crate) async fn reserve(&self, bytes: u64) -> Result<Reservation, AcquireError> {
        let most = (self.total - self.total / 4).into();
        let wanted = bytes.div_ceil(MIB).min(most) as u32;
        Ok(Reservation {
            _large: match wanted > self.total / 2 {
                true => Some(self.large.clone().acquire_owned().await?),
                false => None,
            },
            _memory: self.free.clone().acquire_many_owned(wanted).await?,
        })
    }
}

/// The memory that is free, or the limit of the container or service if that
/// is lower.
fn available_memory() -> Option<u64> {
    let free = sysinfo::System::new().ok().map(|mut system| {
        system.refresh_memory();
        match system.available_memory() {
            0 => system.total_memory(),
            available => available,
        }
    });
    free.into_iter()
        .chain(cgroup_limit())
        .filter(|bytes| *bytes > 0)
        .min()
}

/// The lowest memory limit of this process's cgroup and those above it
fn cgroup_limit() -> Option<u64> {
    let own = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let own = own.lines().find_map(|line| line.strip_prefix("0::/"))?;
    std::path::Path::new("/sys/fs/cgroup")
        .join(own)
        .ancestors()
        .take_while(|path| path.starts_with("/sys/fs/cgroup"))
        .filter_map(|path| std::fs::read_to_string(path.join("memory.max")).ok())
        .filter_map(|limit| limit.trim().parse().ok())
        .min()
}
