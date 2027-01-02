//! What one shell keeps in memory, counted together with the other shells of
//! its `Bash` that are alive at the same time.
//!
//! Important decision: `MemoryLimits` cap the instance, not each shell. A
//! background job, coproc or pipeline stage is a fork with its own variables,
//! so a counter per shell let 64 jobs hold 64 times the limit. Two rules:
//!
//! - What a fork adds counts against the same limits as what its parent holds
//!   ([`ShellMemory::shared`]).
//! - What a fork inherits is not new data, but its first write copies it (every
//!   builtin writes). Those copies have an allowance of their own,
//!   `INHERITED_COPIES` times the limit. Charged to the limit itself, a script
//!   with 5 MB of data could not run two stages of a pipeline. In-place
//!   subshells (`( )`, `$( )`) keep their parent's values for the way back and
//!   take from the same allowance.
//!
//! Function definitions are shared between shells and never copied.

use crate::limits::{LimitExceeded, MemoryBudget, MemoryLimits, WorkMemory};
use crate::parser::{FunctionDef, TreeSize};
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// How many times the variable byte limit inherited copies may take.
const INHERITED_COPIES: usize = 8;
/// Strict limits must not stop a small shell from starting a subshell.
const MIN_COPY_ALLOWANCE: usize = 4_000_000;
/// Rough size of one variable or array element beside its text.
const ENTRY_OVERHEAD: usize = 48;

const COUNTERS: usize = 6;

fn counters(b: &MemoryBudget) -> [usize; COUNTERS] {
    [
        b.variable_count,
        b.variable_bytes,
        b.array_entries,
        b.array_bytes,
        b.function_count,
        b.function_body_bytes,
    ]
}

fn from_counters(c: [usize; COUNTERS]) -> MemoryBudget {
    MemoryBudget {
        variable_count: c[0],
        variable_bytes: c[1],
        array_entries: c[2],
        array_bytes: c[3],
        function_count: c[4],
        function_body_bytes: c[5],
    }
}

/// Totals of all live shells of one instance.
#[derive(Debug, Default)]
struct Pool {
    /// What each shell holds beyond what it inherited.
    added: [AtomicUsize; COUNTERS],
    /// Bytes of inherited state that live forks and subshells may copy.
    copies: AtomicUsize,
}

/// Parsed code that all live shells of one instance hold: functions, and the
/// text of `eval`, `source`, `bash -c`, `$( )` and jobs while it runs.
///
/// Separate from [`Pool`], which starts over with every `exec()`: functions
/// stay, and each charge is given back when its tree is dropped.
#[cfg_attr(target_family = "wasm", derive(Default))]
#[derive(Debug, Clone)]
pub(super) struct CodeMemory {
    total: Arc<AtomicUsize>,
    /// A tree is charged once it is parsed, and parsing leaves the task: jobs
    /// that all start with `eval` would hold a tree each before the first one
    /// is counted. So an instance parses one text at a time.
    #[cfg(not(target_family = "wasm"))]
    parsing: Arc<tokio::sync::Semaphore>,
}

#[cfg(not(target_family = "wasm"))]
impl Default for CodeMemory {
    fn default() -> Self {
        Self {
            total: Arc::default(),
            parsing: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }
}

/// How many times `max_function_body_bytes` the trees may take. Ordinary code
/// takes 15 to 40 times its source.
const TREE_BYTES_PER_SOURCE_BYTE: usize = 48;
/// Strict function limits must not stop `eval` and jobs.
const MIN_TREE_ALLOWANCE: usize = 16_000_000;

#[derive(Debug)]
pub(super) struct CodeCharge {
    total: Arc<AtomicUsize>,
    bytes: usize,
}

impl Drop for CodeCharge {
    fn drop(&mut self) {
        self.total.fetch_sub(self.bytes, Relaxed);
    }
}

impl CodeMemory {
    /// Wait for the turn to parse. Hold the permit in the parser thread, which
    /// outlives a timeout.
    #[cfg(not(target_family = "wasm"))]
    pub(super) async fn parser_turn(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        Arc::clone(&self.parsing).acquire_owned().await.ok()
    }

    /// Charge a tree that runs whatever its size: the host's own script.
    pub(super) fn charge(&self, tree: &impl TreeSize) -> CodeCharge {
        let bytes = tree.heap();
        self.total.fetch_add(bytes, Relaxed);
        CodeCharge {
            total: Arc::clone(&self.total),
            bytes,
        }
    }

    /// THREAT[TM-DOS-167]: a tree takes up to 170 times its source.
    pub(super) fn try_charge(
        &self,
        tree: &impl TreeSize,
        limits: &MemoryLimits,
    ) -> Result<CodeCharge, LimitExceeded> {
        let allowed = limits
            .max_function_body_bytes
            .saturating_mul(TREE_BYTES_PER_SOURCE_BYTE)
            .max(MIN_TREE_ALLOWANCE);
        let charge = self.charge(tree);
        if self.total.load(Relaxed) > allowed {
            return Err(LimitExceeded::Memory(format!(
                "parsed code byte limit ({allowed}) exceeded"
            )));
        }
        Ok(charge)
    }
}

/// THREAT[TM-DOS-167]: words that a command keeps while it runs: its arguments,
/// the list of a `for`, the subject of a `case`. An expansion is limited by
/// itself, so 60 jobs could each hold the largest one.
#[derive(Debug)]
pub(super) struct ExpandedWords {
    pub(super) bytes: usize,
    pub(super) memory: WorkMemory,
}

impl ExpandedWords {
    pub(super) fn add(&mut self, words: &[String]) -> Result<(), LimitExceeded> {
        // The `String`, its allocation, and room for the list to grow.
        const WORD: usize = 64;
        self.add_bytes(words.iter().map(|word| word.len() + WORD).sum())
    }

    pub(super) fn add_bytes(&mut self, bytes: usize) -> Result<(), LimitExceeded> {
        self.bytes = self.bytes.saturating_add(bytes);
        self.memory.cover(self.bytes).map_err(|e| {
            LimitExceeded::Memory(format!(
                "expanded words of running commands take more than {} bytes",
                e.0
            ))
        })
    }
}

/// A defined function and its charge, shared by the shells that know it.
#[derive(Debug)]
pub(crate) struct StoredFunction {
    def: FunctionDef,
    _charge: CodeCharge,
}

impl StoredFunction {
    pub(super) fn new(def: FunctionDef, charge: CodeCharge) -> Arc<Self> {
        Arc::new(Self {
            def,
            _charge: charge,
        })
    }
}

impl Deref for StoredFunction {
    type Target = FunctionDef;
    fn deref(&self) -> &FunctionDef {
        &self.def
    }
}

/// Inherited state held by a fork or an in-place subshell; freed on drop.
#[derive(Debug)]
pub(super) struct InheritedCopy {
    pool: Arc<Pool>,
    bytes: usize,
}

impl Drop for InheritedCopy {
    fn drop(&mut self) {
        self.pool.copies.fetch_sub(self.bytes, Relaxed);
    }
}

/// Memory counters of one shell. Reads go to its own [`MemoryBudget`]; checks
/// include the other live shells.
#[derive(Debug, Default)]
pub(super) struct ShellMemory {
    own: MemoryBudget,
    /// `own` when this shell was forked; zero for the main shell.
    inherited: [usize; COUNTERS],
    /// This shell's share of `pool.added`.
    published: [usize; COUNTERS],
    pool: Arc<Pool>,
    _copy: Option<InheritedCopy>,
}

impl Deref for ShellMemory {
    type Target = MemoryBudget;
    fn deref(&self) -> &MemoryBudget {
        &self.own
    }
}

impl Drop for ShellMemory {
    fn drop(&mut self) {
        self.publish([0; COUNTERS]);
    }
}

impl ShellMemory {
    fn publish(&mut self, added: [usize; COUNTERS]) {
        for (i, added) in added.into_iter().enumerate() {
            let delta = added.wrapping_sub(self.published[i]);
            if delta != 0 {
                // Wraps for a decrease, as `fetch_add` does.
                self.pool.added[i].fetch_add(delta, Relaxed);
                self.published[i] = added;
            }
        }
    }

    fn update<R>(&mut self, change: impl FnOnce(&mut MemoryBudget) -> R) -> R {
        let result = change(&mut self.own);
        let mut added = counters(&self.own);
        for (added, inherited) in added.iter_mut().zip(self.inherited) {
            *added = added.saturating_sub(inherited);
        }
        self.publish(added);
        result
    }

    /// THREAT[TM-DOS-166]: This shell's counters plus what the other live
    /// shells hold that it does not know of. Never less than its own.
    fn shared(&self) -> MemoryBudget {
        let mut total = counters(&self.own);
        for (i, total) in total.iter_mut().enumerate() {
            let others = self.pool.added[i]
                .load(Relaxed)
                .saturating_sub(self.published[i]);
            *total = total.saturating_add(others.saturating_sub(self.inherited[i]));
        }
        from_counters(total)
    }

    fn copy_size(&self, other_text: usize) -> usize {
        self.own
            .variable_count
            .saturating_add(self.own.array_entries)
            .saturating_mul(ENTRY_OVERHEAD)
            .saturating_add(self.own.variable_bytes)
            .saturating_add(self.own.array_bytes)
            .saturating_add(other_text)
    }

    /// Whether one more shell may inherit this one's state. `other_text`:
    /// inherited text that `MemoryBudget` does not count.
    pub(super) fn check_copy(
        &self,
        other_text: usize,
        limits: &MemoryLimits,
    ) -> Result<(), LimitExceeded> {
        let allowed = limits
            .max_total_variable_bytes
            .saturating_mul(INHERITED_COPIES)
            .max(MIN_COPY_ALLOWANCE);
        let held = self.pool.copies.load(Relaxed);
        if held.saturating_add(self.copy_size(other_text)) > allowed {
            return Err(LimitExceeded::Memory(format!(
                "limit of variable bytes inherited by live subshells ({allowed}) exceeded"
            )));
        }
        Ok(())
    }

    pub(super) fn inherit_copy(&self, other_text: usize) -> InheritedCopy {
        let bytes = self.copy_size(other_text);
        self.pool.copies.fetch_add(bytes, Relaxed);
        InheritedCopy {
            pool: Arc::clone(&self.pool),
            bytes,
        }
    }

    /// Counters of a shell forked from this one.
    pub(super) fn fork(&self, other_text: usize) -> Self {
        Self {
            own: self.own.clone(),
            inherited: counters(&self.own),
            published: [0; COUNTERS],
            pool: Arc::clone(&self.pool),
            _copy: Some(self.inherit_copy(other_text)),
        }
    }

    /// Before a new `exec()`: no other shell is alive, whatever an aborted
    /// call left in the totals.
    pub(super) fn forget_other_shells(&mut self) {
        let own = std::mem::take(&mut self.own);
        *self = Self::default();
        self.replace(own);
    }

    pub(super) fn replace(&mut self, budget: MemoryBudget) {
        self.update(|own| *own = budget);
    }

    pub(super) fn clear_variables(&mut self) {
        self.update(|own| {
            own.variable_count = 0;
            own.variable_bytes = 0;
        });
    }

    pub(super) fn check_variable_insert(
        &self,
        key_len: usize,
        value_len: usize,
        is_new: bool,
        old_key_len: usize,
        old_value_len: usize,
        limits: &MemoryLimits,
    ) -> Result<(), LimitExceeded> {
        self.shared().check_variable_insert(
            key_len,
            value_len,
            is_new,
            old_key_len,
            old_value_len,
            limits,
        )
    }

    pub(super) fn record_variable_insert(
        &mut self,
        key_len: usize,
        value_len: usize,
        is_new: bool,
        old_key_len: usize,
        old_value_len: usize,
    ) {
        self.update(|own| {
            own.record_variable_insert(key_len, value_len, is_new, old_key_len, old_value_len)
        });
    }

    pub(super) fn record_variable_remove(&mut self, key_len: usize, value_len: usize) {
        self.update(|own| own.record_variable_remove(key_len, value_len));
    }

    pub(super) fn check_array_entries(
        &self,
        additional: usize,
        limits: &MemoryLimits,
    ) -> Result<(), LimitExceeded> {
        self.shared().check_array_entries(additional, limits)
    }

    pub(super) fn check_array_bytes(
        &self,
        added: usize,
        removed: usize,
        limits: &MemoryLimits,
    ) -> Result<(), LimitExceeded> {
        self.shared().check_array_bytes(added, removed, limits)
    }

    pub(super) fn record_array_insert(&mut self, added: usize) {
        self.update(|own| own.record_array_insert(added));
    }

    pub(super) fn record_array_remove(&mut self, removed: usize) {
        self.update(|own| own.record_array_remove(removed));
    }

    pub(super) fn record_array_bytes(&mut self, added: usize, removed: usize) {
        self.update(|own| own.record_array_bytes(added, removed));
    }

    pub(super) fn release_array_bytes(&mut self, removed: usize) {
        self.update(|own| own.release_array_bytes(removed));
    }

    /// An array of `old` entries now has `new`.
    pub(super) fn replace_array_entries(&mut self, old: usize, new: usize) {
        self.update(|own| own.array_entries = own.array_entries.saturating_sub(old) + new);
    }

    pub(super) fn check_function_insert(
        &self,
        body_bytes: usize,
        is_new: bool,
        old_body_bytes: usize,
        limits: &MemoryLimits,
    ) -> Result<(), LimitExceeded> {
        self.shared()
            .check_function_insert(body_bytes, is_new, old_body_bytes, limits)
    }

    pub(super) fn record_function_insert(
        &mut self,
        body_bytes: usize,
        is_new: bool,
        old_body_bytes: usize,
    ) {
        self.update(|own| own.record_function_insert(body_bytes, is_new, old_body_bytes));
    }

    pub(super) fn record_function_remove(&mut self, body_bytes: usize) {
        self.update(|own| own.record_function_remove(body_bytes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(shell: &mut ShellMemory, bytes: usize) {
        shell.record_variable_insert(1, bytes - 1, true, 0, 0);
    }

    fn fits(shell: &ShellMemory, bytes: usize, limits: &MemoryLimits) -> bool {
        shell.check_array_bytes(bytes, 0, limits).is_ok()
    }

    #[test]
    fn forks_share_the_limit_and_give_it_back() {
        let limits = MemoryLimits::new().max_total_variable_bytes(100);
        let mut main = ShellMemory::default();
        add(&mut main, 20);
        let mut a = main.fork(0);
        let mut b = a.fork(0);
        // 80 left for everyone; the inherited 20 count once.
        for shell in [&main, &a, &b] {
            assert!(fits(shell, 80, &limits));
            assert!(!fits(shell, 81, &limits));
        }
        add(&mut a, 30);
        add(&mut b, 10);
        for shell in [&main, &a, &b] {
            assert!(fits(shell, 40, &limits));
            assert!(!fits(shell, 41, &limits));
        }
        drop(a);
        assert!(fits(&main, 70, &limits) && !fits(&main, 71, &limits));
        drop(b);
        assert!(fits(&main, 80, &limits) && !fits(&main, 81, &limits));
        assert_eq!(main.pool.copies.load(Relaxed), 0);
    }

    #[test]
    fn a_parent_that_shrinks_does_not_widen_its_child() {
        let limits = MemoryLimits::new().max_total_variable_bytes(100);
        let mut main = ShellMemory::default();
        add(&mut main, 90);
        let child = main.fork(0);
        main.record_variable_remove(1, 89);
        assert!(fits(&child, 10, &limits));
        assert!(!fits(&child, 11, &limits));
    }

    #[test]
    fn copies_have_an_allowance() {
        let limits = MemoryLimits::new();
        let mut main = ShellMemory::default();
        add(&mut main, 9_000_000);
        let mut forks = Vec::new();
        while main.check_copy(0, &limits).is_ok() {
            forks.push(main.fork(0));
        }
        assert_eq!(forks.len(), 8);
        forks.pop();
        assert!(main.check_copy(0, &limits).is_ok());
        main.forget_other_shells();
        assert_eq!(main.variable_bytes, 9_000_000);
        assert_eq!(main.pool.added[1].load(Relaxed), 9_000_000);
    }
}
