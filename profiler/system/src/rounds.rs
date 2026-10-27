//! Compact scheduler-budget evidence, independent of generic trace retention.
//! These are deterministic accounting observations, never measured CPU time.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::marker::PhantomData;
use std::rc::Rc;

pub(crate) const MAX_ROUNDS: usize = 512;
pub const MAX_ROUND_ITERATIONS: usize = 256;
pub const MAX_ROUND_PASSES: usize = 4096;
pub const MAX_ROUND_SLICES: usize = 8192;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RoundBudgetConfig {
    pub scheduler_cores: u32,
    pub max_instructions_per_round: u64,
    pub max_instructions_per_message: u64,
    pub max_instructions_per_query_message: u64,
    pub max_instructions_per_slice: u64,
    pub max_instructions_per_install_code: u64,
    pub max_instructions_per_install_code_slice: u64,
    pub instruction_overhead_per_execution: u64,
    pub instruction_overhead_per_canister: u64,
    pub instruction_overhead_per_canister_for_finalization: u64,
    pub max_heap_delta_per_iteration_bytes: u64,
    pub deterministic_time_slicing: bool,
    /// Exact configured source, e.g. SchedulerConfig plus the round constructor.
    pub source: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RoundSlice {
    pub slice: u32,
    pub start_ns: u64,
    pub end_ns: u64,
    pub kind: Option<String>,
    pub method: Option<String>,
    pub logical_execution_id: Option<String>,
    pub guest_instructions: u64,
    pub dirty_page_copy_instructions: u64,
    pub execution_round_instructions: u64,
    pub execution_overhead_instructions: u64,
    /// Whole-message total at completion; may include slices from older rounds.
    pub completed_message_instructions: Option<u64>,
    pub completed: bool,
    /// Logical scheduler delta, not resident memory or physical storage writes.
    pub heap_delta_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CanisterRoundPass {
    pub canister_id: String,
    pub pass: u32,
    pub start_ns: u64,
    pub end_ns: u64,
    pub initial_instructions: i64,
    pub remaining_instructions: i64,
    pub guest_instructions: u64,
    pub dirty_page_copy_instructions: u64,
    pub execution_round_instructions: u64,
    pub execution_overhead_instructions: u64,
    pub canister_overhead_instructions: u64,
    pub completed_message_instructions: u64,
    pub slice_count: u64,
    pub completed_messages: u64,
    pub slices: Vec<RoundSlice>,
    pub omitted_slices: u64,
    pub stop_reasons: Vec<String>,
    pub heap_delta_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RoundWorker {
    pub worker: u32,
    pub start_ns: u64,
    pub end_ns: u64,
    pub initial_instructions: i64,
    pub remaining_instructions: i64,
    pub canisters: Vec<CanisterRoundPass>,
    pub omitted_canister_passes: u64,
    pub guest_instructions: u64,
    pub dirty_page_copy_instructions: u64,
    pub execution_round_instructions: u64,
    pub execution_overhead_instructions: u64,
    pub canister_overhead_instructions: u64,
    pub slice_count: u64,
    pub completed_messages: u64,
    pub stop_reasons: Vec<String>,
    pub heap_delta_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RoundIteration {
    pub iteration: u32,
    pub budget_before: i64,
    pub budget_after: i64,
    pub max_worker_consumed: u64,
    pub sum_worker_consumed: u64,
    pub finalization_instructions: u64,
    pub workers: Vec<RoundWorker>,
    pub omitted_workers: u64,
    pub stop_reasons: Vec<String>,
    pub heap_delta_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RoundSnapshot {
    pub subnet_id: String,
    pub round: u64,
    pub round_kind: String,
    pub start_ns: u64,
    pub end_ns: u64,
    pub config: RoundBudgetConfig,
    pub initial_instructions: i64,
    pub remaining_instructions: i64,
    pub management_initial_instructions: i64,
    pub management_remaining_instructions: i64,
    pub finalization_instructions: u64,
    /// Resident-canister finalization operations summed across iterations;
    /// the same canister may contribute more than once in a round.
    pub finalized_canisters: u64,
    pub sum_worker_consumed: u64,
    pub guest_instructions: u64,
    pub dirty_page_copy_instructions: u64,
    pub execution_round_instructions: u64,
    pub execution_overhead_instructions: u64,
    pub canister_overhead_instructions: u64,
    pub slice_count: u64,
    pub completed_messages: u64,
    pub iterations: Vec<RoundIteration>,
    pub omitted_iterations: u64,
    pub stop_reasons: Vec<String>,
    /// Sum of worker logical deltas across every inner iteration in this round.
    /// Older captures omit this field and must remain unknown, not zero.
    pub heap_delta_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct RoundSliceNotes {
    pub kind: Option<String>,
    pub method: Option<String>,
    pub logical_execution_id: Option<String>,
    pub dirty_page_copy_instructions: u64,
}

#[derive(Default)]
struct SliceState {
    active: bool,
    notes: RoundSliceNotes,
}

thread_local! {
    #[cfg(not(test))]
    static SLICE: RefCell<SliceState> = RefCell::new(SliceState::default());
    #[cfg(test)]
    static SLICE: RefCell<SliceState> = {
        crate::tests::note_profiler_tls_initialization();
        RefCell::new(SliceState::default())
    };
}

/// A synchronous scheduler-owned slice; no guard may cross an await or thread.
pub struct RoundSliceCapture {
    active: bool,
    _same_thread: PhantomData<Rc<()>>,
}

impl RoundSliceCapture {
    pub fn start() -> Self {
        let active = crate::enabled();
        if active {
            SLICE.with(|cell| {
                *cell.borrow_mut() = SliceState {
                    active: true,
                    notes: RoundSliceNotes::default(),
                }
            });
        }
        Self {
            active,
            _same_thread: PhantomData,
        }
    }

    pub fn finish(mut self) -> RoundSliceNotes {
        if !self.active {
            return RoundSliceNotes::default();
        }
        self.active = false;
        // A stop during the synchronous execution still clears its TLS.
        SLICE.with(|cell| std::mem::take(&mut *cell.borrow_mut()).notes)
    }
}

impl Drop for RoundSliceCapture {
    fn drop(&mut self) {
        if self.active {
            SLICE.with(|cell| *cell.borrow_mut() = SliceState::default());
        }
    }
}

pub fn round_slice_note_execution(
    kind: &str,
    method: Option<&str>,
    logical_execution_id: Option<&str>,
) {
    if !crate::enabled() {
        return;
    }
    SLICE.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.active {
            state.notes.kind = Some(kind.chars().take(48).collect());
            state.notes.method = method.map(|value| value.chars().take(128).collect());
            state.notes.logical_execution_id =
                logical_execution_id.map(|value| value.chars().take(256).collect());
        }
    });
}

pub fn round_slice_note_dirty_copy(instructions: u64) {
    if !crate::enabled() {
        return;
    }
    SLICE.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.active {
            state.notes.dirty_page_copy_instructions = state
                .notes
                .dirty_page_copy_instructions
                .saturating_add(instructions);
        }
    });
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct StoredRound {
    pub id: String,
    pub pid: u32,
    pub config_id: String,
    pub snapshot: RoundSnapshot,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct RoundStore {
    pub rows: VecDeque<StoredRound>,
    pub configurations: BTreeMap<String, RoundBudgetConfig>,
    pub observed_rounds: u64,
    pub dropped_rounds: u64,
    pub rejected_rounds: u64,
    pub boundary_crossing_rounds: u64,
    pub retained_bytes: usize,
    pub configuration_limit_reached: bool,
}

fn text_size(value: &String) -> usize {
    value.capacity().saturating_add(32)
}
fn optional_size(value: &Option<String>) -> usize {
    value.as_ref().map(text_size).unwrap_or(0)
}
fn reasons_size(values: &Vec<String>) -> usize {
    values
        .capacity()
        .saturating_mul(std::mem::size_of::<String>())
        .saturating_add(values.iter().map(text_size).fold(0, usize::saturating_add))
}

pub(crate) fn config_size(config: &RoundBudgetConfig) -> usize {
    std::mem::size_of::<RoundBudgetConfig>()
        .saturating_add(text_size(&config.source))
        .saturating_add(256)
}

pub(crate) fn retained_size(row: &StoredRound) -> usize {
    let value = &row.snapshot;
    let mut bytes = std::mem::size_of::<StoredRound>()
        .saturating_add(256)
        .saturating_add(text_size(&row.id))
        .saturating_add(text_size(&row.config_id))
        .saturating_add(text_size(&value.subnet_id))
        .saturating_add(text_size(&value.round_kind))
        .saturating_add(config_size(&value.config))
        .saturating_add(reasons_size(&value.stop_reasons))
        .saturating_add(
            value
                .iterations
                .capacity()
                .saturating_mul(std::mem::size_of::<RoundIteration>()),
        );
    for iteration in &value.iterations {
        bytes = bytes
            .saturating_add(reasons_size(&iteration.stop_reasons))
            .saturating_add(
                iteration
                    .workers
                    .capacity()
                    .saturating_mul(std::mem::size_of::<RoundWorker>()),
            );
        for worker in &iteration.workers {
            bytes = bytes
                .saturating_add(reasons_size(&worker.stop_reasons))
                .saturating_add(
                    worker
                        .canisters
                        .capacity()
                        .saturating_mul(std::mem::size_of::<CanisterRoundPass>()),
                );
            for pass in &worker.canisters {
                bytes = bytes
                    .saturating_add(text_size(&pass.canister_id))
                    .saturating_add(reasons_size(&pass.stop_reasons))
                    .saturating_add(
                        pass.slices
                            .capacity()
                            .saturating_mul(std::mem::size_of::<RoundSlice>()),
                    );
                for slice in &pass.slices {
                    bytes = bytes
                        .saturating_add(optional_size(&slice.kind))
                        .saturating_add(optional_size(&slice.method))
                        .saturating_add(optional_size(&slice.logical_execution_id));
                }
            }
        }
    }
    bytes
}

fn truncate(value: &mut String, max: usize) {
    if value.len() > max {
        let mut end = max;
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        value.truncate(end);
        value.shrink_to_fit();
    }
}
fn bound_reasons(values: &mut Vec<String>) {
    values.truncate(16);
    values.shrink_to_fit();
    for value in values {
        truncate(value, 96);
    }
}

/// Source hooks bound detail while constructing it; this is a second defense
/// against oversized local/imported observations, preserving source aggregates.
pub(crate) fn bound(value: &mut RoundSnapshot) {
    truncate(&mut value.subnet_id, 128);
    truncate(&mut value.round_kind, 64);
    truncate(&mut value.config.source, 512);
    bound_reasons(&mut value.stop_reasons);
    value.omitted_iterations = value
        .omitted_iterations
        .saturating_add(value.iterations.len().saturating_sub(MAX_ROUND_ITERATIONS) as u64);
    value.iterations.truncate(MAX_ROUND_ITERATIONS);
    value.iterations.shrink_to_fit();
    let mut passes = 0_usize;
    let mut slices = 0_usize;
    for iteration in &mut value.iterations {
        bound_reasons(&mut iteration.stop_reasons);
        iteration.omitted_workers = iteration
            .omitted_workers
            .saturating_add(iteration.workers.len().saturating_sub(128) as u64);
        iteration.workers.truncate(128);
        iteration.workers.shrink_to_fit();
        for worker in &mut iteration.workers {
            bound_reasons(&mut worker.stop_reasons);
            let available = MAX_ROUND_PASSES.saturating_sub(passes);
            worker.omitted_canister_passes = worker
                .omitted_canister_passes
                .saturating_add(worker.canisters.len().saturating_sub(available) as u64);
            worker.canisters.truncate(available);
            worker.canisters.shrink_to_fit();
            passes = passes.saturating_add(worker.canisters.len());
            for pass in &mut worker.canisters {
                truncate(&mut pass.canister_id, 256);
                bound_reasons(&mut pass.stop_reasons);
                let available = MAX_ROUND_SLICES.saturating_sub(slices);
                pass.omitted_slices = pass
                    .omitted_slices
                    .saturating_add(pass.slices.len().saturating_sub(available) as u64);
                pass.slices.truncate(available);
                pass.slices.shrink_to_fit();
                slices = slices.saturating_add(pass.slices.len());
                for slice in &mut pass.slices {
                    for (text, max) in [
                        (&mut slice.kind, 48),
                        (&mut slice.method, 128),
                        (&mut slice.logical_execution_id, 256),
                    ] {
                        if let Some(text) = text {
                            truncate(text, max);
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn valid(value: &RoundSnapshot) -> bool {
    value.end_ns >= value.start_ns
        && !value.subnet_id.is_empty()
        && value.config.scheduler_cores > 0
        && value.config.scheduler_cores <= 128
        && value.config.max_instructions_per_round > 0
        && value.config.max_instructions_per_round <= i64::MAX as u64
}

pub(crate) fn restore_size(store: &mut RoundStore) -> Result<(), String> {
    if store.rows.len() > MAX_ROUNDS || store.configurations.len() > 32 {
        return Err("round snapshot retention limits exceeded".into());
    }
    for row in &store.rows {
        let value = &row.snapshot;
        if row.id.len() > 256
            || row.config_id.len() > 128
            || value.iterations.len() > MAX_ROUND_ITERATIONS
            || !store.configurations.contains_key(&row.config_id)
        {
            return Err("invalid round snapshot".into());
        }
        if value.subnet_id.len() > 128
            || value.round_kind.len() > 64
            || value.end_ns < value.start_ns
            || value.config.source.len() > 512
            || !bounded_reasons(&value.stop_reasons)
        {
            return Err("invalid round snapshot metadata".into());
        }
        let mut passes = 0_usize;
        let mut slices = 0_usize;
        for iteration in &value.iterations {
            if iteration.workers.len() > 128 || !bounded_reasons(&iteration.stop_reasons) {
                return Err("invalid round iteration".into());
            }
            for worker in &iteration.workers {
                passes = passes.saturating_add(worker.canisters.len());
                if passes > MAX_ROUND_PASSES || !bounded_reasons(&worker.stop_reasons) {
                    return Err("round canister detail exceeds retention limit".into());
                }
                for pass in &worker.canisters {
                    slices = slices.saturating_add(pass.slices.len());
                    if slices > MAX_ROUND_SLICES
                        || pass.canister_id.len() > 256
                        || !bounded_reasons(&pass.stop_reasons)
                    {
                        return Err("round slice detail exceeds retention limit".into());
                    }
                    for slice in &pass.slices {
                        if slice.kind.as_ref().is_some_and(|v| v.len() > 48)
                            || slice.method.as_ref().is_some_and(|v| v.len() > 128)
                            || slice
                                .logical_execution_id
                                .as_ref()
                                .is_some_and(|v| v.len() > 256)
                        {
                            return Err("invalid round slice metadata".into());
                        }
                    }
                }
            }
        }
    }
    for config in store.configurations.values() {
        if config.source.len() > 512
            || config.scheduler_cores == 0
            || config.scheduler_cores > 128
            || config.max_instructions_per_round == 0
        {
            return Err("invalid captured round configuration".into());
        }
    }
    store.retained_bytes = store
        .rows
        .iter()
        .map(retained_size)
        .fold(0, usize::saturating_add)
        .saturating_add(
            store
                .configurations
                .iter()
                .map(|(key, value)| text_size(key).saturating_add(config_size(value)))
                .fold(0, usize::saturating_add),
        );
    Ok(())
}

fn bounded_reasons(values: &[String]) -> bool {
    values.len() <= 16 && values.iter().all(|value| value.len() <= 96)
}

pub(crate) fn trim_for_budget(row: &mut StoredRound, budget: usize) {
    if retained_size(row) <= budget {
        return;
    }
    for iteration in &mut row.snapshot.iterations {
        for worker in &mut iteration.workers {
            for pass in &mut worker.canisters {
                pass.omitted_slices = pass.omitted_slices.saturating_add(pass.slices.len() as u64);
                pass.slices.clear();
                pass.slices.shrink_to_fit();
            }
        }
    }
    if retained_size(row) <= budget {
        return;
    }
    for iteration in &mut row.snapshot.iterations {
        for worker in &mut iteration.workers {
            worker.omitted_canister_passes = worker
                .omitted_canister_passes
                .saturating_add(worker.canisters.len() as u64);
            worker.canisters.clear();
            worker.canisters.shrink_to_fit();
        }
    }
    if retained_size(row) <= budget {
        return;
    }
    row.snapshot.omitted_iterations = row
        .snapshot
        .omitted_iterations
        .saturating_add(row.snapshot.iterations.len() as u64);
    row.snapshot.iterations.clear();
    row.snapshot.iterations.shrink_to_fit();
}

fn encoded(value: impl Serialize, capture_start: u64) -> Value {
    fn visit(value: &mut Value, key: Option<&str>, capture_start: u64) {
        match value {
            Value::Number(number) => {
                *value = if matches!(key, Some("start_ns" | "end_ns")) {
                    number
                        .as_u64()
                        .filter(|v| *v != 0)
                        .map(|v| Value::String(v.saturating_sub(capture_start).to_string()))
                        .unwrap_or(Value::Null)
                } else {
                    Value::String(number.to_string())
                };
            }
            Value::Array(values) => {
                for value in values {
                    visit(value, None, capture_start);
                }
            }
            Value::Object(values) => {
                for (key, value) in values {
                    visit(value, Some(key), capture_start);
                }
            }
            _ => {}
        }
    }
    let mut value = serde_json::to_value(value).unwrap_or(Value::Null);
    visit(&mut value, None, capture_start);
    value
}

fn consumed(initial: i64, remaining: i64) -> u64 {
    (i128::from(initial) - i128::from(remaining))
        .max(0)
        .min(i128::from(u64::MAX)) as u64
}

fn details_omitted(value: &RoundSnapshot) -> bool {
    value.omitted_iterations != 0
        || value.iterations.iter().any(|iteration| {
            iteration.omitted_workers != 0
                || iteration.workers.iter().any(|worker| {
                    worker.omitted_canister_passes != 0
                        || worker.canisters.iter().any(|pass| pass.omitted_slices != 0)
                })
        })
}

fn overview(value: &RoundSnapshot) -> RoundSnapshot {
    RoundSnapshot {
        subnet_id: value.subnet_id.clone(),
        round: value.round,
        round_kind: value.round_kind.clone(),
        start_ns: value.start_ns,
        end_ns: value.end_ns,
        initial_instructions: value.initial_instructions,
        remaining_instructions: value.remaining_instructions,
        management_initial_instructions: value.management_initial_instructions,
        management_remaining_instructions: value.management_remaining_instructions,
        finalization_instructions: value.finalization_instructions,
        finalized_canisters: value.finalized_canisters,
        sum_worker_consumed: value.sum_worker_consumed,
        guest_instructions: value.guest_instructions,
        dirty_page_copy_instructions: value.dirty_page_copy_instructions,
        execution_round_instructions: value.execution_round_instructions,
        execution_overhead_instructions: value.execution_overhead_instructions,
        canister_overhead_instructions: value.canister_overhead_instructions,
        slice_count: value.slice_count,
        completed_messages: value.completed_messages,
        omitted_iterations: value.omitted_iterations,
        stop_reasons: value.stop_reasons.clone(),
        heap_delta_bytes: value.heap_delta_bytes,
        ..Default::default()
    }
}

fn row_value(
    row: &StoredRound,
    config: &RoundBudgetConfig,
    capture_start: u64,
    details: bool,
) -> Value {
    let mut result = if details {
        encoded(&row.snapshot, capture_start)
    } else {
        encoded(overview(&row.snapshot), capture_start)
    };
    result.as_object_mut().unwrap().remove("config");
    result["id"] = json!(row.id);
    result["pid"] = json!(row.pid.to_string());
    result["config_id"] = json!(row.config_id);
    let spent = consumed(
        row.snapshot.initial_instructions,
        row.snapshot.remaining_instructions,
    );
    let expected: u128 = row
        .snapshot
        .iterations
        .iter()
        .map(|iteration| {
            u128::from(iteration.max_worker_consumed)
                + u128::from(iteration.finalization_instructions)
        })
        .sum();
    result["global_budget_consumed"] = json!(spent.to_string());
    result["heap_delta_limit_reached"] = json!(
        row.snapshot
            .heap_delta_bytes
            .map(|bytes| bytes >= config.max_heap_delta_per_iteration_bytes)
    );
    result["initial_counter_exhausted"] = json!(row.snapshot.remaining_instructions <= 0);
    result["nominal_budget_exceeded"] = json!(spent > config.max_instructions_per_round);
    result["nominal_headroom_instructions"] =
        json!((i128::from(config.max_instructions_per_round) - i128::from(spent)).to_string());
    result["reserved_instructions"] = json!(
        (i128::from(config.max_instructions_per_round)
            - i128::from(row.snapshot.initial_instructions))
        .to_string()
    );
    result["accounting_reconciles"] = if row.snapshot.omitted_iterations == 0 {
        json!(expected == u128::from(spent))
    } else {
        Value::Null
    };
    result["details_complete"] = json!(!details_omitted(&row.snapshot));
    result["detail_mode"] = json!(if details { "full" } else { "summary" });
    result["details_omitted_by_query"] = json!(!details);
    result["retained_iteration_count"] = json!(row.snapshot.iterations.len().to_string());
    result["retained_worker_count"] = json!(
        row.snapshot
            .iterations
            .iter()
            .map(|iteration| iteration.workers.len())
            .sum::<usize>()
            .to_string()
    );
    result["retained_canister_pass_count"] = json!(
        row.snapshot
            .iterations
            .iter()
            .flat_map(|iteration| &iteration.workers)
            .map(|worker| worker.canisters.len())
            .sum::<usize>()
            .to_string()
    );
    for (iteration, raw) in row
        .snapshot
        .iterations
        .iter()
        .zip(result["iterations"].as_array_mut().unwrap())
    {
        raw["global_budget_consumed"] =
            json!(consumed(iteration.budget_before, iteration.budget_after).to_string());
        raw["accounting_reconciles"] = json!(
            u128::from(consumed(iteration.budget_before, iteration.budget_after))
                == u128::from(iteration.max_worker_consumed)
                    + u128::from(iteration.finalization_instructions)
        );
        for (worker, raw_worker) in iteration
            .workers
            .iter()
            .zip(raw["workers"].as_array_mut().unwrap())
        {
            raw_worker["consumed_instructions"] = json!(
                consumed(worker.initial_instructions, worker.remaining_instructions).to_string()
            );
        }
    }
    result
}

#[derive(Default)]
struct Totals {
    rounds: u64,
    global: u128,
    worker: u128,
    guest: u128,
    dirty_copy: u128,
    execution_overhead: u128,
    canister_overhead: u128,
    finalization: u128,
    slices: u128,
    messages: u128,
    heap_delta_bytes: u128,
    heap_delta_known_rounds: u64,
    heap_delta_unknown_rounds: u64,
}
impl Totals {
    fn add(&mut self, value: &RoundSnapshot) {
        self.rounds = self.rounds.saturating_add(1);
        self.global += u128::from(consumed(
            value.initial_instructions,
            value.remaining_instructions,
        ));
        self.worker += u128::from(value.sum_worker_consumed);
        self.guest += u128::from(value.guest_instructions);
        self.dirty_copy += u128::from(value.dirty_page_copy_instructions);
        self.execution_overhead += u128::from(value.execution_overhead_instructions);
        self.canister_overhead += u128::from(value.canister_overhead_instructions);
        self.finalization += u128::from(value.finalization_instructions);
        self.slices += u128::from(value.slice_count);
        self.messages += u128::from(value.completed_messages);
        if let Some(bytes) = value.heap_delta_bytes {
            self.heap_delta_bytes += u128::from(bytes);
            self.heap_delta_known_rounds += 1;
        } else {
            self.heap_delta_unknown_rounds += 1;
        }
    }
    fn value(&self) -> Value {
        json!({"round_count":self.rounds.to_string(),"global_budget_consumed":self.global.to_string(),"sum_worker_consumed":self.worker.to_string(),"guest_instructions":self.guest.to_string(),"dirty_page_copy_instructions":self.dirty_copy.to_string(),"execution_overhead_instructions":self.execution_overhead.to_string(),"canister_overhead_instructions":self.canister_overhead.to_string(),"finalization_instructions":self.finalization.to_string(),"slice_count":self.slices.to_string(),"completed_messages":self.messages.to_string(),"heap_delta_bytes":if self.heap_delta_known_rounds>0 {Some(self.heap_delta_bytes.to_string())} else {None},"heap_delta_known_rounds":self.heap_delta_known_rounds.to_string(),"heap_delta_unknown_rounds":self.heap_delta_unknown_rounds.to_string(),"heap_delta_bytes_complete":self.rounds>0&&self.heap_delta_unknown_rounds==0})
    }
}

pub(crate) fn query(run: &crate::Run, query: &crate::Query) -> Value {
    let Some(store) = &run.rounds else {
        return json!({"rows":[],"configurations":{},"summary":{"round_count":"0","by_subnet":[]},"coverage":{"status":"unavailable","reason":"capture has no dedicated scheduler round snapshots; generic events are not reconstructed into complete budgets","generic_event_loss_independent":true},"pagination":{"cursor":"0","total":"0","next_cursor":null}});
    };
    let end = run
        .end_ns
        .unwrap_or_else(|| run.last.time_ns.max(run.last_event_ns));
    let start = run.start_ns.saturating_add(query.start_ns.unwrap_or(0));
    let end = query
        .end_ns
        .map(|offset| run.start_ns.saturating_add(offset).min(end))
        .unwrap_or(end);
    let rows: Vec<_> = store
        .rows
        .iter()
        .filter(|row| {
            let value = &row.snapshot;
            value.start_ns >= start
                && value.end_ns <= end
                && query
                    .subnet_id
                    .as_ref()
                    .is_none_or(|id| id == &value.subnet_id)
                && query.round_id.as_ref().is_none_or(|id| id == &row.id)
                && query.round_number.is_none_or(|round| round == value.round)
                && query.process_id.is_none_or(|pid| pid == row.pid)
                && query.component.as_ref().is_none_or(|component| {
                    "ic.execution.scheduler".starts_with(component)
                        || component.starts_with("ic.execution.scheduler")
                })
                && query.canister_id.as_ref().is_none_or(|id| {
                    value.iterations.iter().any(|iteration| {
                        iteration.workers.iter().any(|worker| {
                            worker.canisters.iter().any(|pass| id == &pass.canister_id)
                        })
                    })
                })
        })
        .collect();
    let mut totals = Totals::default();
    let mut subnets: BTreeMap<&str, Totals> = BTreeMap::new();
    for row in &rows {
        totals.add(&row.snapshot);
        subnets
            .entry(&row.snapshot.subnet_id)
            .or_default()
            .add(&row.snapshot);
    }
    let mut summary = totals.value();
    summary["by_subnet"] = json!(
        subnets
            .into_iter()
            .map(|(subnet, totals)| {
                let mut value = totals.value();
                value["subnet_id"] = json!(subnet);
                value
            })
            .collect::<Vec<_>>()
    );
    summary["scope"] = json!(
        "matching retained complete rounds before pagination; global capacity includes every worker and canister"
    );
    let total = rows.len();
    let cursor = query.cursor.unwrap_or(0).min(usize::MAX as u64) as usize;
    let limit = query.limit.max(1);
    let complete = store.dropped_rounds == 0
        && store.rejected_rounds == 0
        && store.boundary_crossing_rounds == 0;
    let canister_selection_complete = query.canister_id.is_none()
        || store.rows.iter().all(|row| {
            row.snapshot.omitted_iterations == 0
                && row.snapshot.iterations.iter().all(|iteration| {
                    iteration.omitted_workers == 0
                        && iteration
                            .workers
                            .iter()
                            .all(|worker| worker.omitted_canister_passes == 0)
                })
        });
    let details_complete = rows.iter().all(|row| !details_omitted(&row.snapshot));
    let configurations: BTreeMap<_, _> = store
        .configurations
        .iter()
        .map(|(id, config)| {
            let mut value = encoded(config,0);
            value["heap_delta_limit_semantics"] = json!("worker cumulative within one inner iteration; outer scheduler compares cumulative sum of all worker heap deltas across this round after each iteration");
            (id,value)
        })
        .collect();
    let coverage = json!({"status":if store.observed_rounds == 0 {"not_observed"} else if complete&&details_complete&&canister_selection_complete {"complete"} else {"partial"},"collection":"completed local scheduler snapshots","generic_event_loss_independent":true,"observed_rounds":store.observed_rounds.to_string(),"retained_rounds":store.rows.len().to_string(),"dropped_rounds":store.dropped_rounds.to_string(),"rejected_rounds":store.rejected_rounds.to_string(),"boundary_crossing_rounds":store.boundary_crossing_rounds.to_string(),"details_complete":details_complete,"canister_selection_complete":canister_selection_complete,"configuration_limit_reached":store.configuration_limit_reached,"max_rounds":MAX_ROUNDS,"retained_bytes":store.retained_bytes.to_string(),"max_retained_bytes":(run.config.max_retained_bytes/8).to_string(),"scope":"all observed subnets in the target process; instance_id alone does not isolate scheduler hooks","canister_filter_semantics":"select whole rounds containing a retained matching pass; global budgets and denominators are unchanged; omitted passes may censor selection","time_filter_semantics":"only completed rounds wholly inside the selected host-monotonic window","units":{"guest_instructions":"IC execution instructions including page and API weights; excludes dirty-copy round charges","execution_round_instructions":"guest plus dirty-page-copy round instructions before scheduler overhead","global_budget_consumed":"sum of maximum worker consumption per inner iteration plus finalization; not sum of worker work","completed_message_instructions":"whole-message instructions reported on completion; may include older round slices","finalized_canisters":"resident-canister finalization operations summed across iterations, not unique canisters"}});
    json!({"rows":rows.into_iter().skip(cursor).take(limit).map(|row|row_value(row,&store.configurations[&row.config_id],run.start_ns,query.round_details != Some(false))).collect::<Vec<_>>(),
        "configurations":configurations,"summary":summary,
        "detail_mode":if query.round_details == Some(false) {"summary"} else {"full"},
        "coverage":coverage,
        "pagination":{"cursor":cursor.to_string(),"limit":limit.to_string(),"total":total.to_string(),"next_cursor":if cursor.saturating_add(limit)<total {Some(cursor.saturating_add(limit).to_string())}else{None}}})
}
