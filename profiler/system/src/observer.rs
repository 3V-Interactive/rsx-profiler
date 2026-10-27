//! Bounded, non-recursive accounting for the profiler's own work.
//!
//! A guard only reads clocks and updates thread-local fixed-size storage. It
//! never emits a record, acquires a run lock, serializes, or flushes transport.
//! Completed intervals are aggregated by category; their start/end timestamps
//! bound possibly discontinuous work, while CPU and wall time are sums of
//! exclusive measured intervals. They must not be interpreted as one span.

use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::marker::PhantomData;
use std::rc::Rc;

const MAX_DEPTH: usize = 32;

/// Stable category indices used on the child-process transport.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(crate) enum ObserverKind {
    ScopeCreate = 0,
    ScopeAttribute = 1,
    ScopeDrop = 2,
    Event = 3,
    TransportEncode = 4,
    TransportReceive = 5,
    RecordIngest = 6,
    Flush = 7,
}

impl ObserverKind {
    pub(crate) const COUNT: usize = 8;

    pub(crate) const fn from_index(index: u8) -> Option<Self> {
        match index {
            0 => Some(Self::ScopeCreate),
            1 => Some(Self::ScopeAttribute),
            2 => Some(Self::ScopeDrop),
            3 => Some(Self::Event),
            4 => Some(Self::TransportEncode),
            5 => Some(Self::TransportReceive),
            6 => Some(Self::RecordIngest),
            7 => Some(Self::Flush),
            _ => None,
        }
    }

    pub(crate) const fn component(self) -> &'static str {
        match self {
            Self::ScopeCreate => "ic.observability.scope_create",
            Self::ScopeAttribute => "ic.observability.scope_attribute",
            Self::ScopeDrop => "ic.observability.scope_drop",
            Self::Event => "ic.observability.event",
            Self::TransportEncode => "ic.observability.transport_encode",
            Self::TransportReceive => "ic.observability.transport_receive",
            Self::RecordIngest => "ic.observability.record_ingest",
            Self::Flush => "ic.observability.flush",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct ObserverSegment {
    pub(crate) kind: u8,
    /// Capture generation at guard entry; batches never combine generations.
    #[serde(default)]
    pub(crate) epoch: u64,
    pub(crate) start_ns: u64,
    pub(crate) end_ns: u64,
    /// Sum of exclusive thread CPU, never an estimate from elapsed wall time.
    pub(crate) cpu_ns: u64,
    pub(crate) wall_ns: u64,
    pub(crate) count: u64,
    pub(crate) pid: u32,
    pub(crate) tid: u64,
    pub(crate) process_start_ticks: u64,
    /// Category batches can cover multiple canisters and are deliberately shared.
    pub(crate) canister_id: Option<String>,
}

/// Evidence retained when a thread outlives more capture generations than its
/// two fixed pending banks can retain. These totals must be reported as excluded
/// old tails, never attributed to the current capture generation.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub(crate) struct RetiredOverflow {
    pub(crate) cpu_ns: u64,
    pub(crate) wall_ns: u64,
    pub(crate) count: u64,
    pub(crate) batches: u64,
}

impl RetiredOverflow {
    fn add(&mut self, pending: &[Accumulator; ObserverKind::COUNT]) {
        if pending.iter().all(|value| value.count == 0) {
            return;
        }
        for value in pending {
            self.cpu_ns = self.cpu_ns.saturating_add(value.cpu_ns);
            self.wall_ns = self.wall_ns.saturating_add(value.wall_ns);
            self.count = self.count.saturating_add(value.count);
        }
        self.batches = self.batches.saturating_add(1);
    }
}

#[derive(Clone, Copy)]
struct Accumulator {
    start_ns: u64,
    end_ns: u64,
    cpu_ns: u64,
    wall_ns: u64,
    count: u64,
}

impl Accumulator {
    const EMPTY: Self = Self {
        start_ns: 0,
        end_ns: 0,
        cpu_ns: 0,
        wall_ns: 0,
        count: 0,
    };

    fn add(&mut self, start_ns: u64, end_ns: u64, cpu_ns: u64, wall_ns: u64, count: u64) {
        if count == 0 {
            return;
        }
        self.start_ns = if self.count == 0 {
            start_ns
        } else {
            self.start_ns.min(start_ns)
        };
        self.end_ns = self.end_ns.max(end_ns);
        self.cpu_ns = self.cpu_ns.saturating_add(cpu_ns);
        self.wall_ns = self.wall_ns.saturating_add(wall_ns);
        self.count = self.count.saturating_add(count);
    }
}

#[derive(Clone, Copy)]
struct Frame {
    token: u64,
    kind: ObserverKind,
    cpu_start_ns: u64,
    wall_start_ns: u64,
    child_cpu_ns: u64,
    child_wall_ns: u64,
}

impl Frame {
    const EMPTY: Self = Self {
        token: 0,
        kind: ObserverKind::ScopeCreate,
        cpu_start_ns: 0,
        wall_start_ns: 0,
        child_cpu_ns: 0,
        child_wall_ns: 0,
    };
}

#[derive(Clone, Copy)]
struct Identity {
    pid: u32,
    tid: u64,
    process_start_ticks: u64,
}

struct State {
    frames: [Frame; MAX_DEPTH],
    depth: usize,
    overflow_depth: usize,
    overflow_count: u64,
    mismatch_count: u64,
    suppression_depth: u32,
    next_token: u64,
    epoch: u64,
    pending: [Accumulator; ObserverKind::COUNT],
    retired_epoch: u64,
    retired: [Accumulator; ObserverKind::COUNT],
    retired_overflow: RetiredOverflow,
    identity: Option<Identity>,
}

impl State {
    const fn new() -> Self {
        Self {
            frames: [Frame::EMPTY; MAX_DEPTH],
            depth: 0,
            overflow_depth: 0,
            overflow_count: 0,
            mismatch_count: 0,
            suppression_depth: 0,
            next_token: 1,
            epoch: 0,
            pending: [Accumulator::EMPTY; ObserverKind::COUNT],
            retired_epoch: 0,
            retired: [Accumulator::EMPTY; ObserverKind::COUNT],
            retired_overflow: RetiredOverflow {
                cpu_ns: 0,
                wall_ns: 0,
                count: 0,
                batches: 0,
            },
            identity: None,
        }
    }

    fn enter_epoch(&mut self, epoch: u64) {
        // An observer spanning a generation boundary stays in its entry epoch.
        // Switching underneath active ancestors would mislabel their children.
        if self.depth != 0 || self.overflow_depth != 0 || self.epoch == epoch {
            return;
        }
        if self.pending.iter().any(|value| value.count != 0) {
            if self.retired.iter().any(|value| value.count != 0) && self.retired_epoch != self.epoch
            {
                self.retired_overflow.add(&self.retired);
                self.retired = [Accumulator::EMPTY; ObserverKind::COUNT];
            }
            self.retired_epoch = self.epoch;
            for (retired, pending) in self.retired.iter_mut().zip(self.pending.iter_mut()) {
                let pending = std::mem::replace(pending, Accumulator::EMPTY);
                retired.add(
                    pending.start_ns,
                    pending.end_ns,
                    pending.cpu_ns,
                    pending.wall_ns,
                    pending.count,
                );
            }
        }
        self.epoch = epoch;
    }

    fn drain_pending(&mut self, identity: Identity) -> Vec<ObserverSegment> {
        let mut result = Vec::with_capacity(ObserverKind::COUNT * 2);
        for (epoch, pending) in [
            (self.retired_epoch, &mut self.retired),
            (self.epoch, &mut self.pending),
        ] {
            for (kind, pending) in pending.iter_mut().enumerate() {
                if pending.count == 0 {
                    continue;
                }
                let pending = std::mem::replace(pending, Accumulator::EMPTY);
                result.push(ObserverSegment {
                    kind: kind as u8,
                    epoch,
                    start_ns: pending.start_ns,
                    end_ns: pending.end_ns,
                    cpu_ns: pending.cpu_ns,
                    wall_ns: pending.wall_ns,
                    count: pending.count,
                    pid: identity.pid,
                    tid: identity.tid,
                    process_start_ticks: identity.process_start_ticks,
                    canister_id: None,
                });
            }
        }
        result
    }

    fn requeue(&mut self, segment: ObserverSegment) {
        let pending = if segment.epoch == self.epoch {
            &mut self.pending
        } else {
            if self.retired_epoch != segment.epoch {
                self.retired_overflow.add(&self.retired);
                self.retired = [Accumulator::EMPTY; ObserverKind::COUNT];
                self.retired_epoch = segment.epoch;
            }
            &mut self.retired
        };
        pending[segment.kind as usize].add(
            segment.start_ns,
            segment.end_ns,
            segment.cpu_ns,
            segment.wall_ns,
            segment.count,
        );
    }

    fn push(&mut self, kind: ObserverKind, cpu_start_ns: u64, wall_start_ns: u64) -> Mode {
        if self.depth == MAX_DEPTH || self.overflow_depth != 0 {
            self.overflow_depth = self.overflow_depth.saturating_add(1);
            self.overflow_count = self.overflow_count.saturating_add(1);
            // This interval remains included in the nearest recorded enclosing
            // observer. No second charge is manufactured for an overflow frame.
            return Mode::Overflow;
        }
        let token = self.next_token;
        self.next_token = self.next_token.wrapping_add(1).max(1);
        self.frames[self.depth] = Frame {
            token,
            kind,
            cpu_start_ns,
            wall_start_ns,
            child_cpu_ns: 0,
            child_wall_ns: 0,
        };
        self.depth += 1;
        Mode::Tracked(token)
    }

    fn finish(&mut self, mode: Mode, cpu_end_ns: u64, wall_end_ns: u64) -> Option<(u64, u64)> {
        let token = match mode {
            Mode::Disabled => return None,
            Mode::Overflow => {
                self.overflow_depth = self.overflow_depth.saturating_sub(1);
                return None;
            }
            Mode::Tracked(token) => token,
        };
        let Some(index) = self.frames[..self.depth]
            .iter()
            .rposition(|frame| frame.token == token)
        else {
            self.mismatch_count = self.mismatch_count.saturating_add(1);
            return None;
        };
        if index + 1 != self.depth || self.overflow_depth != 0 {
            // Internal callers use lexical nesting. If that contract is broken,
            // do not add overlapping intervals. Expose the accounting loss.
            self.frames.copy_within(index + 1..self.depth, index);
            self.depth -= 1;
            self.mismatch_count = self.mismatch_count.saturating_add(1);
            return None;
        }
        self.depth -= 1;
        let frame = self.frames[index];
        let inclusive_cpu_ns = cpu_end_ns.saturating_sub(frame.cpu_start_ns);
        let inclusive_wall_ns = wall_end_ns.saturating_sub(frame.wall_start_ns);
        let cpu_ns = inclusive_cpu_ns.saturating_sub(frame.child_cpu_ns);
        let wall_ns = inclusive_wall_ns.saturating_sub(frame.child_wall_ns);
        if let Some(parent) = self.frames[..self.depth].last_mut() {
            parent.child_cpu_ns = parent.child_cpu_ns.saturating_add(inclusive_cpu_ns);
            parent.child_wall_ns = parent.child_wall_ns.saturating_add(inclusive_wall_ns);
        }
        self.pending[frame.kind as usize].add(frame.wall_start_ns, wall_end_ns, cpu_ns, wall_ns, 1);
        Some((cpu_ns, wall_ns))
    }

    fn identity(&mut self) -> Identity {
        *self.identity.get_or_insert_with(|| Identity {
            pid: std::process::id(),
            tid: crate::host::tid(),
            process_start_ticks: crate::own_start_ticks(),
        })
    }
}

thread_local! {
    #[cfg(not(test))]
    static STATE: RefCell<State> = const { RefCell::new(State::new()) };
    #[cfg(test)]
    static STATE: RefCell<State> = {
        crate::tests::note_profiler_tls_initialization();
        RefCell::new(State::new())
    };
}

#[derive(Clone, Copy)]
enum Mode {
    Disabled,
    Tracked(u64),
    Overflow,
}

/// This guard is intentionally neither Send nor Sync: its clocks and pending
/// category totals belong to one native thread.
pub(crate) struct Guard {
    mode: Mode,
    owner: Option<String>,
    _not_send: PhantomData<Rc<()>>,
}

impl Guard {
    pub(crate) fn start(kind: ObserverKind) -> Self {
        if !crate::observer_enabled() || suppressed() {
            return Self::disabled();
        }
        let cpu_start_ns = crate::host::thread_cpu_ns();
        let wall_start_ns = crate::host::monotonic_ns();
        let owner = crate::native_observer_parent();
        Self::start_at(kind, owner, cpu_start_ns, wall_start_ns)
    }

    pub(crate) fn with_owner(kind: ObserverKind, owner: Option<String>) -> Self {
        if !crate::observer_enabled() || suppressed() {
            return Self::disabled();
        }
        Self::start_at(
            kind,
            owner,
            crate::host::thread_cpu_ns(),
            crate::host::monotonic_ns(),
        )
    }

    fn start_at(
        kind: ObserverKind,
        owner: Option<String>,
        cpu_start_ns: u64,
        wall_start_ns: u64,
    ) -> Self {
        let epoch = crate::observer_epoch();
        let mode = STATE
            .try_with(|cell| {
                cell.try_borrow_mut()
                    .map(|mut state| {
                        state.enter_epoch(epoch);
                        state.push(kind, cpu_start_ns, wall_start_ns)
                    })
                    .unwrap_or(Mode::Disabled)
            })
            .unwrap_or(Mode::Disabled);
        Self {
            mode,
            owner,
            _not_send: PhantomData,
        }
    }

    fn disabled() -> Self {
        Self {
            mode: Mode::Disabled,
            owner: None,
            _not_send: PhantomData,
        }
    }
}

fn suppressed() -> bool {
    STATE
        .try_with(|cell| {
            cell.try_borrow()
                .map(|state| state.suppression_depth != 0)
                .unwrap_or(true)
        })
        .unwrap_or(true)
}

/// Prevent callbacks into native-frame bookkeeping from recursively measuring
/// their own observer-accounting callbacks, including during unwinding.
struct Suppression;

impl Suppression {
    fn new() -> Self {
        let _ = STATE.try_with(|cell| {
            if let Ok(mut state) = cell.try_borrow_mut() {
                state.suppression_depth = state.suppression_depth.saturating_add(1);
            }
        });
        Self
    }
}

impl Drop for Suppression {
    fn drop(&mut self) {
        let _ = STATE.try_with(|cell| {
            if let Ok(mut state) = cell.try_borrow_mut() {
                state.suppression_depth = state.suppression_depth.saturating_sub(1);
            }
        });
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if matches!(self.mode, Mode::Disabled) {
            return;
        }
        let cpu_end_ns = crate::host::thread_cpu_ns();
        let wall_end_ns = crate::host::monotonic_ns();
        let mode = std::mem::replace(&mut self.mode, Mode::Disabled);
        let completed = STATE
            .try_with(|cell| {
                cell.try_borrow_mut()
                    .ok()
                    .and_then(|mut state| state.finish(mode, cpu_end_ns, wall_end_ns))
            })
            .ok()
            .flatten();
        if let (Some(owner), Some((cpu_ns, wall_ns))) = (&self.owner, completed) {
            let _suppression = Suppression::new();
            crate::exclude_observer_cpu(owner, cpu_ns, wall_ns);
        }
    }
}

/// Drain at most one batch per category for each of two capture generations,
/// only outside observer guards.
/// Emitting these batches is the caller's responsibility and must not recurse.
pub(crate) fn take_pending() -> Vec<ObserverSegment> {
    STATE
        .try_with(|cell| {
            let Ok(mut state) = cell.try_borrow_mut() else {
                return Vec::new();
            };
            if state.depth != 0
                || state.overflow_depth != 0
                || (state.pending.iter().all(|pending| pending.count == 0)
                    && state.retired.iter().all(|pending| pending.count == 0))
            {
                return Vec::new();
            }
            let identity = state.identity();
            state.drain_pending(identity)
        })
        .unwrap_or_default()
}

/// Requeue a failed send on its originating thread. Storage remains fixed even
/// if transport remains unavailable for the rest of a run.
pub(crate) fn put_back_pending(segments: Vec<ObserverSegment>) {
    let _ = STATE.try_with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else {
            return;
        };
        let identity = state.identity();
        for segment in segments {
            if ObserverKind::from_index(segment.kind).is_none()
                || segment.pid != identity.pid
                || segment.tid != identity.tid
                || segment.process_start_ticks != identity.process_start_ticks
                || segment.end_ns < segment.start_ns
                || segment.canister_id.is_some()
            {
                state.mismatch_count = state.mismatch_count.saturating_add(1);
                continue;
            }
            state.requeue(segment);
        }
    });
}

pub(crate) fn take_retired_overflow() -> RetiredOverflow {
    STATE
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut state| std::mem::take(&mut state.retired_overflow))
                .unwrap_or_default()
        })
        .unwrap_or_default()
}

pub(crate) fn put_back_retired_overflow(value: RetiredOverflow) {
    let _ = STATE.try_with(|cell| {
        if let Ok(mut state) = cell.try_borrow_mut() {
            let pending = &mut state.retired_overflow;
            pending.cpu_ns = pending.cpu_ns.saturating_add(value.cpu_ns);
            pending.wall_ns = pending.wall_ns.saturating_add(value.wall_ns);
            pending.count = pending.count.saturating_add(value.count);
            pending.batches = pending.batches.saturating_add(value.batches);
        }
    });
}

pub(crate) fn take_overflow_count() -> u64 {
    STATE
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut state| std::mem::take(&mut state.overflow_count))
                .unwrap_or_default()
        })
        .unwrap_or_default()
}

pub(crate) fn take_mismatch_count() -> u64 {
    STATE
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut state| std::mem::take(&mut state.mismatch_count))
                .unwrap_or_default()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reset() {
        STATE.with(|cell| *cell.borrow_mut() = State::new());
    }

    #[test]
    fn nested_categories_measure_exclusive_cpu_and_wall() {
        let mut state = State::new();
        let outer = state.push(ObserverKind::ScopeDrop, 100, 1_000);
        let inner = state.push(ObserverKind::RecordIngest, 125, 1_040);
        assert_eq!(state.finish(inner, 145, 1_090), Some((20, 50)));
        assert_eq!(state.finish(outer, 180, 1_200), Some((60, 150)));
        let cpu: u64 = state.pending.iter().map(|value| value.cpu_ns).sum();
        let wall: u64 = state.pending.iter().map(|value| value.wall_ns).sum();
        assert_eq!((cpu, wall), (80, 200));
        assert_eq!(state.pending[ObserverKind::ScopeDrop as usize].count, 1);
        assert_eq!(state.pending[ObserverKind::RecordIngest as usize].count, 1);
    }

    #[test]
    fn repeated_category_and_failed_send_remain_one_batch() {
        reset();
        STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            let first = state.push(ObserverKind::ScopeAttribute, 10, 100);
            state.finish(first, 15, 110);
            let second = state.push(ObserverKind::ScopeAttribute, 30, 200);
            state.finish(second, 37, 220);
        });
        let segments = take_pending();
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].count, 2);
        assert_eq!(segments[0].cpu_ns, 12);
        assert_eq!(segments[0].wall_ns, 30);
        assert_eq!((segments[0].start_ns, segments[0].end_ns), (100, 220));
        assert!(take_pending().is_empty());
        put_back_pending(segments);
        let requeued = take_pending();
        assert_eq!(requeued.len(), 1);
        assert_eq!((requeued[0].count, requeued[0].cpu_ns), (2, 12));
        assert_eq!(take_mismatch_count(), 0);
    }

    #[test]
    fn sequential_capture_generations_keep_cpu_in_separate_batches() {
        let mut state = State::new();
        state.enter_epoch(101);
        let first = state.push(ObserverKind::TransportEncode, 10, 100);
        state.finish(first, 30, 150);
        state.enter_epoch(102);
        let second = state.push(ObserverKind::TransportEncode, 40, 200);
        state.finish(second, 70, 280);
        let segments = state.drain_pending(Identity {
            pid: 1,
            tid: 2,
            process_start_ticks: 3,
        });
        assert_eq!(segments.len(), 2);
        assert_eq!(
            (segments[0].epoch, segments[0].cpu_ns, segments[0].count),
            (101, 20, 1)
        );
        assert_eq!(
            (segments[1].epoch, segments[1].cpu_ns, segments[1].count),
            (102, 30, 1)
        );
        assert_eq!(state.retired_overflow.count, 0);
        for segment in segments {
            state.requeue(segment);
        }
        let requeued = state.drain_pending(Identity {
            pid: 1,
            tid: 2,
            process_start_ticks: 3,
        });
        assert_eq!(requeued.len(), 2);
        assert_eq!((requeued[0].epoch, requeued[0].cpu_ns), (101, 20));
        assert_eq!((requeued[1].epoch, requeued[1].cpu_ns), (102, 30));
    }

    #[test]
    fn retired_bank_collision_retains_explicit_cpu_evidence() {
        let mut state = State::new();
        for epoch in 1..=3 {
            state.enter_epoch(epoch);
            let guard = state.push(ObserverKind::Event, 10 * epoch, 100 * epoch);
            state.finish(guard, 10 * epoch + epoch, 100 * epoch + 2 * epoch);
        }
        let segments = state.drain_pending(Identity {
            pid: 1,
            tid: 2,
            process_start_ticks: 3,
        });
        assert_eq!(segments.len(), 2);
        assert_eq!((segments[0].epoch, segments[0].cpu_ns), (2, 2));
        assert_eq!((segments[1].epoch, segments[1].cpu_ns), (3, 3));
        assert_eq!(state.retired_overflow.cpu_ns, 1);
        assert_eq!(state.retired_overflow.wall_ns, 2);
        assert_eq!(state.retired_overflow.count, 1);
        assert_eq!(state.retired_overflow.batches, 1);
        assert_eq!(
            segments.iter().map(|segment| segment.cpu_ns).sum::<u64>()
                + state.retired_overflow.cpu_ns,
            6
        );
    }

    #[test]
    fn retired_overflow_failed_send_preserves_totals_with_saturation() {
        reset();
        put_back_retired_overflow(RetiredOverflow {
            cpu_ns: u64::MAX,
            wall_ns: 20,
            count: 2,
            batches: 1,
        });
        put_back_retired_overflow(RetiredOverflow {
            cpu_ns: 10,
            wall_ns: 30,
            count: 3,
            batches: 2,
        });
        let overflow = take_retired_overflow();
        assert_eq!(overflow.cpu_ns, u64::MAX);
        assert_eq!(overflow.wall_ns, 50);
        assert_eq!(overflow.count, 5);
        assert_eq!(overflow.batches, 3);
        assert_eq!(take_retired_overflow().count, 0);
    }

    #[test]
    fn nested_guard_keeps_entry_generation_until_outer_guard_finishes() {
        let mut state = State::new();
        state.enter_epoch(1);
        let outer = state.push(ObserverKind::ScopeDrop, 10, 100);
        state.enter_epoch(2);
        let inner = state.push(ObserverKind::TransportEncode, 20, 120);
        state.finish(inner, 30, 140);
        state.finish(outer, 50, 200);
        assert_eq!(state.epoch, 1);
        state.enter_epoch(2);
        assert_eq!(state.retired_epoch, 1);
        assert_eq!(
            state.retired.iter().map(|value| value.cpu_ns).sum::<u64>(),
            40
        );
        assert!(state.pending.iter().all(|value| value.count == 0));
    }

    #[test]
    fn overflow_is_bounded_and_included_once_in_enclosing_category() {
        let mut state = State::new();
        let mut modes = Vec::new();
        for index in 0..MAX_DEPTH + 4 {
            modes.push(state.push(ObserverKind::Event, index as u64, index as u64));
        }
        assert_eq!(state.depth, MAX_DEPTH);
        assert_eq!(state.overflow_depth, 4);
        assert_eq!(state.overflow_count, 4);
        for mode in modes.into_iter().rev() {
            state.finish(mode, 100, 200);
        }
        assert_eq!(state.depth, 0);
        assert_eq!(state.overflow_depth, 0);
        let pending = state.pending[ObserverKind::Event as usize];
        assert_eq!(pending.count, MAX_DEPTH as u64);
        assert_eq!((pending.cpu_ns, pending.wall_ns), (100, 200));
    }

    #[test]
    fn pending_cannot_be_drained_during_active_guard() {
        reset();
        let completed = Guard::start_at(
            ObserverKind::Event,
            None,
            crate::host::thread_cpu_ns(),
            crate::host::monotonic_ns(),
        );
        drop(completed);
        let outer = Guard::start_at(
            ObserverKind::ScopeCreate,
            None,
            crate::host::thread_cpu_ns(),
            crate::host::monotonic_ns(),
        );
        assert!(take_pending().is_empty());
        drop(outer);
        assert_eq!(take_pending().len(), 2);
    }

    #[test]
    fn suppression_blocks_reentrant_guards() {
        reset();
        {
            let _suppression = Suppression::new();
            assert!(suppressed());
            let nested = Guard::start(ObserverKind::Event);
            assert!(matches!(nested.mode, Mode::Disabled));
        }
        assert!(!suppressed());
        assert!(take_pending().is_empty());
    }

    #[test]
    fn guard_records_actual_thread_cpu() {
        reset();
        if crate::host::thread_cpu_ns() == 0 {
            return;
        }
        let guard = Guard::start_at(
            ObserverKind::TransportEncode,
            None,
            crate::host::thread_cpu_ns(),
            crate::host::monotonic_ns(),
        );
        let mut value = 1_u64;
        for index in 0..100_000_u64 {
            value = std::hint::black_box(value.wrapping_mul(31).wrapping_add(index));
        }
        std::hint::black_box(value);
        drop(guard);
        let segments = take_pending();
        assert_eq!(segments.len(), 1);
        assert!(segments[0].cpu_ns > 0);
        assert!(segments[0].end_ns >= segments[0].start_ns);
        assert_eq!(segments[0].count, 1);
        assert_eq!(segments[0].pid, std::process::id());
        assert_eq!(segments[0].tid, crate::host::tid());
    }
}
