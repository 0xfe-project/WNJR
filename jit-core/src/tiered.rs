//! Optional runtime tiering policy and atomic entry-target primitive.
use alloc::sync::Arc;
use codegen_core::OptimizationLevel;
use core::sync::atomic::{AtomicPtr, Ordering};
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
#[cfg(test)]
mod tests {
    use super::*;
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
