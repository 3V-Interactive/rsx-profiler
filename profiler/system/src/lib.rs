//! Opt-in, bounded physical-resource profiling. None of these observations feeds
//! replicated state, instruction pricing or consensus decisions.
//!
//! `Scope` is deliberately not Send: thread CPU clocks are only meaningful over
//! synchronous work on the same thread. Use `instrument_future` for async work.
mod control;
mod flow;
mod host;
mod observer;
mod report;
mod retention;
mod rounds;
mod types;
mod wire;

use observer::{Guard as ObserverGuard, ObserverKind, ObserverSegment, RetiredOverflow};
pub use rounds::{
    CanisterRoundPass, MAX_ROUND_ITERATIONS, MAX_ROUND_PASSES, MAX_ROUND_SLICES, RoundBudgetConfig,
    RoundIteration, RoundSlice, RoundSliceCapture, RoundSliceNotes, RoundSnapshot, RoundWorker,
    round_slice_note_dirty_copy, round_slice_note_execution,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::io::{Read, Write};
use std::marker::PhantomData;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
pub use types::{Query, RunConfig, StopOptions};
use types::{Record, ResourceSample};

const ENDPOINT_ENV: &str = "IC_SYSTEM_PROFILER_SOCKET";
const CONTROL_ENV: &str = "IC_SYSTEM_PROFILER_CONTROL";
const DISABLED_ENV: &str = "IC_SYSTEM_PROFILER_DISABLED";
const MAX_RUNS: usize = 16;
const MAX_ACTIVE_RUNS: usize = 4;
const MAX_RECORD_BYTES: usize = 60 * 1024;
const GLOBAL_RETAINED_BUDGET: usize = 256 * 1024 * 1024;
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static OBSERVER_EPOCH: AtomicU64 = AtomicU64::new(0);
static RECEIVER_FLUSH_REQUEST: AtomicU64 = AtomicU64::new(0);
static RECEIVER_FLUSH_ACK: AtomicU64 = AtomicU64::new(0);
static RETAINED_BYTES: AtomicUsize = AtomicUsize::new(0);
static LIFECYCLE: Mutex<()> = Mutex::new(());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static THREAD_ID: AtomicU64 = AtomicU64::new(1);
static REMOTE_DROPS: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static SAMPLER_WAKEUPS: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static RECEIVER_READS: AtomicU64 = AtomicU64::new(0);

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn reserve(bytes: usize) -> bool {
    RETAINED_BYTES
        .try_update(Ordering::AcqRel, Ordering::Relaxed, |current| {
            current
                .checked_add(bytes)
                .filter(|total| *total <= GLOBAL_RETAINED_BUDGET)
        })
        .is_ok()
}

fn release(bytes: usize) {
    let _ = RETAINED_BYTES.try_update(Ordering::AcqRel, Ordering::Relaxed, |current| {
        Some(current.saturating_sub(bytes))
    });
}

fn run_retained_bytes(run: &Run) -> usize {
    run.event_retained_bytes
        .saturating_add(run.sample_retained_bytes)
        .saturating_add(run.metric_retained_bytes)
        .saturating_add(
            run.rounds
                .as_ref()
                .map(|store| store.retained_bytes)
                .unwrap_or(0),
        )
}

fn observer_segment_size(segment: &ObserverSegment) -> usize {
    std::mem::size_of::<ObserverSegment>()
        .saturating_add(
            segment
                .canister_id
                .as_ref()
                .map(String::capacity)
                .unwrap_or(0),
        )
        .saturating_add(64)
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Aggregate {
    pub count: u64,
    pub inclusive_cpu_ns: u64,
    pub exclusive_cpu_ns: u64,
    pub wall_ns: u64,
    pub exclusive_wall_ns: u64,
    pub process_ids: BTreeSet<u32>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct PriceAggregate {
    pub rule_id: String,
    pub unit: String,
    pub kind: String,
    pub amount: String,
    pub count: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Run {
    pub id: String,
    pub config: RunConfig,
    pub start_ns: u64,
    pub end_ns: Option<u64>,
    pub foreground_end_ns: Option<u64>,
    pub unix_start_ns: String,
    pub status: String,
    pub stop_reason: Option<String>,
    pub revision: u64,
    #[serde(default)]
    pub last_event_ns: u64,
    pub event_count: u64,
    pub sample_count: u64,
    pub dropped_events: u64,
    pub dropped_samples: u64,
    pub transport_dropped: u64,
    pub boundary_crossing_scopes: u64,
    pub events: VecDeque<Record>,
    pub samples: VecDeque<ResourceSample>,
    pub baseline: ResourceSample,
    pub last: ResourceSample,
    pub aggregates: BTreeMap<String, Aggregate>,
    pub metrics: Vec<Value>,
    pub sample_peak_rss: u64,
    pub sample_peak_pss: Option<u64>,
    pub sample_peak_cgroup_memory: Option<u64>,
    pub counter_resets: u64,
    pub drain_ms: u64,
    pub imported: bool,
    #[serde(default)]
    pub event_retained_bytes: usize,
    #[serde(default)]
    pub sample_retained_bytes: usize,
    #[serde(default)]
    pub metric_retained_bytes: usize,
    #[serde(default)]
    pub pricing_aggregates: BTreeMap<String, PriceAggregate>,
    #[serde(default)]
    pub logical_totals: BTreeMap<String, String>,
    #[serde(default)]
    pub pricing_aggregate_overflow: bool,
    #[serde(default)]
    pub dropped_metrics: u64,
    #[serde(default)]
    pub metric_errors: Vec<String>,
    #[serde(skip)]
    pub sampling_gate: Arc<Mutex<()>>,
    #[serde(default)]
    pub last_memory_detail_ns: u64,
    #[serde(default)]
    pub observer_segments: VecDeque<ObserverSegment>,
    #[serde(default)]
    pub observer_segment_count: u64,
    #[serde(default)]
    pub dropped_observer_segments: u64,
    #[serde(default)]
    pub observer_accounting_overflow: u64,
    #[serde(default)]
    pub observer_accounting_mismatch: u64,
    #[serde(default)]
    pub external_observer_cpu_ns: u64,
    #[serde(default)]
    pub observer_epoch: u64,
    #[serde(default)]
    pub excluded_observer_cpu_ns: u64,
    #[serde(default)]
    pub excluded_observer_segment_count: u64,
    #[serde(default)]
    pub excluded_observer_overflow: RetiredOverflow,
    #[serde(default)]
    pub observer_stop_flush_timed_out: bool,
    #[serde(default)]
    pub rounds: Option<rounds::RoundStore>,
}

#[derive(Default)]
struct Registry {
    runs: BTreeMap<String, Arc<Mutex<Run>>>,
    active: BTreeSet<String>,
    active_handles: Vec<Arc<Mutex<Run>>>,
}

struct Manager {
    registry: Mutex<Registry>,
    sampler_wake: Condvar,
}

fn manager() -> &'static Manager {
    static MANAGER: OnceLock<Manager> = OnceLock::new();
    MANAGER.get_or_init(|| {
        std::thread::Builder::new()
            .name("ic-profile-sample".into())
            .spawn(|| {
                loop {
                    let runs: Vec<_> = {
                        let manager = manager();
                        let mut registry = lock(&manager.registry);
                        while registry.active.is_empty() {
                            registry = manager
                                .sampler_wake
                                .wait(registry)
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                        let (registry, _) = manager
                            .sampler_wake
                            .wait_timeout(registry, Duration::from_millis(20))
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        #[cfg(test)]
                        SAMPLER_WAKEUPS.fetch_add(1, Ordering::Relaxed);
                        registry.active_handles.clone()
                    };
                    for run in runs {
                        let gate = lock(&run).sampling_gate.clone();
                        let _sampling = lock(&gate);
                        let (config, due, detail) = {
                            let run = lock(&run);
                            let now = host::monotonic_ns();
                            (
                                run.config.sampling_config(),
                                run.status == "running"
                                    && now.saturating_sub(run.last.time_ns)
                                        >= run.config.sample_interval_ms * 1_000_000,
                                run.config.memory_detail_interval_ms > 0
                                    && now.saturating_sub(run.last_memory_detail_ns)
                                        >= run.config.memory_detail_interval_ms * 1_000_000,
                            )
                        };
                        if due {
                            let _scope = scope("ic.observability.host_collector");
                            let mut sample = host::sample(&config, 0, detail);
                            sample.time_ns = host::monotonic_ns();
                            let mut run = lock(&run);
                            if run.status == "running" {
                                if detail {
                                    run.last_memory_detail_ns = sample.time_ns;
                                }
                                push_sample(&mut run, sample);
                            }
                        }
                    }
                }
            })
            .ok();
        Manager {
            registry: Mutex::new(Registry::default()),
            sampler_wake: Condvar::new(),
        }
    })
}

#[cfg(unix)]
struct Transport {
    socket_path: String,
    control_path: String,
    control: control::SharedControl,
}

#[cfg(unix)]
static TRANSPORT: OnceLock<Result<Transport, String>> = OnceLock::new();

#[cfg(unix)]
fn transport() -> Result<&'static Transport, String> {
    TRANSPORT
        .get_or_init(|| {
            use std::os::unix::fs::DirBuilderExt;
            use std::os::unix::net::UnixDatagram;
            // Unix-domain paths have a small fixed limit. TMPDIR can be a
            // deeply nested build/run directory, so transport uses /tmp only.
            let directory = std::path::Path::new("/tmp").join(format!(
                "icp-{}-{:x}-{:x}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory)
                .map_err(|e| format!("create profiling transport: {e}"))?;
            let socket_path = directory.join("events.sock");
            let control_path = directory.join("active");
            let control = control::SharedControl::create(&control_path)?;
            let socket = UnixDatagram::bind(&socket_path)
                .map_err(|e| format!("bind profiling transport: {e}"))?;
            std::thread::Builder::new()
                .name("ic-profile-recv".into())
                .spawn(move || {
                    let mut buffer = vec![0_u8; 65_536];
                    let mut last_flush = host::monotonic_ns();
                    let mut packets_since_flush = 0_u32;
                    let mut timeout_enabled = false;
                    loop {
                        let received = socket.recv(&mut buffer);
                        #[cfg(test)]
                        RECEIVER_READS.fetch_add(1, Ordering::Relaxed);
                        if let Ok(size) = received {
                            if ACTIVE.load(Ordering::Relaxed) == 0 {
                                continue;
                            }
                            let observer = ObserverGuard::start(ObserverKind::TransportReceive);
                            if let Some(frame) = wire::decode(&buffer[..size]) {
                                if frame.record.pid != std::process::id() {
                                    let has_observers = !frame.observers.is_empty()
                                        || frame.observer_overflow != 0
                                        || frame.observer_mismatch != 0
                                        || frame.observer_retired_overflow.batches != 0;
                                    let ancestry =
                                        if has_observers || frame.record.kind == "observer_batch" {
                                            frame.record.ancestry.clone()
                                        } else {
                                            Vec::new()
                                        };
                                    let source_pid = frame.record.pid;
                                    let source_start = frame.record.process_start_ticks;
                                    if frame.record.kind != "observer_batch" {
                                        record(frame.record, frame.dropped);
                                    } else if frame.dropped > 0 {
                                        account_remote_loss(
                                            source_pid,
                                            source_start,
                                            &ancestry,
                                            frame.dropped,
                                        );
                                    }
                                    if has_observers {
                                        let mut observers = frame.observers;
                                        observers.retain(|segment| {
                                            segment.pid == source_pid
                                                && segment.process_start_ticks == source_start
                                        });
                                        account_observers(
                                            &observers,
                                            &ancestry,
                                            frame.observer_overflow,
                                            frame.observer_mismatch,
                                        );
                                        account_retired_observer_overflow(
                                            frame.observer_retired_overflow,
                                            source_pid,
                                            source_start,
                                            &ancestry,
                                        );
                                    }
                                }
                            }
                            drop(observer);
                            packets_since_flush = packets_since_flush.saturating_add(1);
                        }
                        let request = RECEIVER_FLUSH_REQUEST.load(Ordering::Acquire);
                        if receiver_flush_due(
                            host::monotonic_ns(),
                            last_flush,
                            packets_since_flush,
                            received.is_err(),
                            request != RECEIVER_FLUSH_ACK.load(Ordering::Relaxed),
                        ) {
                            flush_observers_now();
                            packets_since_flush = 0;
                            last_flush = host::monotonic_ns();
                            RECEIVER_FLUSH_ACK.store(request, Ordering::Release);
                        }
                        // Wake on a pending batch deadline; otherwise park in
                        // recv until a real message or explicit stop wake.
                        let needs_timeout = packets_since_flush != 0;
                        if needs_timeout != timeout_enabled {
                            let _ = socket.set_read_timeout(
                                needs_timeout.then_some(Duration::from_millis(20)),
                            );
                            timeout_enabled = needs_timeout;
                        }
                    }
                })
                .map_err(|e| e.to_string())?;
            Ok(Transport {
                socket_path: socket_path.to_string_lossy().into(),
                control_path: control_path.to_string_lossy().into(),
                control,
            })
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Initializes the parent's bounded local event transport. This does not mutate
/// global environment variables. Child Command builders must explicitly inherit
/// `transport_environment()` before spawning.
pub fn initialize_transport() -> Result<(), String> {
    if hard_disabled() {
        return Ok(());
    }
    if std::env::var_os(ENDPOINT_ENV).is_some() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        transport().map(|_| ())
    }
    #[cfg(not(unix))]
    {
        Ok(())
    }
}

/// Environment values for a launcher/compiler/sandbox Command. An inherited
/// endpoint is kept unchanged through launcher grandchildren.
pub fn transport_environment() -> Vec<(String, String)> {
    if hard_disabled() {
        return Vec::new();
    }
    if let (Ok(socket), Ok(control)) = (std::env::var(ENDPOINT_ENV), std::env::var(CONTROL_ENV)) {
        return vec![(ENDPOINT_ENV.into(), socket), (CONTROL_ENV.into(), control)];
    }
    #[cfg(unix)]
    if let Some(Ok(t)) = TRANSPORT.get() {
        return vec![
            (ENDPOINT_ENV.into(), t.socket_path.clone()),
            (CONTROL_ENV.into(), t.control_path.clone()),
        ];
    }
    Vec::new()
}

fn set_control(active: bool) {
    #[cfg(unix)]
    if std::env::var_os(ENDPOINT_ENV).is_none() {
        if let Ok(t) = transport() {
            t.control
                .store(active, OBSERVER_EPOCH.load(Ordering::Acquire));
        }
    }
}

#[derive(Serialize, Deserialize)]
struct RemoteFrame {
    record: Record,
    dropped: u64,
    #[serde(default)]
    observers: Vec<ObserverSegment>,
    #[serde(default)]
    observer_overflow: u64,
    #[serde(default)]
    observer_mismatch: u64,
    #[serde(default)]
    observer_retired_overflow: RetiredOverflow,
}

struct Remote {
    #[cfg(unix)]
    socket: std::os::unix::net::UnixDatagram,
}

fn remote() -> Option<&'static Remote> {
    static REMOTE: OnceLock<Option<Remote>> = OnceLock::new();
    REMOTE
        .get_or_init(|| {
            let endpoint = std::env::var(ENDPOINT_ENV).ok()?;
            #[cfg(unix)]
            {
                let socket = std::os::unix::net::UnixDatagram::unbound().ok()?;
                socket.connect(endpoint).ok()?;
                socket.set_nonblocking(true).ok()?;
                Some(Remote { socket })
            }
            #[cfg(not(unix))]
            {
                let _ = endpoint;
                None
            }
        })
        .as_ref()
}

struct ThreadState {
    incarnation: u64,
    stack: Vec<Frame>,
    last_observer_flush_ns: u64,
}

struct Frame {
    id: String,
    child_cpu_ns: u64,
    child_wall_ns: u64,
    context: BTreeMap<String, Value>,
}

thread_local! {
    static ENCODE_BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    #[cfg(not(test))]
    static THREAD: RefCell<ThreadState> = const { RefCell::new(ThreadState { incarnation: 0, stack: Vec::new(), last_observer_flush_ns: 0 }) };
    #[cfg(test)]
    static THREAD: RefCell<ThreadState> = {
        tests::note_profiler_tls_initialization();
        RefCell::new(ThreadState { incarnation: 0, stack: Vec::new(), last_observer_flush_ns: 0 })
    };
}

/// The normal recording-off path is atomic loads only after one-time setup.
/// Children map the host-only control once, so already-running processes observe
/// start/stop immediately without polling files, clocks, locks, or thread state.
#[inline]
pub fn enabled() -> bool {
    !hard_disabled() && (ACTIVE.load(Ordering::Relaxed) != 0 || remote_control_word() & 1 != 0)
}

/// Host monotonic bound for an opt-in typed scheduler observation.
pub fn round_clock_ns() -> u64 {
    host::monotonic_ns()
}

/// Retains one completed local scheduler round independently of generic events
/// and sandbox transport. It never changes scheduling, charges, or state.
pub fn record_round(mut snapshot: RoundSnapshot) {
    if !enabled() {
        return;
    }
    let _scope = scope("ic.observability.rounds");
    rounds::bound(&mut snapshot);
    let valid = rounds::valid(&snapshot);
    let config = std::mem::take(&mut snapshot.config);
    let encoded_config = serde_json::to_vec(&config).unwrap_or_default();
    let hash = encoded_config
        .iter()
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        });
    let config_id = format!("round-config-{hash:016x}");
    let row = rounds::StoredRound {
        id: format!(
            "round:{}:{}:{}",
            std::process::id(),
            snapshot.round,
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ),
        pid: std::process::id(),
        config_id: config_id.clone(),
        snapshot,
    };
    let handles = lock(&manager().registry).active_handles.clone();
    for handle in handles {
        let mut run = lock(&handle);
        if run.status != "running" || !owns_source(&run, row.pid, own_start_ticks(), own_ancestry())
        {
            continue;
        }
        let budget = run.config.max_retained_bytes / 8;
        let capture_start = run.start_ns;
        let Some(store) = &mut run.rounds else {
            continue;
        };
        if !valid {
            store.rejected_rounds = store.rejected_rounds.saturating_add(1);
        } else if row.snapshot.start_ns < capture_start {
            store.boundary_crossing_rounds = store.boundary_crossing_rounds.saturating_add(1);
        } else {
            store.observed_rounds = store.observed_rounds.saturating_add(1);
            let new_config = !store.configurations.contains_key(&config_id);
            if new_config && store.configurations.len() >= 32 {
                store.configuration_limit_reached = true;
                store.dropped_rounds = store.dropped_rounds.saturating_add(1);
                run.revision += 1;
                continue;
            }
            let mut owned = row.clone();
            let config_bytes = if new_config {
                rounds::config_size(&config)
                    .saturating_add(config_id.capacity())
                    .saturating_add(128)
            } else {
                0
            };
            rounds::trim_for_budget(&mut owned, budget.saturating_sub(config_bytes));
            let bytes = rounds::retained_size(&owned).saturating_add(config_bytes);
            while !store.rows.is_empty()
                && (store.rows.len() >= rounds::MAX_ROUNDS
                    || store.retained_bytes.saturating_add(bytes) > budget)
            {
                if let Some(old) = store.rows.pop_front() {
                    let old_bytes = rounds::retained_size(&old);
                    store.retained_bytes = store.retained_bytes.saturating_sub(old_bytes);
                    store.dropped_rounds = store.dropped_rounds.saturating_add(1);
                    release(old_bytes);
                }
            }
            if store.retained_bytes.saturating_add(bytes) > budget || !reserve(bytes) {
                store.dropped_rounds = store.dropped_rounds.saturating_add(1);
            } else {
                if new_config {
                    store
                        .configurations
                        .insert(config_id.clone(), config.clone());
                }
                store.retained_bytes = store.retained_bytes.saturating_add(bytes);
                store.rows.push_back(owned);
                run.last_event_ns = run.last_event_ns.max(row.snapshot.end_ns);
            }
        }
        run.revision += 1;
    }
}

#[inline]
fn hard_disabled() -> bool {
    static DISABLED: OnceLock<bool> = OnceLock::new();
    *DISABLED.get_or_init(|| std::env::var_os(DISABLED_ENV).is_some_and(|v| v == "1"))
}

#[inline]
fn remote_control_word() -> u64 {
    static REMOTE_CONTROL: OnceLock<Option<control::SharedControl>> = OnceLock::new();
    REMOTE_CONTROL
        .get_or_init(|| {
            std::env::var_os(CONTROL_ENV)
                .and_then(|path| control::SharedControl::open(std::path::Path::new(&path)).ok())
        })
        .as_ref()
        .map(control::SharedControl::load)
        .unwrap_or(0)
}

fn observer_epoch() -> u64 {
    if ACTIVE.load(Ordering::Relaxed) != 0 {
        OBSERVER_EPOCH.load(Ordering::Acquire)
    } else {
        remote_control_word() >> 1
    }
}

#[inline]
fn observer_enabled() -> bool {
    enabled()
}

fn native_observer_parent() -> Option<String> {
    THREAD
        .try_with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|state| state.stack.last().map(|frame| frame.id.clone()))
        })
        .ok()
        .flatten()
}

fn exclude_observer_cpu(parent_id: &str, cpu_ns: u64, wall_ns: u64) {
    let _ = THREAD.try_with(|cell| {
        if let Ok(mut state) = cell.try_borrow_mut() {
            if let Some(parent) = state.stack.iter_mut().find(|frame| frame.id == parent_id) {
                parent.child_cpu_ns = parent.child_cpu_ns.saturating_add(cpu_ns);
                parent.child_wall_ns = parent.child_wall_ns.saturating_add(wall_ns);
            }
        }
    });
}

pub struct Scope {
    active: Option<ActiveScope>,
    _not_send: PhantomData<Rc<()>>,
}

struct ActiveScope {
    record: Record,
    cpu_start_ns: u64,
}

/// Measures synchronous work. The disabled path does not allocate a record.
pub fn scope(component: &'static str) -> Scope {
    if !enabled() {
        return Scope {
            active: None,
            _not_send: PhantomData,
        };
    }
    let observer = ObserverGuard::start(ObserverKind::ScopeCreate);
    let mut record = Record {
        id: format!(
            "{}:{}:{}",
            std::process::id(),
            own_start_ticks(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ),
        component_id: component.into(),
        operation: "scope".into(),
        kind: "scope".into(),
        pid: std::process::id(),
        tid: host::tid(),
        process_start_ticks: own_start_ticks(),
        ancestry: own_ancestry().clone(),
        start_ns: host::monotonic_ns(),
        ..Default::default()
    };
    THREAD.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.incarnation == 0 {
            state.incarnation = THREAD_ID.fetch_add(1, Ordering::Relaxed);
        }
        record.thread_incarnation = state.incarnation;
        record.parent_id = state.stack.last().map(|f| f.id.clone());
        record.attributes = state
            .stack
            .last()
            .map(|f| f.context.clone())
            .unwrap_or_default();
        state.stack.push(Frame {
            id: record.id.clone(),
            child_cpu_ns: 0,
            child_wall_ns: 0,
            context: record.attributes.clone(),
        });
    });
    drop(observer);
    Scope {
        active: Some(ActiveScope {
            record,
            cpu_start_ns: host::thread_cpu_ns(),
        }),
        _not_send: PhantomData,
    }
}

pub fn scope_with(component: &'static str, attributes: Value) -> Scope {
    let mut result = scope(component);
    if result.active.is_none() {
        return result;
    }
    let _observer = ObserverGuard::start(ObserverKind::ScopeAttribute);
    if let (Some(active), Some(values)) = (&mut result.active, attributes.as_object()) {
        for (key, value) in values.iter().take(32) {
            active
                .record
                .attributes
                .insert(bounded_text(key.clone(), 96), bounded_value(value.clone()));
        }
    }
    result.refresh_context();
    result
}

impl Scope {
    pub fn attr(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        if self.active.is_none() {
            return self;
        }
        let _observer = ObserverGuard::start(ObserverKind::ScopeAttribute);
        if let Some(active) = &mut self.active {
            if active.record.attributes.len() < 32 {
                let key = bounded_text(key.into(), 96);
                let value = bounded_value(value.into());
                if context_key(&key) {
                    THREAD.with(|cell| {
                        let mut state = cell.borrow_mut();
                        if let Some(frame) =
                            state.stack.iter_mut().find(|f| f.id == active.record.id)
                        {
                            frame.context.insert(key.clone(), value.clone());
                        }
                    });
                }
                active.record.attributes.insert(key, value);
            }
        }
        self
    }

    fn refresh_context(&self) {
        if let Some(active) = &self.active {
            THREAD.with(|cell| {
                let mut state = cell.borrow_mut();
                if let Some(frame) = state.stack.iter_mut().find(|f| f.id == active.record.id) {
                    frame.context = active
                        .record
                        .attributes
                        .iter()
                        .filter(|(key, _)| context_key(key))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                }
            });
        }
    }
}

fn context_key(key: &str) -> bool {
    matches!(
        key,
        "canister_id"
            | "subnet_id"
            | "instance_id"
            | "request_id"
            | "call_id"
            | "callback_id"
            | "logical_execution_id"
            | "attempt_id"
            | "slice_id"
            | "round"
            | "cohort"
            | "ingress_path"
            | "method"
    )
}

fn bounded_text(mut value: String, max_chars: usize) -> String {
    if value.len() > max_chars {
        if let Some((end, _)) = value.char_indices().nth(max_chars) {
            value.truncate(end);
        }
    }
    value
}

fn bounded_value(value: Value) -> Value {
    match value {
        Value::String(value) => Value::String(bounded_text(value, 4_096)),
        Value::Array(values) if values.len() > 64 => {
            Value::Array(values.into_iter().take(64).collect())
        }
        value => value,
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let Some(mut active) = self.active.take() else {
            return;
        };
        active.record.end_ns = host::monotonic_ns();
        active.record.cpu_ns = host::thread_cpu_ns().saturating_sub(active.cpu_start_ns);
        let observer =
            ObserverGuard::with_owner(ObserverKind::ScopeDrop, active.record.parent_id.clone());
        let wall = active.record.end_ns.saturating_sub(active.record.start_ns);
        THREAD.with(|cell| {
            let mut state = cell.borrow_mut();
            if let Some(index) = state.stack.iter().rposition(|f| f.id == active.record.id) {
                let frame = state.stack.remove(index);
                active.record.exclusive_cpu_ns =
                    active.record.cpu_ns.saturating_sub(frame.child_cpu_ns);
                active.record.exclusive_wall_ns = wall.saturating_sub(frame.child_wall_ns);
                if let Some(parent) = state.stack.last_mut() {
                    parent.child_cpu_ns = parent.child_cpu_ns.saturating_add(active.record.cpu_ns);
                    parent.child_wall_ns = parent.child_wall_ns.saturating_add(wall);
                }
                if index != state.stack.len() {
                    active
                        .record
                        .attributes
                        .insert("scope_stack_mismatch".into(), Value::Bool(true));
                }
            }
        });
        emit(active.record);
        drop(observer);
        flush_observers();
    }
}

pub struct InstrumentedFuture<F> {
    component: &'static str,
    future: F,
}

/// Each poll gets its own synchronous CPU segment; no guard survives Pending.
pub fn instrument_future<F: Future>(component: &'static str, future: F) -> InstrumentedFuture<F> {
    InstrumentedFuture { component, future }
}

/// Instrument an existing async body without changing its source layout.
/// Each poll uses the same synchronous scopes as [`instrument_future`].
#[macro_export]
macro_rules! instrument_async {
    ($component:expr; $($body:tt)*) => {
        $crate::instrument_future($component, async move { $($body)* }).await
    };
}

impl<F: Future> Future for InstrumentedFuture<F> {
    type Output = F::Output;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // SAFETY: the future field is structurally pinned and never moved out.
        let this = unsafe { self.get_unchecked_mut() };
        let _scope = scope(this.component).attr("kind", "async_poll");
        // SAFETY: `future` stays pinned with the enclosing wrapper.
        unsafe { Pin::new_unchecked(&mut this.future) }.poll(cx)
    }
}

pub fn event(component: &'static str, operation: &str, attributes: Value) {
    if !enabled() {
        return;
    }
    let observer = ObserverGuard::start(ObserverKind::Event);
    let mut record = event_record(component, operation);
    if let Some(values) = attributes.as_object() {
        for (key, value) in values.iter().take(32) {
            record
                .attributes
                .insert(bounded_text(key.clone(), 96), bounded_value(value.clone()));
        }
    }
    emit(record);
    drop(observer);
    flush_observers();
}

fn event_record(component: &'static str, operation: &str) -> Record {
    let mut record = Record {
        id: format!(
            "{}:{}:{}",
            std::process::id(),
            own_start_ticks(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ),
        component_id: component.into(),
        operation: bounded_text(operation.into(), 128),
        kind: "event".into(),
        pid: std::process::id(),
        tid: host::tid(),
        process_start_ticks: own_start_ticks(),
        ancestry: own_ancestry().clone(),
        start_ns: host::monotonic_ns(),
        ..Default::default()
    };
    record.end_ns = record.start_ns;
    THREAD.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.incarnation == 0 {
            state.incarnation = THREAD_ID.fetch_add(1, Ordering::Relaxed);
        }
        record.thread_incarnation = state.incarnation;
        record.parent_id = state.stack.last().map(|f| f.id.clone());
        record.attributes = state
            .stack
            .last()
            .map(|f| f.context.clone())
            .unwrap_or_default();
    });
    record
}

pub fn event_fields(component: &'static str, operation: &str, fields: &[(&str, String)]) {
    if enabled() {
        let observer = ObserverGuard::start(ObserverKind::Event);
        let mut record = event_record(component, operation);
        // Preserve first-32, full-key deduplication and sorted truncation
        // semantics without building and then cloning an intermediate JSON map.
        let fields: BTreeMap<_, _> = fields.iter().take(32).map(|(k, v)| (*k, v)).collect();
        for (key, value) in fields {
            record.attributes.insert(
                bounded_text(key.into(), 96),
                Value::String(bounded_text(value.clone(), 4_096)),
            );
        }
        emit(record);
        drop(observer);
        flush_observers();
    }
}

fn own_start_ticks() -> u64 {
    static START: OnceLock<u64> = OnceLock::new();
    *START.get_or_init(|| host::process_start_ticks(std::process::id()))
}

fn own_ancestry() -> &'static Vec<(u32, u64)> {
    static ANCESTRY: OnceLock<Vec<(u32, u64)>> = OnceLock::new();
    ANCESTRY.get_or_init(|| host::ancestry(std::process::id()))
}

fn send_frame(frame: &RemoteFrame) -> bool {
    let Some(remote) = remote() else {
        return false;
    };
    #[cfg(unix)]
    {
        ENCODE_BUFFER.with(|cell| {
            let mut buffer = cell.borrow_mut();
            wire::encode(frame, &mut buffer) && remote.socket.send(&buffer).is_ok()
        })
    }
    #[cfg(not(unix))]
    {
        let _ = (remote, frame);
        false
    }
}

fn emit(value: Record) {
    if remote().is_some() {
        if ACTIVE.load(Ordering::Relaxed) != 0 {
            record(value.clone(), 0);
        }
        let _observer = ObserverGuard::start(ObserverKind::TransportEncode);
        let dropped = REMOTE_DROPS.swap(0, Ordering::Relaxed);
        let frame = RemoteFrame {
            record: value,
            dropped,
            observers: Vec::new(),
            observer_overflow: 0,
            observer_mismatch: 0,
            observer_retired_overflow: RetiredOverflow::default(),
        };
        if !send_frame(&frame) {
            REMOTE_DROPS.fetch_add(dropped.saturating_add(1), Ordering::Relaxed);
        }
    } else if ACTIVE.load(Ordering::Relaxed) != 0 {
        record(value, 0);
    }
}

fn owns_source(run: &Run, pid: u32, start: u64, ancestry: &[(u32, u64)]) -> bool {
    run.config.pinned_processes.get(&pid) == Some(&start)
        || (run.config.include_descendants
            && (run
                .last
                .processes
                .iter()
                .any(|p| p.pid == pid && p.start_ticks == start)
                || ancestry.iter().any(|(parent, stamp)| {
                    run.last
                        .processes
                        .iter()
                        .any(|p| p.pid == *parent && p.start_ticks == *stamp)
                })))
}

fn account_remote_loss(pid: u32, start: u64, ancestry: &[(u32, u64)], count: u64) {
    let runs = lock(&manager().registry).active_handles.clone();
    for handle in runs {
        let mut run = lock(&handle);
        if run.status == "running" && owns_source(&run, pid, start, ancestry) {
            run.transport_dropped = run.transport_dropped.saturating_add(count);
            run.revision += 1;
        }
    }
}

fn account_observers(
    segments: &[ObserverSegment],
    ancestry: &[(u32, u64)],
    overflow: u64,
    mismatch: u64,
) {
    if segments.is_empty() && overflow == 0 && mismatch == 0 {
        return;
    }
    let runs = lock(&manager().registry).active_handles.clone();
    for handle in runs {
        let mut run = lock(&handle);
        if run.status != "running" {
            continue;
        }
        run.observer_accounting_overflow =
            run.observer_accounting_overflow.saturating_add(overflow);
        run.observer_accounting_mismatch =
            run.observer_accounting_mismatch.saturating_add(mismatch);
        for segment in segments {
            let Some(kind) = ObserverKind::from_index(segment.kind) else {
                continue;
            };
            if segment.end_ns < segment.start_ns {
                run.observer_accounting_mismatch += 1;
                continue;
            }
            if !owns_source(&run, segment.pid, segment.process_start_ticks, ancestry) {
                if segment.pid == std::process::id() {
                    run.external_observer_cpu_ns =
                        run.external_observer_cpu_ns.saturating_add(segment.cpu_ns);
                }
                continue;
            }
            // A completed flush can remain in TLS after a capture finishes.
            // Preserve its measured CPU as excluded evidence; it is neither
            // work in this capture nor an execution scope crossing its start.
            if (segment.epoch != 0 && segment.epoch != run.observer_epoch)
                || segment.end_ns <= run.start_ns
            {
                run.excluded_observer_cpu_ns =
                    run.excluded_observer_cpu_ns.saturating_add(segment.cpu_ns);
                run.excluded_observer_segment_count =
                    run.excluded_observer_segment_count.saturating_add(1);
                run.revision += 1;
                continue;
            }
            if segment.start_ns < run.start_ns {
                run.boundary_crossing_scopes += 1;
                continue;
            }
            let a = run.aggregates.entry(kind.component().into()).or_default();
            a.count = a.count.saturating_add(segment.count);
            a.inclusive_cpu_ns = a.inclusive_cpu_ns.saturating_add(segment.cpu_ns);
            a.exclusive_cpu_ns = a.exclusive_cpu_ns.saturating_add(segment.cpu_ns);
            a.wall_ns = a.wall_ns.saturating_add(segment.wall_ns);
            a.exclusive_wall_ns = a.exclusive_wall_ns.saturating_add(segment.wall_ns);
            a.process_ids.insert(segment.pid);
            run.observer_segment_count = run.observer_segment_count.saturating_add(1);
            run.revision += 1;
            run.last_event_ns = run.last_event_ns.max(segment.end_ns);
            let bytes = observer_segment_size(segment);
            if run.observer_segments.len() >= run.config.max_events
                || run.event_retained_bytes.saturating_add(bytes)
                    > run.config.max_retained_bytes / 2
                || !reserve(bytes)
            {
                run.dropped_observer_segments += 1;
            } else {
                run.event_retained_bytes += bytes;
                run.observer_segments.push_back(segment.clone());
            }
        }
    }
}

fn account_retired_observer_overflow(
    value: RetiredOverflow,
    pid: u32,
    start: u64,
    ancestry: &[(u32, u64)],
) {
    if value.batches == 0 {
        return;
    }
    let runs = lock(&manager().registry).active_handles.clone();
    for handle in runs {
        let mut run = lock(&handle);
        if run.status != "running" || !owns_source(&run, pid, start, ancestry) {
            continue;
        }
        run.excluded_observer_cpu_ns = run.excluded_observer_cpu_ns.saturating_add(value.cpu_ns);
        let excluded = &mut run.excluded_observer_overflow;
        excluded.cpu_ns = excluded.cpu_ns.saturating_add(value.cpu_ns);
        excluded.wall_ns = excluded.wall_ns.saturating_add(value.wall_ns);
        excluded.count = excluded.count.saturating_add(value.count);
        excluded.batches = excluded.batches.saturating_add(value.batches);
        run.revision += 1;
    }
}

fn flush_observers() {
    let now = host::monotonic_ns();
    let due = THREAD
        .try_with(|cell| {
            let Ok(mut state) = cell.try_borrow_mut() else {
                return false;
            };
            if state.stack.is_empty()
                || now.saturating_sub(state.last_observer_flush_ns) >= 100_000_000
            {
                state.last_observer_flush_ns = now;
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if !due {
        return;
    }
    flush_observers_now();
}

fn receiver_flush_due(
    now: u64,
    last_flush: u64,
    packets: u32,
    receive_timeout: bool,
    explicitly_requested: bool,
) -> bool {
    explicitly_requested
        || (packets != 0
            && (packets >= 16 || now.saturating_sub(last_flush) >= 20_000_000 || receive_timeout))
}

fn flush_receiver_before_stop() -> bool {
    #[cfg(unix)]
    if let Some(Ok(transport)) = TRANSPORT.get() {
        let requested = RECEIVER_FLUSH_REQUEST.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(wake) = std::os::unix::net::UnixDatagram::unbound() {
            let _ = wake.send_to(&[], &transport.socket_path);
        }
        let deadline = host::monotonic_ns().saturating_add(20_000_000);
        while RECEIVER_FLUSH_ACK.load(Ordering::Acquire) < requested
            && host::monotonic_ns() < deadline
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        return RECEIVER_FLUSH_ACK.load(Ordering::Acquire) >= requested;
    }
    true
}

fn flush_observers_now() {
    let segments = observer::take_pending();
    let overflow = observer::take_overflow_count();
    let mismatch = observer::take_mismatch_count();
    let retired_overflow = observer::take_retired_overflow();
    if segments.is_empty() && overflow == 0 && mismatch == 0 && retired_overflow.batches == 0 {
        return;
    }
    let guard = ObserverGuard::start(ObserverKind::Flush);
    if ACTIVE.load(Ordering::Relaxed) != 0 {
        account_observers(&segments, own_ancestry(), overflow, mismatch);
        account_retired_observer_overflow(
            retired_overflow,
            std::process::id(),
            own_start_ticks(),
            own_ancestry(),
        );
    }
    if remote().is_some()
        && (!segments.is_empty() || overflow != 0 || mismatch != 0 || retired_overflow.batches != 0)
    {
        let dropped = REMOTE_DROPS.swap(0, Ordering::Relaxed);
        let frame = RemoteFrame {
            record: Record {
                id: format!(
                    "observer:{}:{}",
                    std::process::id(),
                    NEXT_ID.fetch_add(1, Ordering::Relaxed)
                ),
                kind: "observer_batch".into(),
                pid: std::process::id(),
                process_start_ticks: own_start_ticks(),
                ancestry: own_ancestry().clone(),
                ..Default::default()
            },
            dropped,
            observers: segments,
            observer_overflow: overflow,
            observer_mismatch: mismatch,
            observer_retired_overflow: retired_overflow,
        };
        if !send_frame(&frame) {
            REMOTE_DROPS.fetch_add(dropped.saturating_add(1), Ordering::Relaxed);
            observer::put_back_pending(frame.observers);
            observer::put_back_retired_overflow(frame.observer_retired_overflow);
        }
    }
    drop(guard);
}

fn record(value: Record, transport_dropped: u64) {
    let _observer = ObserverGuard::start(ObserverKind::RecordIngest);
    if value.component_id.len() > 128
        || value.id.len() > 256
        || value.operation.len() > 128
        || value.end_ns < value.start_ns
    {
        return;
    }
    let mut bytes = None;
    let runs: Vec<_> = {
        let registry = lock(&manager().registry);
        registry.active_handles.clone()
    };
    let last_run = runs.len().saturating_sub(1);
    for (run_index, run) in runs.into_iter().enumerate() {
        let mut run = lock(&run);
        if run.status != "running" {
            continue;
        }
        if value.start_ns < run.start_ns {
            run.boundary_crossing_scopes += 1;
            continue;
        }
        let root = run.config.root_pid.unwrap_or_else(std::process::id);
        let owned =
            run.config.pinned_processes.get(&value.pid) == Some(&value.process_start_ticks)
                || (run.config.include_descendants
                    && (run.last.processes.iter().any(|p| {
                        p.pid == value.pid && p.start_ticks == value.process_start_ticks
                    }) || value.ancestry.iter().any(|(pid, start)| {
                        run.last
                            .processes
                            .iter()
                            .any(|p| p.pid == *pid && p.start_ticks == *start)
                    }) || (run.config.pinned_processes.get(&root)
                        == Some(&host::process_start_ticks(root))
                        && host::descendant(value.pid, root))));
        if !owned {
            continue;
        }
        run.transport_dropped = run.transport_dropped.saturating_add(transport_dropped);
        run.event_count += 1;
        run.revision += 1;
        run.last_event_ns = run.last_event_ns.max(value.end_ns);
        update_pricing(&mut run, &value);
        if run.aggregates.len() < 512 || run.aggregates.contains_key(&value.component_id) {
            let a = run
                .aggregates
                .entry(value.component_id.clone())
                .or_default();
            a.count += 1;
            a.inclusive_cpu_ns = a.inclusive_cpu_ns.saturating_add(value.cpu_ns);
            a.exclusive_cpu_ns = a.exclusive_cpu_ns.saturating_add(value.exclusive_cpu_ns);
            a.wall_ns = a
                .wall_ns
                .saturating_add(value.end_ns.saturating_sub(value.start_ns));
            a.exclusive_wall_ns = a.exclusive_wall_ns.saturating_add(value.exclusive_wall_ns);
            a.process_ids.insert(value.pid);
        }
        if run.events.len() >= run.config.max_events
            || run.event_retained_bytes >= run.config.max_retained_bytes / 2
        {
            run.dropped_events += 1;
            continue;
        }
        let bytes = *bytes.get_or_insert_with(|| retention::record(&value));
        if run.event_retained_bytes.saturating_add(bytes) > run.config.max_retained_bytes / 2
            || !reserve(bytes)
        {
            run.dropped_events += 1;
        } else {
            run.event_retained_bytes += bytes;
            if run_index == last_run {
                run.events.push_back(value);
                return;
            }
            run.events.push_back(value.clone());
        }
    }
}

fn push_sample(run: &mut Run, sample: ResourceSample) {
    if sample.user_ns < run.last.user_ns || sample.system_ns < run.last.system_ns {
        run.counter_resets += 1;
    }
    run.sample_peak_rss = run.sample_peak_rss.max(sample.rss_bytes);
    if let Some(value) = sample.pss_bytes {
        run.sample_peak_pss = Some(run.sample_peak_pss.unwrap_or(0).max(value));
    }
    if let Some(value) = sample.cgroup_memory_bytes {
        run.sample_peak_cgroup_memory = Some(run.sample_peak_cgroup_memory.unwrap_or(0).max(value));
    }
    run.sample_count += 1;
    run.revision += 1;
    run.last = sample.clone();
    let bytes = retention::sample(&sample);
    while !run.samples.is_empty()
        && (run.samples.len() >= run.config.max_samples
            || run.sample_retained_bytes.saturating_add(bytes) > run.config.max_retained_bytes / 8)
    {
        if let Some(old) = run.samples.pop_front() {
            let old_bytes = retention::sample(&old);
            run.sample_retained_bytes = run.sample_retained_bytes.saturating_sub(old_bytes);
            release(old_bytes);
        }
        run.dropped_samples += 1;
    }
    if bytes <= run.config.max_retained_bytes / 8 && reserve(bytes) {
        run.sample_retained_bytes += bytes;
        run.samples.push_back(sample);
    } else {
        run.dropped_samples += 1;
    }
}

fn update_pricing(run: &mut Run, value: &Record) {
    let number = |key: &str| {
        value.attributes.get(key).and_then(|v| {
            v.as_str()
                .and_then(|s| s.parse::<u128>().ok())
                .or_else(|| v.as_u64().map(u128::from))
        })
    };
    if value.operation == "execution_end" {
        if let Some(amount) = number("instructions") {
            add_total(
                &mut run.logical_totals,
                "ic_instructions",
                amount,
                &mut run.pricing_aggregate_overflow,
            );
        }
    }
    if value.operation == "slice_charged" {
        if let Some(amount) = number("amount") {
            add_total(
                &mut run.logical_totals,
                "slice_round_instructions",
                amount,
                &mut run.pricing_aggregate_overflow,
            );
        }
    }
    if value.operation == "runtime_cost" {
        let field = |key| {
            value
                .attributes
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let (rule_id, unit, kind) = (field("rule_id"), field("unit"), field("kind"));
        let Some(amount) = number("amount") else {
            run.pricing_aggregate_overflow = true;
            return;
        };
        let key = format!("{rule_id}:{unit}:{kind}");
        if run.pricing_aggregates.len() >= 512 && !run.pricing_aggregates.contains_key(&key) {
            run.pricing_aggregate_overflow = true;
            return;
        }
        let row = run
            .pricing_aggregates
            .entry(key)
            .or_insert_with(|| PriceAggregate {
                rule_id,
                unit,
                kind,
                amount: "0".into(),
                count: 0,
            });
        if let Some(total) = row
            .amount
            .parse::<u128>()
            .ok()
            .and_then(|n| n.checked_add(amount))
        {
            row.amount = total.to_string();
        } else {
            run.pricing_aggregate_overflow = true;
        }
        row.count = row.count.saturating_add(1);
    }
}

fn add_total(totals: &mut BTreeMap<String, String>, key: &str, amount: u128, overflow: &mut bool) {
    let entry = totals.entry(key.to_string()).or_insert_with(|| "0".into());
    if let Some(total) = entry
        .parse::<u128>()
        .ok()
        .and_then(|n| n.checked_add(amount))
    {
        *entry = total.to_string();
    } else {
        *overflow = true;
    }
}

pub fn start(mut config: RunConfig) -> Result<Value, String> {
    if hard_disabled() {
        return Err(format!(
            "whole-system profiling disabled by {DISABLED_ENV}=1"
        ));
    }
    let _lifecycle = lock(&LIFECYCLE);
    if config.name.len() > 256 {
        return Err("profile name exceeds 256 bytes".into());
    }
    if !(10..=60_000).contains(&config.sample_interval_ms) {
        return Err("sample_interval_ms must be 10..60000".into());
    }
    if config.memory_detail_interval_ms > 60_000 {
        return Err("memory_detail_interval_ms must be 0..60000".into());
    }
    if !matches!(config.metrics_level.as_str(), "none" | "standard" | "full") {
        return Err("metrics_level must be none, standard or full".into());
    }
    if !(1..=200_000).contains(&config.max_events) || !(2..=20_000).contains(&config.max_samples) {
        return Err("max_events must be 1..200000 and max_samples 2..20000".into());
    }
    if config.extra_pids.len() > 128 {
        return Err("at most 128 extra PIDs may be observed".into());
    }
    if !(1024 * 1024..=128 * 1024 * 1024).contains(&config.max_retained_bytes) {
        return Err("max_retained_bytes must be 1..128 MiB".into());
    }
    if retention::value(&config.metadata) > 1024 * 1024 {
        return Err("metadata exceeds 1 MiB".into());
    }
    config.root_pid = Some(config.root_pid.unwrap_or_else(std::process::id));
    if host::process(config.root_pid.unwrap(), false).is_none() {
        return Err("root_pid is unavailable or not readable".into());
    }
    config.pinned_processes.clear();
    for pid in std::iter::once(config.root_pid.unwrap()).chain(config.extra_pids.iter().copied()) {
        let incarnation = host::process_start_ticks(pid);
        if incarnation == 0 {
            return Err(format!("target process {pid} is unavailable"));
        }
        config.pinned_processes.insert(pid, incarnation);
    }
    initialize_transport()?;
    let first = {
        let registry = lock(&manager().registry);
        if registry.runs.len() >= MAX_RUNS {
            return Err(
                "run retention is full; delete a stopped run before starting another".into(),
            );
        }
        if registry.active.len() >= MAX_ACTIVE_RUNS {
            return Err("at most four captures may be active".into());
        }
        registry.active.is_empty()
    };
    if first {
        OBSERVER_EPOCH.fetch_add(1, Ordering::AcqRel);
    }
    let mut baseline = host::sample(&config, 0, config.memory_detail_interval_ms > 0);
    let begin = host::monotonic_ns();
    baseline.time_ns = begin;
    let baseline_bytes = retention::sample(&baseline);
    if !reserve(baseline_bytes) {
        if first {
            set_control(false);
        }
        return Err("global retained profiling budget is full; delete a stopped run".into());
    }
    let id = format!(
        "run-{}-{}-{}",
        std::process::id(),
        begin,
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    );
    let run = Run {
        id: id.clone(),
        config,
        start_ns: begin,
        end_ns: None,
        foreground_end_ns: None,
        unix_start_ns: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_string(),
        status: "running".into(),
        stop_reason: None,
        revision: 1,
        last_event_ns: begin,
        event_count: 0,
        sample_count: 1,
        dropped_events: 0,
        dropped_samples: 0,
        transport_dropped: 0,
        boundary_crossing_scopes: 0,
        events: VecDeque::new(),
        samples: VecDeque::from([baseline.clone()]),
        sample_peak_rss: baseline.rss_bytes,
        sample_peak_pss: baseline.pss_bytes,
        sample_peak_cgroup_memory: baseline.cgroup_memory_bytes,
        baseline: baseline.clone(),
        last: baseline,
        aggregates: BTreeMap::new(),
        metrics: Vec::new(),
        counter_resets: 0,
        drain_ms: 0,
        imported: false,
        event_retained_bytes: 0,
        sample_retained_bytes: baseline_bytes,
        metric_retained_bytes: 0,
        pricing_aggregates: BTreeMap::new(),
        logical_totals: BTreeMap::new(),
        pricing_aggregate_overflow: false,
        dropped_metrics: 0,
        metric_errors: Vec::new(),
        sampling_gate: Arc::new(Mutex::new(())),
        last_memory_detail_ns: begin,
        observer_segments: VecDeque::new(),
        observer_segment_count: 0,
        dropped_observer_segments: 0,
        observer_accounting_overflow: 0,
        observer_accounting_mismatch: 0,
        external_observer_cpu_ns: 0,
        observer_epoch: OBSERVER_EPOCH.load(Ordering::Acquire),
        excluded_observer_cpu_ns: 0,
        excluded_observer_segment_count: 0,
        excluded_observer_overflow: RetiredOverflow::default(),
        observer_stop_flush_timed_out: false,
        rounds: Some(rounds::RoundStore::default()),
    };
    let result = report::base(&run, &Query::default());
    let mut registry = lock(&manager().registry);
    let handle = Arc::new(Mutex::new(run));
    registry.runs.insert(id.clone(), handle.clone());
    registry.active_handles.push(handle);
    registry.active.insert(id);
    ACTIVE.store(registry.active.len(), Ordering::Release);
    if first {
        set_control(true);
    }
    manager().sampler_wake.notify_one();
    Ok(result)
}

fn lookup(id: &str) -> Result<Arc<Mutex<Run>>, String> {
    lock(&manager().registry)
        .runs
        .get(id)
        .cloned()
        .ok_or_else(|| format!("unknown profiling run: {id}"))
}

pub fn stop(id: &str, options: &StopOptions) -> Result<Value, String> {
    let _lifecycle = lock(&LIFECYCLE);
    if options.drain_ms > 30_000 {
        return Err("drain_ms exceeds 30000".into());
    }
    let run = lookup(id)?;
    let config = {
        let mut run = lock(&run);
        if run.status != "running" {
            return Ok(report::base(&run, &Query::default()));
        }
        run.foreground_end_ns = Some(host::monotonic_ns());
        run.drain_ms = options.drain_ms;
        run.config.sampling_config()
    };
    if options.drain_ms > 0 {
        std::thread::sleep(Duration::from_millis(options.drain_ms));
    }
    let receiver_flushed = flush_receiver_before_stop();
    let gate = lock(&run).sampling_gate.clone();
    let _sampling = lock(&gate);
    let mut final_sample;
    {
        let _scope = scope("ic.observability.host_collector.stop");
        final_sample = host::sample(&config, 0, config.memory_detail_interval_ms > 0);
    }
    {
        let mut run = lock(&run);
        if run.status == "running" {
            run.observer_stop_flush_timed_out = !receiver_flushed;
            let end = host::monotonic_ns();
            final_sample.time_ns = end;
            push_sample(&mut run, final_sample);
            run.end_ns = Some(end);
            run.status = "stopped".into();
            run.stop_reason = options.reason.clone();
            run.revision += 1;
        }
    }
    let mut registry = lock(&manager().registry);
    registry.active.remove(id);
    registry
        .active_handles
        .retain(|handle| !Arc::ptr_eq(handle, &run));
    ACTIVE.store(registry.active.len(), Ordering::Release);
    if registry.active.is_empty() {
        set_control(false);
    }
    manager().sampler_wake.notify_one();
    drop(registry);
    Ok(report::base(&lock(&run), &Query::default()))
}

pub fn list_runs() -> Value {
    let runs: Vec<_> = lock(&manager().registry).runs.values().cloned().collect();
    json!({"schema_version":1,"runs":runs.iter().map(|run| report::base(&lock(run), &Query::default())).collect::<Vec<_>>()})
}

pub fn query(id: &str, view: &str, query: &Query) -> Result<Value, String> {
    if query.limit > 50_000 {
        return Err("query limit exceeds 50000".into());
    }
    if let (Some(start), Some(end)) = (query.start_ns, query.end_ns) {
        if end < start {
            return Err("end_ns precedes start_ns".into());
        }
    }
    let run = lookup(id)?;
    report::query(&lock(&run), view, query)
}

pub fn ingest_metrics(id: &str, metrics: Value) -> Result<(), String> {
    let run = lookup(id)?;
    if serde_json::to_vec(&metrics)
        .map_err(|e| e.to_string())?
        .len()
        > 2 * 1024 * 1024
    {
        metric_drop(&mut lock(&run), "metrics_snapshot_exceeds_2_mib");
        return Err("metrics snapshot exceeds 2 MiB; omit module/source dictionaries".into());
    }
    let mut run = lock(&run);
    if run.metrics.len() >= 64 {
        metric_drop(&mut run, "metrics_snapshot_entry_retention_full");
        return Err("metrics snapshot retention exceeds 64".into());
    }
    let bytes = retention::value(&metrics);
    if run.metric_retained_bytes.saturating_add(bytes) > run.config.max_retained_bytes / 4
        || !reserve(bytes)
    {
        metric_drop(&mut run, "metrics_snapshot_byte_budget_exhausted");
        return Err("metrics snapshot byte retention budget exceeded".into());
    }
    run.metric_retained_bytes += bytes;
    run.metrics.push(metrics);
    run.revision += 1;
    Ok(())
}

fn metric_drop(run: &mut Run, reason: &str) {
    run.dropped_metrics = run.dropped_metrics.saturating_add(1);
    run.revision += 1;
    if run.metric_errors.len() < 8 && !run.metric_errors.iter().any(|e| e == reason) {
        run.metric_errors.push(reason.to_string());
    }
}

pub fn delete_run(id: &str) -> Result<(), String> {
    let mut registry = lock(&manager().registry);
    if registry.active.contains(id) {
        return Err("stop the profiling run before deleting it".into());
    }
    let run = registry
        .runs
        .remove(id)
        .ok_or_else(|| format!("unknown profiling run: {id}"))?;
    release(run_retained_bytes(&lock(&run)));
    Ok(())
}

pub fn export_bundle(id: &str) -> Result<Vec<u8>, String> {
    let run = lookup(id)?;
    let value =
        json!({"format":"icprofile","schema_version":1,"run":*lock(&run),"dictionary":explain()});
    let bytes = serde_json::to_vec(&value).map_err(|e| e.to_string())?;
    let mut compressed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    compressed.write_all(&bytes).map_err(|e| e.to_string())?;
    compressed.finish().map_err(|e| e.to_string())
}

pub fn import_bundle(bytes: &[u8]) -> Result<Value, String> {
    let _lifecycle = lock(&LIFECYCLE);
    if bytes.len() > 128 * 1024 * 1024 {
        return Err("profile bundle exceeds 128 MiB".into());
    }
    let decoded = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut value = Vec::new();
        flate2::read::GzDecoder::new(bytes)
            .take(256 * 1024 * 1024 + 1)
            .read_to_end(&mut value)
            .map_err(|e| e.to_string())?;
        if value.len() > 256 * 1024 * 1024 {
            return Err("uncompressed profile exceeds 256 MiB".into());
        }
        value
    } else {
        bytes.to_vec()
    };
    let value: Value =
        serde_json::from_slice(&decoded).map_err(|e| format!("invalid profile: {e}"))?;
    if value["format"] != "icprofile" || value["schema_version"] != 1 {
        return Err("unsupported profile format/version".into());
    }
    let inferred: Vec<_> = ["metrics_level", "memory_detail_interval_ms"]
        .into_iter()
        .filter(|key| value["run"]["config"].get(*key).is_none())
        .collect();
    let mut run: Run = serde_json::from_value(value["run"].clone()).map_err(|e| e.to_string())?;
    if !inferred.is_empty() {
        if !run.config.metadata.is_object() {
            run.config.metadata = json!({"original_metadata":run.config.metadata});
        }
        run.config.metadata["import_assumed_config_defaults"] = json!(inferred);
    }
    if run.events.len() > 200_000
        || run.observer_segments.len() > 200_000
        || run.samples.len() > 20_000
        || run.aggregates.len() > 512
    {
        return Err("profile exceeds retention limits".into());
    }
    if run.metrics.len() > 64
        || retention::value(&run.config.metadata) > 1024 * 1024
        || retention::aggregate(&run.aggregates) > 8 * 1024 * 1024
    {
        return Err("profile metadata/dictionary exceeds retention limits".into());
    }
    run.last_event_ns = run
        .events
        .iter()
        .map(|e| e.end_ns)
        .chain(run.observer_segments.iter().map(|segment| segment.end_ns))
        .max()
        .unwrap_or(run.last.time_ns);
    run.event_retained_bytes = run
        .events
        .iter()
        .map(retention::record)
        .fold(0, usize::saturating_add)
        .saturating_add(
            run.observer_segments
                .iter()
                .map(observer_segment_size)
                .fold(0, usize::saturating_add),
        );
    run.sample_retained_bytes = run
        .samples
        .iter()
        .map(retention::sample)
        .fold(0, usize::saturating_add);
    run.metric_retained_bytes = run
        .metrics
        .iter()
        .map(retention::value)
        .fold(0, usize::saturating_add);
    if let Some(store) = &mut run.rounds {
        rounds::restore_size(store)?;
    }
    if run_retained_bytes(&run) > 128 * 1024 * 1024 {
        return Err("uncompressed retained profile exceeds 128 MiB".into());
    }
    run.id = format!(
        "import-{}-{}",
        host::monotonic_ns(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    );
    run.imported = true;
    if run.end_ns.is_none() {
        run.end_ns = Some(run.last.time_ns);
        run.status = "incomplete".into();
    }
    let result = report::base(&run, &Query::default());
    let mut registry = lock(&manager().registry);
    if registry.runs.len() >= MAX_RUNS {
        return Err("run retention is full".into());
    }
    if !reserve(run_retained_bytes(&run)) {
        return Err("global retained profiling budget is full".into());
    }
    registry
        .runs
        .insert(run.id.clone(), Arc::new(Mutex::new(run)));
    Ok(result)
}

pub fn compare(a: &str, b: &str) -> Result<Value, String> {
    let a = query(a, "summary", &Query::default())?;
    let b = query(b, "summary", &Query::default())?;
    Ok(
        json!({"schema_version":1,"baseline":a,"candidate":b,"comparison_scope":"independent_observed_runs","note":"Configuration, backend, coverage and workload differences must be reviewed before attributing a regression."}),
    )
}

pub fn explain() -> Value {
    report::explain()
}

#[cfg(test)]
mod tests;
