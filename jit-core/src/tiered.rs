//! Optional runtime tiering policy and atomic entry-target primitive.
use alloc::sync::Arc;
use codegen_core::OptimizationLevel;
use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TieredConfig {
    pub enabled: bool,
    pub lazy_compile: bool,
    pub background_recompile: bool,
    pub sampling: bool,
    pub promotion_threshold: u64,
    pub code_budget_bytes: usize,
    pub max_optimization: OptimizationLevel,
}
impl Default for TieredConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            lazy_compile: false,
            background_recompile: false,
            sampling: false,
            promotion_threshold: 10_000,
            code_budget_bytes: 0,
            max_optimization: OptimizationLevel::O0,
        }
    }
}
impl TieredConfig {
    pub const fn constrained() -> Self {
        Self {
            enabled: false,
            lazy_compile: false,
            background_recompile: false,
            sampling: false,
            promotion_threshold: u64::MAX,
            code_budget_bytes: 0,
            max_optimization: OptimizationLevel::O0,
        }
    }
    pub const fn with_tiering(mut self, budget: usize, max: OptimizationLevel) -> Self {
        if budget > 0 && !matches!(max, OptimizationLevel::O0) {
            self.enabled = true;
            self.lazy_compile = true;
            self.background_recompile = true;
            self.sampling = true;
            self.code_budget_bytes = budget;
            self.max_optimization = max;
        }
        self
    }
}
/// Atomic target word for a stable thunk. Caller owns executable-memory lifetime and must pin old code during calls.
pub struct StableEntry {
    target: AtomicPtr<()>,
}
impl StableEntry {
    pub const fn new(p: *mut ()) -> Self {
        Self {
            target: AtomicPtr::new(p),
        }
    }
    pub fn load(&self) -> *mut () {
        self.target.load(Ordering::Acquire)
    }
    pub fn promote(&self, p: *mut ()) -> *mut () {
        self.target.swap(p, Ordering::AcqRel)
    }
}
unsafe impl Send for StableEntry {}
unsafe impl Sync for StableEntry {}
#[derive(Clone)]
pub struct CodeLease(Arc<()>);
impl CodeLease {
    pub fn new() -> Self {
        Self(Arc::new(()))
    }
    pub fn strong_count(&self) -> usize {
        Arc::strong_count(&self.0)
    }
    pub fn is_exclusive(&self) -> bool {
        Arc::strong_count(&self.0) == 1
    }
}
impl Default for CodeLease {
    fn default() -> Self {
        Self::new()
    }
}

/// Profile counters gathered by explicit runtime probes. Sampling is opt-in; a
/// disabled profile drops observations without allocating or starting workers.
#[derive(Debug)]
pub struct RuntimeProfile {
    enabled: bool,
    entries: AtomicU64,
    loops: AtomicU64,
    indirect_calls: AtomicU64,
}
impl RuntimeProfile {
    pub const fn new(enabled: bool) -> Self {
        Self {
            enabled,
            entries: AtomicU64::new(0),
            loops: AtomicU64::new(0),
            indirect_calls: AtomicU64::new(0),
        }
    }
    pub fn record_entry(&self) {
        if self.enabled {
            self.entries.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub fn record_loop_backedge(&self) {
        if self.enabled {
            self.loops.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub fn record_indirect_call(&self) {
        if self.enabled {
            self.indirect_calls.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub fn snapshot(&self) -> ProfileSnapshot {
        ProfileSnapshot {
            function_entries: self.entries.load(Ordering::Relaxed),
            loop_backedges: self.loops.load(Ordering::Relaxed),
            indirect_calls: self.indirect_calls.load(Ordering::Relaxed),
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProfileSnapshot {
    pub function_entries: u64,
    pub loop_backedges: u64,
    pub indirect_calls: u64,
}
impl ProfileSnapshot {
    pub fn hot_blocks(self, counts: &[u64]) -> alloc::vec::Vec<usize> {
        let mut ranked: alloc::vec::Vec<(usize, u64)> =
            counts.iter().copied().enumerate().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked
            .into_iter()
            .filter(|(_, n)| *n > 0)
            .map(|(i, _)| i)
            .collect()
    }
}
/// Apply a sampled block order before machine-code emission. Zero-count blocks
/// retain their original order after the ranked hot blocks.
pub fn hot_block_order(counts: &[u64]) -> alloc::vec::Vec<usize> {
    let mut hot: alloc::vec::Vec<usize> = counts
        .iter()
        .enumerate()
        .filter(|(_, n)| **n > 0)
        .map(|(i, _)| i)
        .collect();
    hot.sort_by(|a, b| counts[*b].cmp(&counts[*a]).then_with(|| a.cmp(b)));
    hot.extend(
        counts
            .iter()
            .enumerate()
            .filter(|(_, n)| **n == 0)
            .map(|(i, _)| i),
    );
    hot
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_sampling_and_layout_are_deterministic() {
        let off = RuntimeProfile::new(false);
        off.record_entry();
        off.record_loop_backedge();
        off.record_indirect_call();
        assert_eq!(off.snapshot(), ProfileSnapshot::default());
        let on = RuntimeProfile::new(true);
        on.record_entry();
        on.record_loop_backedge();
        on.record_loop_backedge();
        on.record_indirect_call();
        assert_eq!(
            on.snapshot(),
            ProfileSnapshot {
                function_entries: 1,
                loop_backedges: 2,
                indirect_calls: 1
            }
        );
        assert_eq!(
            hot_block_order(&[0, 8, 3, 0, 8]),
            alloc::vec![1, 4, 2, 0, 3]
        );
    }
    #[test]
    fn defaults_disable_workers_and_sampler() {
        let c = TieredConfig::default();
        assert!(!c.enabled && !c.sampling && !c.background_recompile);
        let c = TieredConfig::constrained();
        assert!(!c.enabled && !c.sampling && !c.background_recompile);
    }
    #[test]
    fn target_swap_is_atomic() {
        let a = 1usize as *mut ();
        let b = 2usize as *mut ();
        let e = StableEntry::new(a);
        assert_eq!(e.load(), a);
        assert_eq!(e.promote(b), a);
        assert_eq!(e.load(), b);
    }
    #[test]
    fn opt_in_requires_budget() {
        assert!(
            !TieredConfig::default()
                .with_tiering(0, OptimizationLevel::O3)
                .enabled
        );
        assert!(
            TieredConfig::default()
                .with_tiering(128, OptimizationLevel::O2)
                .sampling
        );
    }
    #[test]
    fn lease_tracks_users() {
        let a = CodeLease::new();
        let b = a.clone();
        assert_eq!(a.strong_count(), 2);
        drop(b);
        assert!(a.is_exclusive());
    }
}
