use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

static SERIAL: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct OffProbe {
    enabled: bool,
    allocations: u64,
    clocks: u64,
    control_opens: u64,
    tls_initializations: u64,
}

thread_local! {
    static OFF_PROBE: std::cell::Cell<OffProbe> = const { std::cell::Cell::new(OffProbe { enabled: false, allocations: 0, clocks: 0, control_opens: 0, tls_initializations: 0 }) };
}

struct CountingAllocator;

// Tests count only allocations made by the explicitly enabled current thread;
// background collectors and the Rust harness cannot contaminate the result.
unsafe impl std::alloc::GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let _ = OFF_PROBE.try_with(|probe| {
            let mut value = probe.get();
            if value.enabled {
                value.allocations += 1;
                probe.set(value);
            }
        });
        // SAFETY: the caller supplies a valid allocator layout.
        unsafe { std::alloc::System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: std::alloc::Layout) {
        // SAFETY: this allocator forwards allocations unchanged to System.
        unsafe { std::alloc::System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static TEST_ALLOCATOR: CountingAllocator = CountingAllocator;

pub(crate) fn note_clock_read() {
    let _ = OFF_PROBE.try_with(|probe| {
        let mut value = probe.get();
        if value.enabled {
            value.clocks += 1;
            probe.set(value);
        }
    });
}

pub(crate) fn note_control_open() {
    let _ = OFF_PROBE.try_with(|probe| {
        let mut value = probe.get();
        if value.enabled {
            value.control_opens += 1;
            probe.set(value);
        }
    });
}

pub(crate) fn note_profiler_tls_initialization() {
    let _ = OFF_PROBE.try_with(|probe| {
        let mut value = probe.get();
        if value.enabled {
            value.tls_initializations += 1;
            probe.set(value);
        }
    });
}

fn assert_disabled_hot_path() {
    assert!(!enabled()); // one-time process control mapping initialization
    let waker = std::task::Waker::noop();
    let mut context = Context::from_waker(waker);
    OFF_PROBE.with(|probe| {
        probe.set(OffProbe {
            enabled: true,
            ..Default::default()
        })
    });
    for _ in 0..10_000 {
        assert!(!std::hint::black_box(enabled()));
        let _scope = scope("ic.test.disabled").attr("canister_id", "literal");
        let _scope_with = scope_with("ic.test.disabled", Value::Null);
        event("ic.test.disabled", "disabled", Value::Null);
        event_fields("ic.test.disabled", "disabled", &[]);
        let _observer = ObserverGuard::start(ObserverKind::Event);
        let round_slice = RoundSliceCapture::start();
        round_slice_note_execution("ingress", Some("disabled"), None);
        round_slice_note_dirty_copy(1);
        let _notes = round_slice.finish();
        let mut future = instrument_future("ic.test.disabled", std::future::ready(()));
        assert!(Pin::new(&mut future).poll(&mut context).is_ready());
    }
    let observed = OFF_PROBE.with(|probe| probe.replace(OffProbe::default()));
    assert_eq!(
        observed,
        OffProbe {
            enabled: true,
            ..Default::default()
        }
    );
}

fn capture(name: &str) -> String {
    start(RunConfig {
        name: name.into(),
        sample_interval_ms: 20,
        ..Default::default()
    })
    .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string()
}
fn finish(id: &str) {
    let _ = stop(id, &StopOptions::default());
    delete_run(id).unwrap();
}
fn number(v: &Value) -> u64 {
    v.as_str().unwrap().parse().unwrap()
}
fn burn() {
    let begin = host::thread_cpu_ns();
    let deadline = host::monotonic_ns() + 100_000_000;
    let mut n = 1u64;
    while host::thread_cpu_ns().saturating_sub(begin) < 2_000_000 && host::monotonic_ns() < deadline
    {
        for _ in 0..1000 {
            n = std::hint::black_box(n.wrapping_mul(6364136223846793005).wrapping_add(1));
        }
    }
    std::hint::black_box(n);
}

#[test]
fn nested_scopes_exclude_children_and_inherit_identity() {
    let _serial = lock(&SERIAL);
    let id = capture("nested");
    {
        let _outer = scope("ic.test.outer").attr("canister_id", "test-canister");
        burn();
        {
            let _inner = scope("ic.test.inner");
            burn();
        }
        burn();
    }
    stop(&id, &StopOptions::default()).unwrap();
    let data = query(
        &id,
        "events",
        &Query {
            component: Some("ic.test".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let events = data["events"].as_array().unwrap();
    let outer = events
        .iter()
        .find(|e| e["component_id"] == "ic.test.outer")
        .unwrap();
    let inner = events
        .iter()
        .find(|e| e["component_id"] == "ic.test.inner")
        .unwrap();
    assert_eq!(inner["attributes"]["canister_id"], "test-canister");
    assert_eq!(inner["parent_id"], outer["id"]);
    let original_parent_cpu = number(&outer["cpu_ns"]);
    let native_cpu = number(&outer["exclusive_cpu_ns"]) + number(&inner["cpu_ns"]);
    assert!(original_parent_cpu >= native_cpu);
    // Explicit observer work is removed from the parent, rather than silently
    // appearing as native exclusive CPU. It is recorded independently below.
    let components = query(&id, "components", &Query::default()).unwrap();
    let observer_cpu: u64 = components["components"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["attribution"] == "measured_observer_cpu")
        .map(|row| number(&row["exclusive_cpu_ns"]))
        .sum();
    assert!(observer_cpu >= original_parent_cpu - native_cpu);
    assert!(number(&inner["cpu_ns"]) > 0);
    delete_run(&id).unwrap();
}

#[test]
fn context_updates_target_the_owning_scope_without_inheriting_local_attributes() {
    let _serial = lock(&SERIAL);
    let id = capture("incremental-context");
    let parent = scope("ic.test.context.parent")
        .attr("canister_id", "before")
        .attr("bytes", 7);
    let first = scope("ic.test.context.first");
    let parent = parent
        .attr("canister_id", "after")
        .attr("method", "changed")
        .attr("local_note", "parent only");
    drop(first);
    drop(scope("ic.test.context.second"));
    drop(parent);
    stop(&id, &StopOptions::default()).unwrap();
    let data = query(&id, "events", &Query::default()).unwrap();
    let rows = data["events"].as_array().unwrap();
    let attributes = |component: &str| {
        &rows
            .iter()
            .find(|row| row["component_id"] == component)
            .unwrap()["attributes"]
    };
    assert_eq!(attributes("ic.test.context.first")["canister_id"], "before");
    assert_eq!(attributes("ic.test.context.second")["canister_id"], "after");
    assert_eq!(attributes("ic.test.context.second")["method"], "changed");
    assert!(attributes("ic.test.context.second").get("bytes").is_none());
    assert!(
        attributes("ic.test.context.second")
            .get("local_note")
            .is_none()
    );
    assert_eq!(attributes("ic.test.context.parent")["bytes"], 7);
    delete_run(&id).unwrap();
}

#[test]
fn direct_event_fields_preserve_json_bounds_duplicates_and_key_collisions() {
    let _serial = lock(&SERIAL);
    let id = capture("direct-fields");
    let mut fields = vec![
        (
            format!("{}z", "x".repeat(96)),
            "later sorted key".to_string(),
        ),
        (
            format!("{}a", "x".repeat(96)),
            "earlier sorted key".to_string(),
        ),
        ("duplicate".to_string(), "first".to_string()),
        ("duplicate".to_string(), "last".to_string()),
        ("unicode".to_string(), "λ".repeat(4_097)),
    ];
    fields.extend((0..35).map(|index| (format!("field{index}"), index.to_string())));
    let borrowed: Vec<_> = fields
        .iter()
        .map(|(key, value)| (key.as_str(), value.clone()))
        .collect();
    let reference = Value::Object(
        fields
            .iter()
            .take(32)
            .map(|(key, value)| (key.clone(), json!(value)))
            .collect(),
    );
    event("ic.test.fields", "reference", reference);
    event_fields("ic.test.fields", "direct", &borrowed);
    stop(&id, &StopOptions::default()).unwrap();
    let data = query(&id, "events", &Query::default()).unwrap();
    let rows = data["events"].as_array().unwrap();
    let reference = rows
        .iter()
        .find(|row| row["operation"] == "reference")
        .unwrap();
    let direct = rows
        .iter()
        .find(|row| row["operation"] == "direct")
        .unwrap();
    assert_eq!(direct["attributes"], reference["attributes"]);
    assert_eq!(
        direct["attributes"]["unicode"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        4_096
    );
    assert_eq!(direct["attributes"]["duplicate"], "last");
    assert_eq!(direct["attributes"]["x".repeat(96)], "later sorted key");
    assert!(direct["attributes"].get("field34").is_none());
    delete_run(&id).unwrap();
}

struct TwoPolls(AtomicUsize);
impl Future for TwoPolls {
    type Output = ();
    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        burn();
        if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    }
}

#[test]
fn future_cpu_is_per_poll_and_wrapper_can_migrate() {
    let _serial = lock(&SERIAL);
    let id = capture("future");
    let mut future = Box::pin(instrument_future(
        "ic.test.async",
        TwoPolls(AtomicUsize::new(0)),
    ));
    assert!(
        future
            .as_mut()
            .poll(&mut Context::from_waker(std::task::Waker::noop()))
            .is_pending()
    );
    let future = std::thread::spawn(move || {
        assert!(
            future
                .as_mut()
                .poll(&mut Context::from_waker(std::task::Waker::noop()))
                .is_ready()
        );
        future
    })
    .join()
    .unwrap();
    drop(future);
    stop(&id, &StopOptions::default()).unwrap();
    let rows = query(&id, "components", &Query::default()).unwrap();
    let row = rows["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["component_id"] == "ic.test.async")
        .unwrap();
    assert_eq!(row["count"], "2");
    assert!(number(&row["exclusive_cpu_ns"]) > 0);
    delete_run(&id).unwrap();
}

#[test]
fn retention_preserves_aggregates_and_u128_pricing() {
    let _serial = lock(&SERIAL);
    let id = start(RunConfig {
        max_events: 1,
        ..Default::default()
    })
    .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    let large = (1_u128 << 80) + 123;
    for (kind, amount) in [("prepayment", large), ("refund", 1), ("transfer", large)] {
        event_fields(
            "ic.accounting.pricing",
            "runtime_cost",
            &[
                ("rule_id", "test".into()),
                ("unit", "cycles".into()),
                ("kind", kind.into()),
                ("amount", amount.to_string()),
            ],
        );
    }
    stop(&id, &StopOptions::default()).unwrap();
    let data = query(&id, "pricing", &Query::default()).unwrap();
    assert_eq!(
        data["pricing"]["totals"]["cycles_prepaid"],
        large.to_string()
    );
    assert_eq!(
        data["pricing"]["totals"]["cycles_net_burned"],
        (large - 1).to_string()
    );
    assert_eq!(
        data["pricing"]["totals"]["cycles_transferred"],
        large.to_string()
    );
    assert!(number(&data["quality"]["dropped_events"]) > 0);
    assert_eq!(data["pricing"]["complete"], true);
    delete_run(&id).unwrap();
}

#[test]
fn export_import_and_query_identity_preserve_evidence() {
    let _serial = lock(&SERIAL);
    let id = capture("bundle");
    {
        let _scope = scope("ic.test.bundle");
        burn();
    }
    stop(&id, &StopOptions::default()).unwrap();
    let first = query(&id, "summary", &Query::default()).unwrap();
    let again = query(&id, "summary", &Query::default()).unwrap();
    assert_eq!(first, again);
    let bytes = export_bundle(&id).unwrap();
    assert!(bytes.starts_with(&[0x1f, 0x8b]));
    let imported = import_bundle(&bytes).unwrap();
    let imported_id = imported["run_id"].as_str().unwrap();
    let loaded = query(imported_id, "components", &Query::default()).unwrap();
    assert!(
        loaded["components"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["component_id"] == "ic.test.bundle")
    );
    assert_eq!(
        first["summary"]["cpu_time_ns"],
        loaded["summary"]["cpu_time_ns"]
    );
    assert!(import_bundle(b"{\"format\":\"unknown\"}").is_err());
    delete_run(imported_id).unwrap();
    delete_run(&id).unwrap();
}

#[test]
fn root_cohorts_deduplicate_completions_and_report_censoring() {
    let _serial = lock(&SERIAL);
    let id = capture("cohort");
    for request in ["one", "pending"] {
        event_fields(
            "ic.ingress.direct",
            "request_started",
            &[
                ("cohort", "root_ingress".into()),
                ("request_id", request.into()),
            ],
        );
    }
    for _ in 0..2 {
        event_fields(
            "ic.ingress.direct",
            "request_completed",
            &[
                ("cohort", "root_ingress".into()),
                ("request_id", "one".into()),
                ("result", "ok".into()),
            ],
        );
    }
    stop(&id, &StopOptions::default()).unwrap();
    let data = query(&id, "summary", &Query::default()).unwrap();
    assert_eq!(data["summary"]["completed_root_requests"], "1");
    assert_eq!(
        data["summary"]["latency_cohort"]["pending_or_right_censored"],
        "1"
    );
    assert_eq!(data["summary"]["latency_cohort"]["complete"], false);
    delete_run(&id).unwrap();
}

#[test]
fn selected_window_is_consistent_and_missing_samples_are_null() {
    let _serial = lock(&SERIAL);
    let id = capture("window");
    {
        let _scope = scope("ic.test.window");
        burn();
    }
    stop(&id, &StopOptions::default()).unwrap();
    let data = query(
        &id,
        "summary",
        &Query {
            start_ns: Some(1),
            end_ns: Some(2),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(data["window"]["elapsed_ns"], "1");
    assert_eq!(data["summary"]["elapsed_ns"], "1");
    assert!(data["summary"]["cpu_time_ns"].is_null());
    delete_run(&id).unwrap();
}

#[test]
fn remote_child_fixture() {
    if std::env::var_os("IC_PROFILE_TEST_CHILD").is_none() {
        return;
    }
    {
        let _scope = scope("ic.test.remote_child").attr("canister_id", "child");
        burn();
    }
}

#[test]
fn child_transport_preserves_short_lived_process_scopes() {
    let _serial = lock(&SERIAL);
    let id = capture("child");
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::remote_child_fixture", "--nocapture"])
        .env("IC_PROFILE_TEST_CHILD", "1")
        .envs(transport_environment())
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(child.wait_with_output().unwrap().status.success());
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let rows = query(&id, "components", &Query::default()).unwrap();
        let has_child = rows["components"].as_array().unwrap().iter().any(|row| {
            row["component_id"] == "ic.test.remote_child"
                && row["process_ids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|id| id.as_u64() == Some(pid as u64))
        });
        let has_child_encoder = rows["components"].as_array().unwrap().iter().any(|row| {
            row["component_id"] == "ic.observability.transport_encode"
                && row["process_ids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|id| id.as_u64() == Some(pid as u64))
        });
        let has_parent_receiver = rows["components"].as_array().unwrap().iter().any(|row| {
            row["component_id"] == "ic.observability.transport_receive"
                && row["process_ids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|id| id.as_u64() == Some(std::process::id() as u64))
        });
        if has_child && has_child_encoder && has_parent_receiver {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no child scope received: {rows}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    finish(&id);
}

#[test]
fn impossible_pid_and_unbounded_inputs_are_rejected() {
    let _serial = lock(&SERIAL);
    assert!(
        start(RunConfig {
            root_pid: Some(u32::MAX),
            ..Default::default()
        })
        .is_err()
    );
    assert!(
        start(RunConfig {
            max_retained_bytes: usize::MAX,
            ..Default::default()
        })
        .is_err()
    );
    assert!(
        start(RunConfig {
            sample_interval_ms: 0,
            ..Default::default()
        })
        .is_err()
    );
}

#[test]
fn cgroup_counters_never_mix_with_proc_and_survive_root_exit() {
    let _serial = lock(&SERIAL);
    let id = capture("counter-sources");
    stop(&id, &StopOptions::default()).unwrap();
    {
        let run = lookup(&id).unwrap();
        let mut run = lock(&run);
        run.baseline.cgroup_read_bytes = Some(10_000);
        run.last.cgroup_read_bytes = None;
        run.baseline.read_bytes = Some(10);
        run.last.read_bytes = Some(35);
        run.baseline.cgroup_cpu_ns = Some(500);
        run.last.cgroup_cpu_ns = Some(800);
        run.last.processes.clear();
    }
    let data = query(&id, "summary", &Query::default()).unwrap();
    assert_eq!(data["summary"]["read_bytes"], "25");
    assert_eq!(
        data["summary"]["read_source"],
        "proc_storage_accounting_live_tree_plus_waited_children"
    );
    assert_eq!(data["summary"]["cpu_time_ns"], "300");
    delete_run(&id).unwrap();
}

#[test]
fn reused_root_identity_is_unavailable_not_adopted() {
    let mut config = RunConfig {
        root_pid: Some(std::process::id()),
        ..Default::default()
    };
    config.pinned_processes.insert(std::process::id(), u64::MAX);
    let sample = host::sample(&config, host::monotonic_ns(), false);
    assert!(sample.processes.is_empty());
    assert_eq!(sample.pss_bytes, None);
    assert_eq!(sample.read_bytes, None);
    assert!(
        sample
            .errors
            .iter()
            .any(|s| s == "configured_root_missing_or_pid_reused")
    );
}

#[test]
fn catalog_aliases_find_measured_query_compiler_and_sandbox_paths() {
    let _serial = lock(&SERIAL);
    let id = capture("aliases");
    for component in [
        "ic.execution.query",
        "ic.execution.compiler.wasmtime",
        "ic.execution.sandbox.prepare",
    ] {
        let _scope = scope(component);
        burn();
    }
    stop(&id, &StopOptions::default()).unwrap();
    for family in ["ic.query", "ic.compilation", "ic.sandbox"] {
        let data = query(
            &id,
            "components",
            &Query {
                component: Some(family.into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            !data["components"].as_array().unwrap().is_empty(),
            "no rows for {family}"
        );
        let coverage = data["coverage"]["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["component_id"] == family)
            .unwrap();
        assert_eq!(coverage["availability"], "enabled");
    }
    delete_run(&id).unwrap();
}

#[test]
fn imported_ic_metrics_are_paginated_with_source_units() {
    let _serial = lock(&SERIAL);
    let id = capture("metrics");
    ingest_metrics(&id,json!({"kind":"ic_metrics_snapshot","snapshot_id":"initial-metrics","phase":"initial","clock":"host_monotonic","observation":"prometheus_counter_gauge_wall_histograms_not_cpu","rows":[{"name":"execution_round_duration_seconds","unit":"seconds","value":null,"histogram":{"sample_count":"3","sample_sum":"0.125"}},{"name":"execution_round_instructions","unit":"count","value":"4000000"}],"coverage":{"truncated":false}})).unwrap();
    stop(&id, &StopOptions::default()).unwrap();
    let first = query(
        &id,
        "metrics",
        &Query {
            limit: 1,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(first["pagination"]["total"], "2");
    assert_eq!(first["pagination"]["next_cursor"], "1");
    assert_eq!(first["metrics"]["rows"][0]["unit"], "seconds");
    assert_eq!(
        first["metrics"]["rows"][0]["snapshot_id"],
        "initial-metrics"
    );
    assert!(
        first["metrics"]["semantics"]
            .as_str()
            .unwrap()
            .contains("not component CPU")
    );
    let second = query(
        &id,
        "metrics",
        &Query {
            limit: 1,
            cursor: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        second["metrics"]["rows"][0]["name"],
        "execution_round_instructions"
    );
    let pricing = query(&id, "pricing", &Query::default()).unwrap();
    assert!(
        pricing["pricing"]["snapshots"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    delete_run(&id).unwrap();
}

#[test]
fn optional_metrics_budget_loss_remains_visible() {
    let _serial = lock(&SERIAL);
    let id = start(RunConfig {
        max_retained_bytes: 1024 * 1024,
        ..Default::default()
    })
    .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        ingest_metrics(
            &id,
            json!({"kind":"ic_metrics_snapshot","payload":"x".repeat(400_000)})
        )
        .is_err()
    );
    let data = query(&id, "summary", &Query::default()).unwrap();
    assert_eq!(data["quality"]["dropped_metrics"], "1");
    assert!(
        data["quality"]["metric_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value == "metrics_snapshot_byte_budget_exhausted")
    );
    finish(&id);
}

#[test]
fn stopping_and_periodic_sampling_remain_monotonic() {
    let _serial = lock(&SERIAL);
    for _ in 0..3 {
        let id = start(RunConfig {
            sample_interval_ms: 10,
            memory_detail_interval_ms: 0,
            metrics_level: "none".into(),
            ..Default::default()
        })
        .unwrap()["run_id"]
            .as_str()
            .unwrap()
            .to_string();
        let handle = lookup(&id).unwrap();
        let gate = lock(&handle).sampling_gate.clone();
        let held = lock(&gate);
        std::thread::sleep(Duration::from_millis(35));
        let stopping_id = id.clone();
        let stopped =
            std::thread::spawn(move || stop(&stopping_id, &StopOptions::default()).unwrap());
        std::thread::sleep(Duration::from_millis(5));
        drop(held);
        stopped.join().unwrap();
        let run = lock(&handle);
        let times: Vec<_> = run.samples.iter().map(|sample| sample.time_ns).collect();
        assert!(times.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(run.last.time_ns, run.end_ns.unwrap());
        assert_eq!(run.counter_resets, 0);
        assert!(
            run.events
                .iter()
                .all(|event| event.end_ns <= run.end_ns.unwrap())
        );
        drop(run);
        delete_run(&id).unwrap();
    }
}

#[test]
fn measured_observer_cpu_is_excluded_from_native_parent() {
    let _serial = lock(&SERIAL);
    let id = capture("observer-exclusion");
    {
        let _native = scope("ic.test.native_work");
        {
            let _observer = ObserverGuard::start(ObserverKind::RecordIngest);
            burn();
        }
        burn();
    }
    stop(&id, &StopOptions::default()).unwrap();
    let data = query(&id, "components", &Query::default()).unwrap();
    let rows = data["components"].as_array().unwrap();
    let native = rows
        .iter()
        .find(|row| row["component_id"] == "ic.test.native_work")
        .unwrap();
    let observer = rows
        .iter()
        .find(|row| row["component_id"] == "ic.observability.record_ingest")
        .unwrap();
    assert!(number(&native["inclusive_cpu_ns"]) > number(&native["exclusive_cpu_ns"]));
    assert!(number(&observer["exclusive_cpu_ns"]) >= 2_000_000);
    assert_eq!(observer["attribution"], "measured_observer_cpu");
    let evidence = query(
        &id,
        "events",
        &Query {
            component: Some("ic.observability.record_ingest".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(evidence["events"].as_array().unwrap().is_empty());
    assert!(!evidence["observer_segments"].as_array().unwrap().is_empty());
    assert_eq!(
        evidence["observer_segments"][0]["kind"],
        "observer_cpu_batch"
    );
    assert!(
        evidence["observer_segments"][0]["wall_semantics"]
            .as_str()
            .unwrap()
            .contains("not one continuous")
    );
    delete_run(&id).unwrap();
}

#[test]
fn observer_aggregates_survive_segment_retention() {
    let _serial = lock(&SERIAL);
    let id = start(RunConfig {
        max_events: 1,
        memory_detail_interval_ms: 0,
        ..Default::default()
    })
    .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    {
        let _observer = ObserverGuard::start(ObserverKind::RecordIngest);
        burn();
    }
    event_fields("ic.test.event", "observed", &[]);
    stop(&id, &StopOptions::default()).unwrap();
    let data = query(&id, "components", &Query::default()).unwrap();
    let measured = data["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["component_id"] == "ic.observability.record_ingest")
        .unwrap();
    assert!(number(&measured["exclusive_cpu_ns"]) >= 2_000_000);
    assert!(number(&data["quality"]["dropped_observer_segments"]) > 0);
    let filtered = query(
        &id,
        "components",
        &Query {
            component: Some("ic.observability".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(filtered["quality"]["filtered_components_complete"], false);
    delete_run(&id).unwrap();
}

#[test]
fn zero_memory_detail_disables_all_pss_scans() {
    let _serial = lock(&SERIAL);
    let id = start(RunConfig {
        sample_interval_ms: 10,
        memory_detail_interval_ms: 0,
        metrics_level: "none".into(),
        ..Default::default()
    })
    .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    std::thread::sleep(Duration::from_millis(35));
    stop(&id, &StopOptions::default()).unwrap();
    let handle = lookup(&id).unwrap();
    let run = lock(&handle);
    assert!(run.baseline.pss_bytes.is_none() && run.last.pss_bytes.is_none());
    assert!(run.samples.iter().all(|sample| sample.pss_bytes.is_none()));
    drop(run);
    assert!(
        query(&id, "summary", &Query::default()).unwrap()["summary"]["peak_pss_bytes"].is_null()
    );
    delete_run(&id).unwrap();
}

#[test]
fn sequential_capture_epochs_preserve_new_observer_cpu() {
    let _serial = lock(&SERIAL);
    let first = capture("observer-epoch-first");
    event_fields("ic.test.epoch", "first", &[]);
    let first_epoch = lock(&lookup(&first).unwrap()).observer_epoch;
    stop(&first, &StopOptions::default()).unwrap();
    delete_run(&first).unwrap();

    // Stop leaves a completed Flush tail in this thread. The next capture
    // must keep it separate from newly measured work in the same category.
    let second = capture("observer-epoch-second");
    {
        let _observer = ObserverGuard::start(ObserverKind::Flush);
        burn();
    }
    event_fields("ic.test.epoch", "second", &[]);
    stop(&second, &StopOptions::default()).unwrap();
    let data = query(&second, "components", &Query::default()).unwrap();
    let measured = data["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["component_id"] == "ic.observability.flush")
        .unwrap();
    assert!(number(&measured["exclusive_cpu_ns"]) >= 2_000_000);
    assert_eq!(data["quality"]["boundary_crossing_scopes"], "0");
    assert!(number(&data["quality"]["excluded_observer_cpu_ns"]) > 0);
    assert_eq!(data["quality"]["observer_stop_flush_timed_out"], false);
    let handle = lookup(&second).unwrap();
    let run = lock(&handle);
    assert!(run.observer_epoch > first_epoch);
    assert!(
        run.observer_segments
            .iter()
            .all(|segment| segment.epoch == run.observer_epoch)
    );
    drop(run);
    delete_run(&second).unwrap();
}

#[test]
fn receiver_batches_are_bounded_by_time_packets_or_explicit_flush() {
    assert!(!receiver_flush_due(10_000_000, 0, 15, false, false));
    assert!(receiver_flush_due(10_000_000, 0, 16, false, false));
    assert!(receiver_flush_due(20_000_000, 0, 1, false, false));
    assert!(receiver_flush_due(1, 0, 1, true, false));
    assert!(receiver_flush_due(1, 0, 0, false, true));
    // An idle timeout does not recursively flush the previous flush's tail.
    assert!(!receiver_flush_due(100_000_000, 0, 0, true, false));
}

#[test]
fn recording_off_hot_path_does_not_allocate_read_clocks_or_open_control() {
    let _serial = lock(&SERIAL);
    // A fresh thread proves that disabled hooks do not initialize either native
    // scope TLS or observer-accounting TLS as a side effect.
    std::thread::spawn(assert_disabled_hot_path).join().unwrap();
}

#[test]
fn sampler_and_receiver_park_after_capture_stops() {
    let _serial = lock(&SERIAL);
    let id = capture("idle-workers");
    finish(&id);
    // Allow the final sampler iteration and stop-flush acknowledgement to park.
    std::thread::sleep(Duration::from_millis(50));
    let sampler = SAMPLER_WAKEUPS.load(Ordering::Relaxed);
    let receiver = RECEIVER_READS.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(75));
    assert_eq!(SAMPLER_WAKEUPS.load(Ordering::Relaxed), sampler);
    assert_eq!(RECEIVER_READS.load(Ordering::Relaxed), receiver);
}

#[test]
fn dormant_child_fixture() {
    let Ok(mode) = std::env::var("IC_PROFILE_FAST_PATH_TEST") else {
        return;
    };
    if mode == "hard_off" {
        initialize_transport().unwrap();
        assert!(transport_environment().is_empty());
        assert!(TRANSPORT.get().is_none());
        assert_disabled_hot_path();
        assert!(
            start(RunConfig::default())
                .unwrap_err()
                .contains(DISABLED_ENV)
        );
        return;
    }
    if mode == "long_tmpdir" {
        initialize_transport().unwrap();
        let transport = transport().unwrap();
        assert!(transport.socket_path.starts_with("/tmp/icp-"));
        assert!(transport.socket_path.len() < 104);
        return;
    }
    assert_eq!(mode, "warm_child");
    assert_disabled_hot_path();
    println!("IC_CONTROL_READY");
    std::io::stdout().flush().unwrap();
    use std::io::BufRead;
    for command in std::io::stdin().lock().lines() {
        match command.unwrap().as_str() {
            "probe" => {
                let active = enabled();
                if active {
                    let _scope = scope("ic.test.warm_child");
                    burn();
                } else {
                    assert_disabled_hot_path();
                }
                println!("IC_CONTROL {active} {}", observer_epoch());
                std::io::stdout().flush().unwrap();
            }
            "quit" => break,
            other => panic!("unexpected command: {other}"),
        }
    }
}

fn fast_path_child(mode: &str) -> std::process::Command {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", "tests::dormant_child_fixture", "--nocapture"])
        .env("IC_PROFILE_FAST_PATH_TEST", mode);
    child
}

#[test]
fn hard_off_and_long_tmpdir_are_supported() {
    let _serial = lock(&SERIAL);
    assert!(
        fast_path_child("hard_off")
            .env(DISABLED_ENV, "1")
            .status()
            .unwrap()
            .success()
    );
    // This deliberately exceeds sockaddr_un's path capacity and need not exist.
    assert!(
        fast_path_child("long_tmpdir")
            .env("TMPDIR", format!("/tmp/{}", "long".repeat(60)))
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn already_running_child_activates_disables_and_reactivates_without_polling() {
    use std::io::{BufRead, BufReader};
    let _serial = lock(&SERIAL);
    initialize_transport().unwrap();
    let mut child = fast_path_child("warm_child")
        .envs(transport_environment())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut read_protocol = || {
        loop {
            let mut line = String::new();
            assert_ne!(
                output.read_line(&mut line).unwrap(),
                0,
                "child exited before replying"
            );
            if line.starts_with("IC_CONTROL") {
                return line.trim().to_string();
            }
        }
    };
    assert_eq!(read_protocol(), "IC_CONTROL_READY");
    let mut previous_epoch = 0;
    for _ in 0..2 {
        let id = capture("warm-child");
        writeln!(input, "probe").unwrap();
        input.flush().unwrap();
        let reply = read_protocol();
        let epoch: u64 = reply
            .strip_prefix("IC_CONTROL true ")
            .unwrap()
            .parse()
            .unwrap();
        assert!(epoch > previous_epoch);
        previous_epoch = epoch;
        stop(&id, &StopOptions::default()).unwrap();
        let rows = query(&id, "components", &Query::default()).unwrap();
        assert!(
            rows["components"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["component_id"] == "ic.test.warm_child")
        );
        writeln!(input, "probe").unwrap();
        input.flush().unwrap();
        assert_eq!(read_protocol(), format!("IC_CONTROL false {epoch}"));
        delete_run(&id).unwrap();
    }
    writeln!(input, "quit").unwrap();
    input.flush().unwrap();
    assert!(child.wait().unwrap().success());
}

fn round_fixture(subnet: &str, round: u64) -> RoundSnapshot {
    fn numbers(value: &mut Value, start: u64, key: Option<&str>) {
        match value {
            Value::String(text) => {
                if let Ok(number) = text.parse::<i64>() {
                    *value = if matches!(key, Some("start_ns" | "end_ns")) {
                        json!(start.saturating_add(number as u64))
                    } else {
                        json!(number)
                    };
                }
            }
            Value::Array(values) => {
                for value in values {
                    numbers(value, start, None);
                }
            }
            Value::Object(values) => {
                for (key, value) in values {
                    numbers(value, start, Some(key));
                }
            }
            _ => {}
        }
    }
    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/round_budget.json")).unwrap();
    let mut value = fixture["rounds"]["rows"][0].clone();
    value["config"] = fixture["rounds"]["configurations"]["fixture-config"].clone();
    value["subnet_id"] = json!(subnet);
    value["round"] = json!(round);
    numbers(&mut value, round_clock_ns(), None);
    serde_json::from_value(value).unwrap()
}

#[test]
fn round_budget_survives_generic_loss_and_keeps_parallel_accounting_distinct() {
    let _serial = lock(&SERIAL);
    let id = start(RunConfig {
        max_events: 1,
        ..Default::default()
    })
    .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    for _ in 0..10 {
        event_fields("ic.test.event", "generic", &[]);
    }
    record_round(round_fixture("app", 7));
    stop(&id, &StopOptions::default()).unwrap();
    let data = query(&id, "rounds", &Query::default()).unwrap();
    assert!(number(&data["quality"]["dropped_events"]) > 0);
    let rounds = &data["rounds"];
    assert_eq!(rounds["coverage"]["generic_event_loss_independent"], true);
    assert_eq!(rounds["rows"].as_array().unwrap().len(), 1);
    let row = &rounds["rows"][0];
    assert_eq!(row["global_budget_consumed"], "2022048000");
    assert_eq!(row["sum_worker_consumed"], "2532000000");
    assert_eq!(row["remaining_instructions"], "-22047999");
    assert_eq!(row["initial_counter_exhausted"], true);
    assert_eq!(row["nominal_budget_exceeded"], false);
    assert_eq!(row["accounting_reconciles"], true);
    let config_id = row["config_id"].as_str().unwrap();
    assert_eq!(
        rounds["configurations"][config_id]["max_instructions_per_message"],
        "40000000000"
    );
    assert_eq!(
        rounds["configurations"][config_id]["max_instructions_per_slice"],
        "2000000000"
    );
    let selected = query(
        &id,
        "rounds",
        &Query {
            canister_id: Some("canister-0".into()),
            subnet_id: Some("app".into()),
            round_number: Some(7),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        selected["rounds"]["rows"][0]["iterations"][0]["workers"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        selected["rounds"]["rows"][0]["global_budget_consumed"],
        "2022048000"
    );
    assert_ne!(selected["query_id"], data["query_id"]);
    let compact = query(
        &id,
        "rounds",
        &Query {
            round_details: Some(false),
            ..Default::default()
        },
    )
    .unwrap();
    assert_ne!(compact["query_id"], data["query_id"]);
    assert_eq!(compact["rounds"]["detail_mode"], "summary");
    assert_eq!(
        compact["rounds"]["rows"][0]["details_omitted_by_query"],
        true
    );
    assert_eq!(compact["rounds"]["rows"][0]["details_complete"], true);
    assert_eq!(compact["rounds"]["rows"][0]["omitted_iterations"], "0");
    assert!(
        compact["rounds"]["rows"][0]["iterations"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        compact["rounds"]["rows"][0]["retained_iteration_count"],
        "2"
    );
    for field in [
        "global_budget_consumed",
        "guest_instructions",
        "sum_worker_consumed",
        "remaining_instructions",
        "finalization_instructions",
        "accounting_reconciles",
    ] {
        assert_eq!(compact["rounds"]["rows"][0][field], row[field], "{field}");
    }
    assert_eq!(compact["rounds"]["summary"], rounds["summary"]);
    assert_eq!(compact["rounds"]["coverage"], rounds["coverage"]);
    delete_run(&id).unwrap();
}

#[test]
fn round_retention_is_bounded_and_source_summary_precedes_pagination() {
    let _serial = lock(&SERIAL);
    let id = start(RunConfig {
        max_retained_bytes: 1024 * 1024,
        ..Default::default()
    })
    .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    for round in 0..100 {
        record_round(round_fixture(
            if round % 2 == 0 { "app" } else { "nns" },
            round,
        ));
    }
    stop(&id, &StopOptions::default()).unwrap();
    let data = query(
        &id,
        "rounds",
        &Query {
            limit: 1,
            ..Default::default()
        },
    )
    .unwrap();
    let coverage = &data["rounds"]["coverage"];
    assert_eq!(coverage["observed_rounds"], "100");
    assert!(number(&coverage["dropped_rounds"]) > 0);
    assert!(number(&coverage["retained_bytes"]) <= 1024 * 1024 / 8);
    assert_eq!(data["rounds"]["rows"].as_array().unwrap().len(), 1);
    assert_eq!(
        data["rounds"]["summary"]["by_subnet"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(number(&data["rounds"]["summary"]["round_count"]) > 1);
    assert_eq!(data["rounds"]["coverage"]["status"], "partial");
    delete_run(&id).unwrap();
}

#[test]
fn round_bundle_replays_and_legacy_bundle_reports_unavailable() {
    let _serial = lock(&SERIAL);
    let id = capture("round-bundle");
    record_round(round_fixture("app", 9));
    stop(&id, &StopOptions::default()).unwrap();
    let bundle = export_bundle(&id).unwrap();
    let imported = import_bundle(&bundle).unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        query(&imported, "rounds", &Query::default()).unwrap()["rounds"]["rows"][0]["round"],
        "9"
    );
    let mut decoded = Vec::new();
    flate2::read::GzDecoder::new(bundle.as_slice())
        .read_to_end(&mut decoded)
        .unwrap();
    let mut legacy: Value = serde_json::from_slice(&decoded).unwrap();
    legacy["run"].as_object_mut().unwrap().remove("rounds");
    let old = import_bundle(&serde_json::to_vec(&legacy).unwrap()).unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    let missing = query(&old, "rounds", &Query::default()).unwrap();
    assert_eq!(missing["rounds"]["coverage"]["status"], "unavailable");
    assert!(
        missing["rounds"]["configurations"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    for id in [old, imported, id] {
        delete_run(&id).unwrap();
    }
}

#[test]
fn round_slice_notes_are_local_and_cleared_on_finish_or_unwind() {
    let _serial = lock(&SERIAL);
    let id = capture("round-notes");
    let slice = RoundSliceCapture::start();
    round_slice_note_execution("ingress", Some("transfer"), Some("ingress:one"));
    round_slice_note_dirty_copy(12);
    let notes = slice.finish();
    assert_eq!(notes.kind.as_deref(), Some("ingress"));
    assert_eq!(notes.method.as_deref(), Some("transfer"));
    assert_eq!(notes.dirty_page_copy_instructions, 12);
    {
        let _abandoned = RoundSliceCapture::start();
        round_slice_note_dirty_copy(99);
    }
    let clean = RoundSliceCapture::start().finish();
    assert_eq!(clean.dirty_page_copy_instructions, 0);
    finish(&id);
}

#[test]
fn round_heap_delta_is_nullable_preserved_in_compact_and_compatible_with_older_bundles() {
    fn remove_heap(value: &mut Value) {
        match value {
            Value::Object(values) => {
                values.remove("heap_delta_bytes");
                for value in values.values_mut() {
                    remove_heap(value);
                }
            }
            Value::Array(values) => {
                for value in values {
                    remove_heap(value);
                }
            }
            _ => {}
        }
    }
    let _serial = lock(&SERIAL);
    let id = capture("round-heap-delta");
    let mut measured = round_fixture("app", 1);
    measured.heap_delta_bytes = Some(200_000_000);
    measured.config.max_heap_delta_per_iteration_bytes = 200_000_000;
    measured.stop_reasons = vec!["iteration_heap_delta_limit".into()];
    let mut total = 0;
    for (index, iteration) in measured.iterations.iter_mut().enumerate() {
        let bytes = if index == 0 { 80_000_000 } else { 120_000_000 };
        iteration.heap_delta_bytes = Some(bytes);
        iteration.workers[0].heap_delta_bytes = Some(bytes);
        iteration.workers[1].heap_delta_bytes = Some(0);
        for worker in &mut iteration.workers {
            for pass in &mut worker.canisters {
                pass.heap_delta_bytes = worker.heap_delta_bytes;
                for slice in &mut pass.slices {
                    slice.heap_delta_bytes = pass.heap_delta_bytes;
                }
            }
        }
        total += bytes;
    }
    assert_eq!(total, 200_000_000);
    record_round(measured);
    record_round(round_fixture("app", 2)); // previous captures did not measure this field
    let mut zero = round_fixture("app", 3);
    zero.heap_delta_bytes = Some(0);
    record_round(zero);
    stop(&id, &StopOptions::default()).unwrap();
    let data = query(&id, "rounds", &Query::default()).unwrap();
    assert_eq!(data["rounds"]["rows"][0]["heap_delta_bytes"], "200000000");
    assert_eq!(data["rounds"]["rows"][0]["heap_delta_limit_reached"], true);
    assert_eq!(
        data["rounds"]["rows"][0]["stop_reasons"][0],
        "iteration_heap_delta_limit"
    );
    assert!(data["rounds"]["rows"][1]["heap_delta_bytes"].is_null());
    assert!(data["rounds"]["rows"][1]["heap_delta_limit_reached"].is_null());
    assert_eq!(data["rounds"]["rows"][2]["heap_delta_bytes"], "0");
    assert_eq!(data["rounds"]["rows"][2]["heap_delta_limit_reached"], false);
    assert_eq!(data["rounds"]["summary"]["heap_delta_bytes"], "200000000");
    assert_eq!(data["rounds"]["summary"]["heap_delta_known_rounds"], "2");
    assert_eq!(data["rounds"]["summary"]["heap_delta_unknown_rounds"], "1");
    assert_eq!(
        data["rounds"]["summary"]["heap_delta_bytes_complete"],
        false
    );
    let compact = query(
        &id,
        "rounds",
        &Query {
            round_details: Some(false),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(compact["rounds"]["summary"], data["rounds"]["summary"]);
    for (compact, full) in compact["rounds"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .zip(data["rounds"]["rows"].as_array().unwrap())
    {
        assert_eq!(compact["heap_delta_bytes"], full["heap_delta_bytes"]);
        assert_eq!(
            compact["heap_delta_limit_reached"],
            full["heap_delta_limit_reached"]
        );
    }
    let bundle = export_bundle(&id).unwrap();
    let restored = import_bundle(&bundle).unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        query(&restored, "rounds", &Query::default()).unwrap()["rounds"]["rows"][0]["heap_delta_bytes"],
        "200000000"
    );
    let mut decoded = Vec::new();
    flate2::read::GzDecoder::new(bundle.as_slice())
        .read_to_end(&mut decoded)
        .unwrap();
    let mut older: Value = serde_json::from_slice(&decoded).unwrap();
    remove_heap(&mut older);
    let older = import_bundle(&serde_json::to_vec(&older).unwrap()).unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    let replayed = query(&older, "rounds", &Query::default()).unwrap();
    assert!(replayed["rounds"]["summary"]["heap_delta_bytes"].is_null());
    assert_eq!(
        replayed["rounds"]["summary"]["heap_delta_unknown_rounds"],
        "3"
    );
    assert!(replayed["rounds"]["rows"][0]["heap_delta_limit_reached"].is_null());
    for id in [older, restored, id] {
        delete_run(&id).unwrap();
    }
}
