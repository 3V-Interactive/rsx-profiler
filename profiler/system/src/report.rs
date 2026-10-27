use crate::types::{Query, Record, ResourceSample};
use crate::{Aggregate, Run};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

fn text(value: u64) -> Value {
    Value::String(value.to_string())
}
fn optional(value: Option<u64>) -> Value {
    value.map(text).unwrap_or(Value::Null)
}
fn delta(last: u64, first: u64) -> Option<u64> {
    last.checked_sub(first)
}
fn parse(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn snapshot_end(run: &Run) -> u64 {
    run.end_ns
        .unwrap_or_else(|| run.last.time_ns.max(run.last_event_ns))
}

fn offsets(run: &Run, query: &Query) -> (u64, u64) {
    let captured = snapshot_end(run).saturating_sub(run.start_ns);
    let start = query.start_ns.unwrap_or(0).min(captured);
    let end = query.end_ns.unwrap_or(captured).min(captured).max(start);
    (start, end)
}

fn proc_cpu_valid(sample: &ResourceSample) -> bool {
    !sample.processes.is_empty()
        && !sample
            .errors
            .iter()
            .any(|e| e == "proc_tree_snapshot_skew" || e == "configured_root_missing_or_pid_reused")
}

fn storage_delta(
    first: &ResourceSample,
    last: &ResourceSample,
    write: bool,
) -> (Option<u64>, &'static str) {
    let (cg_first, cg_last, proc_first, proc_last) = if write {
        (
            first.cgroup_write_bytes,
            last.cgroup_write_bytes,
            first.write_bytes,
            last.write_bytes,
        )
    } else {
        (
            first.cgroup_read_bytes,
            last.cgroup_read_bytes,
            first.read_bytes,
            last.read_bytes,
        )
    };
    if let (Some(a), Some(b)) = (cg_first, cg_last) {
        return (delta(b, a), "declared_cgroup_io_stat");
    }
    if let (Some(a), Some(b)) = (proc_first, proc_last) {
        return (
            delta(b, a),
            "proc_storage_accounting_live_tree_plus_waited_children",
        );
    }
    (None, "unavailable")
}

fn aliases(component: &str) -> &'static [&'static str] {
    match component {
        "ic.query" => &["ic.execution.query"],
        "ic.compilation" => &["ic.execution.compilation", "ic.execution.compiler"],
        "ic.sandbox" => &["ic.execution.sandbox"],
        "ic.xnet" => &["ic.pocketic.xnet"],
        _ => &[],
    }
}

fn component_matches(actual: &str, requested: &str) -> bool {
    std::iter::once(requested)
        .chain(aliases(requested).iter().copied())
        .any(|prefix| {
            actual == prefix
                || actual
                    .strip_prefix(prefix)
                    .is_some_and(|tail| tail.starts_with('.'))
        })
}

pub(crate) fn selected<'a>(run: &'a Run, query: &Query, contained: bool) -> Vec<&'a Record> {
    let start = run.start_ns.saturating_add(query.start_ns.unwrap_or(0));
    let end = run.start_ns.saturating_add(
        query
            .end_ns
            .unwrap_or_else(|| snapshot_end(run).saturating_sub(run.start_ns)),
    );
    run.events
        .iter()
        .filter(|event| {
            (if contained {
                event.start_ns >= start && event.end_ns <= end
            } else {
                event.end_ns >= start && event.start_ns <= end
            }) && query
                .component
                .as_ref()
                .is_none_or(|c| component_matches(&event.component_id, c))
                && query.process_id.is_none_or(|pid| event.pid == pid)
                && query.canister_id.as_ref().is_none_or(|id| {
                    [
                        "canister_id",
                        "sender",
                        "receiver",
                        "caller",
                        "callee",
                        "originator",
                    ]
                    .iter()
                    .any(|key| {
                        event.attributes.get(*key).and_then(Value::as_str) == Some(id.as_str())
                    })
                })
        })
        .collect()
}

fn all_window(query: &Query) -> bool {
    query.start_ns.is_none()
        && query.end_ns.is_none()
        && query.component.is_none()
        && query.canister_id.is_none()
        && query.process_id.is_none()
}

fn aggregates(run: &Run, query: &Query) -> BTreeMap<String, Aggregate> {
    if all_window(query) {
        return run.aggregates.clone();
    }
    let mut values: BTreeMap<String, Aggregate> = BTreeMap::new();
    for event in selected(run, query, true) {
        let value = values.entry(event.component_id.clone()).or_default();
        value.count += 1;
        value.inclusive_cpu_ns = value.inclusive_cpu_ns.saturating_add(event.cpu_ns);
        value.exclusive_cpu_ns = value
            .exclusive_cpu_ns
            .saturating_add(event.exclusive_cpu_ns);
        value.wall_ns = value
            .wall_ns
            .saturating_add(event.end_ns.saturating_sub(event.start_ns));
        value.exclusive_wall_ns = value
            .exclusive_wall_ns
            .saturating_add(event.exclusive_wall_ns);
        value.process_ids.insert(event.pid);
    }
    for segment in selected_observers(run, query) {
        let Some(kind) = crate::observer::ObserverKind::from_index(segment.kind) else {
            continue;
        };
        let value = values.entry(kind.component().to_string()).or_default();
        value.count = value.count.saturating_add(segment.count);
        value.inclusive_cpu_ns = value.inclusive_cpu_ns.saturating_add(segment.cpu_ns);
        value.exclusive_cpu_ns = value.exclusive_cpu_ns.saturating_add(segment.cpu_ns);
        value.wall_ns = value.wall_ns.saturating_add(segment.wall_ns);
        value.exclusive_wall_ns = value.exclusive_wall_ns.saturating_add(segment.wall_ns);
        value.process_ids.insert(segment.pid);
    }
    values
}

fn selected_observers<'a>(
    run: &'a Run,
    query: &Query,
) -> Vec<&'a crate::observer::ObserverSegment> {
    let (start, end) = offsets(run, query);
    let start = run.start_ns.saturating_add(start);
    let end = run.start_ns.saturating_add(end);
    run.observer_segments
        .iter()
        .filter(|segment| {
            segment.start_ns >= start
                && segment.end_ns <= end
                && query
                    .canister_id
                    .as_ref()
                    .is_none_or(|id| segment.canister_id.as_ref() == Some(id))
                && query.process_id.is_none_or(|pid| segment.pid == pid)
                && query.component.as_ref().is_none_or(|component| {
                    crate::observer::ObserverKind::from_index(segment.kind)
                        .is_some_and(|kind| component_matches(kind.component(), component))
                })
        })
        .collect()
}

fn samples<'a>(run: &'a Run, query: &Query) -> Vec<&'a ResourceSample> {
    let begin = run.start_ns.saturating_add(query.start_ns.unwrap_or(0));
    let end = run.start_ns.saturating_add(
        query
            .end_ns
            .unwrap_or(u64::MAX.saturating_sub(run.start_ns)),
    );
    run.samples
        .iter()
        .filter(|s| s.time_ns >= begin && s.time_ns <= end)
        .collect()
}

fn envelope_samples<'a>(
    run: &'a Run,
    query: &Query,
) -> Option<(&'a ResourceSample, &'a ResourceSample)> {
    if query.start_ns.is_none() && query.end_ns.is_none() {
        return Some((&run.baseline, &run.last));
    }
    let values = samples(run, query);
    if values.len() < 2 {
        return None;
    }
    Some((values[0], values[values.len() - 1]))
}

fn label(component: &str) -> String {
    component
        .strip_prefix("ic.")
        .unwrap_or(component)
        .replace('.', " / ")
}

fn component_rows(run: &Run, query: &Query) -> Vec<Value> {
    let mut values: Vec<_> = aggregates(run, query).into_iter().collect();
    values.sort_by(|a, b| {
        b.1.exclusive_cpu_ns
            .cmp(&a.1.exclusive_cpu_ns)
            .then_with(|| a.0.cmp(&b.0))
    });
    values.into_iter().map(|(id, a)| json!({
        "component_id":id,"label":label(&id),"exclusive_cpu_ns":a.exclusive_cpu_ns.to_string(),
        "inclusive_cpu_ns":a.inclusive_cpu_ns.to_string(),"wall_ns":a.wall_ns.to_string(),
        "exclusive_wall_ns":a.exclusive_wall_ns.to_string(),"count":a.count.to_string(),
        "process_ids":a.process_ids,"attribution":if (0..crate::observer::ObserverKind::COUNT).any(|index|crate::observer::ObserverKind::from_index(index as u8).is_some_and(|kind|kind.component()==id)){"measured_observer_cpu"}else{"measured_scope"},
        "wall_semantics":if (0..crate::observer::ObserverKind::COUNT).any(|index|crate::observer::ObserverKind::from_index(index as u8).is_some_and(|kind|kind.component()==id)){"sum of disjoint measured observer intervals; batch range is not continuous work"}else{"sum of completed scope durations; nested/parallel values are not additive CPU"}
    })).collect()
}

fn root_cohort(run: &Run, query: &Query) -> Value {
    let records = selected(run, query, false);
    let mut starts: BTreeMap<String, u64> = BTreeMap::new();
    let mut finishes: BTreeMap<String, u64> = BTreeMap::new();
    let mut failed = BTreeSet::new();
    for event in records {
        if event.attributes.get("cohort").and_then(Value::as_str) != Some("root_ingress") {
            continue;
        }
        let Some(id) = event.attributes.get("request_id").and_then(Value::as_str) else {
            continue;
        };
        match event.operation.as_str() {
            "request_started" => {
                starts.entry(id.into()).or_insert(event.start_ns);
            }
            "request_completed" => {
                finishes.entry(id.into()).or_insert(event.start_ns);
                if event
                    .attributes
                    .get("result")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !matches!(s, "ok" | "replied" | "completed" | "success"))
                {
                    failed.insert(id.to_string());
                }
            }
            _ => {}
        }
    }
    let mut latency: Vec<_> = starts
        .iter()
        .filter_map(|(id, start)| finishes.get(id).and_then(|end| end.checked_sub(*start)))
        .collect();
    latency.sort_unstable();
    let pending = starts
        .keys()
        .filter(|id| !finishes.contains_key(*id))
        .count();
    let left_censored = finishes
        .keys()
        .filter(|id| !starts.contains_key(*id))
        .count();
    json!({
        "name":"root_ingress","completion_source":"client_observed_result","window_policy":"starts and completions observed in selected window; unmatched boundaries are censored",
        "observed_starts":starts.len().to_string(),"observed_completions":finishes.len().to_string(),
        "matched_latency_count":latency.len().to_string(),"pending_or_right_censored":pending.to_string(),
        "left_censored":left_censored.to_string(),"failed_completions":failed.len().to_string(),
        "p95_latency_ns":optional(if latency.is_empty() { None } else { Some(latency[((latency.len()*95).div_ceil(100)).saturating_sub(1).min(latency.len()-1)]) }),
        "quantile_method":"empirical_nearest_rank_of_completed_matched_requests; pending requests excluded and reported",
        "complete":run.dropped_events==0 && pending==0 && left_censored==0,
        "observed":!starts.is_empty() || !finishes.is_empty()
    })
}

fn summary(run: &Run, query: &Query) -> Value {
    let (start_offset, end_offset) = offsets(run, query);
    let elapsed = end_offset.saturating_sub(start_offset);
    let pair = envelope_samples(run, query);
    let target_readable = pair.is_some_and(|(_, last)| !last.processes.is_empty());
    let cpu = pair.and_then(|(first, last)| {
        if let (Some(a), Some(b)) = (first.cgroup_cpu_ns, last.cgroup_cpu_ns) {
            return delta(b, a);
        }
        if !proc_cpu_valid(first) || !proc_cpu_valid(last) {
            return None;
        }
        Some(
            delta(last.user_ns, first.user_ns)?
                .saturating_add(delta(last.system_ns, first.system_ns)?),
        )
    });
    let user = pair
        .filter(|(a, b)| proc_cpu_valid(a) && proc_cpu_valid(b))
        .and_then(|(a, b)| delta(b.user_ns, a.user_ns));
    let system = pair
        .filter(|(a, b)| proc_cpu_valid(a) && proc_cpu_valid(b))
        .and_then(|(a, b)| delta(b.system_ns, a.system_ns));
    let (read, read_source) = pair
        .map(|(a, b)| storage_delta(a, b, false))
        .unwrap_or((None, "unavailable"));
    let (write, write_source) = pair
        .map(|(a, b)| storage_delta(a, b, true))
        .unwrap_or((None, "unavailable"));
    let attributed: u64 = aggregates(run, query)
        .values()
        .map(|a| a.exclusive_cpu_ns)
        .fold(0, u64::saturating_add);
    let sampled_elapsed = pair.map(|(a, b)| b.time_ns.saturating_sub(a.time_ns));
    let average_cores = cpu
        .zip(sampled_elapsed)
        .filter(|(_, ns)| *ns > 0)
        .map(|(cpu, ns)| cpu as f64 / ns as f64);
    let capacity = pair.map(|(_, s)| s.eligible_cpus);
    let cohort = root_cohort(run, query);
    let cohort_observed = cohort["observed"].as_bool() == Some(true);
    let selected_samples = samples(run, query);
    let peak_rss = if query.start_ns.is_none() && query.end_ns.is_none() {
        Some(run.sample_peak_rss)
    } else {
        selected_samples.iter().map(|s| s.rss_bytes).max()
    };
    let peak_pss = if query.start_ns.is_none() && query.end_ns.is_none() {
        run.sample_peak_pss
    } else {
        selected_samples.iter().filter_map(|s| s.pss_bytes).max()
    };
    let peak_cgroup = if query.start_ns.is_none() && query.end_ns.is_none() {
        run.sample_peak_cgroup_memory
    } else {
        selected_samples
            .iter()
            .filter_map(|s| s.cgroup_memory_bytes)
            .max()
    };
    json!({
        "elapsed_ns":elapsed.to_string(),"cpu_time_ns":optional(cpu),"user_cpu_ns":optional(user),"system_cpu_ns":optional(system),
        "average_core_equivalents":average_cores,"eligible_cpu_count":capacity,
        "capacity_utilization":average_cores.zip(capacity).filter(|(_,c)|*c>0.0).map(|(v,c)|v/c),
        "capacity_semantics":"root affinity capped by explicitly declared cgroup quotas; not a claim of isolated capacity",
        "peak_rss_bytes":optional(peak_rss.filter(|_|!run.baseline.processes.is_empty()||target_readable)),"peak_pss_bytes":optional(peak_pss),"peak_cgroup_memory_bytes":optional(peak_cgroup),
        "read_bytes":optional(read),"write_bytes":optional(write),
        "minor_faults":optional(pair.and_then(|(a,b)|delta(b.minor_faults,a.minor_faults))),
        "major_faults":optional(pair.and_then(|(a,b)|delta(b.major_faults,a.major_faults))),
        "attributed_cpu_ns":attributed.to_string(),"external_observer_cpu_ns":run.external_observer_cpu_ns.to_string(),"unattributed_cpu_ns":optional(cpu.map(|c|c.saturating_sub(attributed))),
        "attribution_exceeds_envelope_ns":optional(cpu.map(|c|attributed.saturating_sub(c))),
        "event_count":run.event_count.to_string(),"sample_count":run.sample_count.to_string(),
        "completed_root_requests":if cohort_observed { cohort["observed_completions"].clone() } else { Value::Null },
        "operations_per_second":if cohort_observed && elapsed>0 { parse(&cohort["observed_completions"]).map(|n|n as f64*1e9/elapsed as f64) } else { None },
        "p95_latency_ns":cohort["p95_latency_ns"],"latency_cohort":cohort,
        "storage_source":if read_source==write_source{read_source}else{"per_metric_sources"},"read_source":read_source,"write_source":write_source,
        "memory_source":if peak_cgroup.is_some(){"declared_cgroup_memory_current"}else{"summed_rss_not_unique"},
        "cpu_source":if pair.is_some_and(|(a,b)|a.cgroup_cpu_ns.is_some()&&b.cgroup_cpu_ns.is_some()){"declared_cgroup_cpu_stat"}else{"proc_live_tree_plus_waited_children"},
        "resource_window":pair.map(|(a,b)|json!({"start_ns":a.time_ns.saturating_sub(run.start_ns).to_string(),"end_ns":b.time_ns.saturating_sub(run.start_ns).to_string()})),
        "resource_filter_applied_to_components_only":query.component.is_some()||query.canister_id.is_some()||query.process_id.is_some(),
        "network_bytes":Value::Null,"network_unavailable_reason":"owned socket/interface collector not enabled; namespace totals are not per-process traffic"
    })
}

pub(crate) fn base(run: &Run, query: &Query) -> Value {
    let query_id = format!(
        "{}-{}-{:016x}",
        run.id,
        run.revision,
        hash(&serde_json::to_vec(query).unwrap_or_default())
    );
    let quality = json!({"dropped_events":run.dropped_events.to_string(),"dropped_samples":run.dropped_samples.to_string(),"dropped_metrics":run.dropped_metrics.to_string(),"metric_errors":run.metric_errors,"transport_dropped":run.transport_dropped.to_string(),"boundary_crossing_scopes":run.boundary_crossing_scopes.to_string(),"counter_resets":run.counter_resets.to_string(),"sampling_interval_ms":run.config.sample_interval_ms,"memory_detail_interval_ms":run.config.memory_detail_interval_ms,"metrics_level":run.config.metrics_level,"observer_segment_count":run.observer_segment_count.to_string(),"dropped_observer_segments":run.dropped_observer_segments.to_string(),"observer_accounting_overflow":run.observer_accounting_overflow.to_string(),"observer_accounting_mismatch":run.observer_accounting_mismatch.to_string(),"observer_accounting":"exclusive measured CPU categories; subtract from native parents; bounded discontinuous batches, no residual allocation","observer_epoch":run.observer_epoch.to_string(),"excluded_observer_cpu_ns":run.excluded_observer_cpu_ns.to_string(),"excluded_observer_segment_count":run.excluded_observer_segment_count.to_string(),"excluded_observer_overflow":run.excluded_observer_overflow,"observer_stop_flush_timed_out":run.observer_stop_flush_timed_out,"excluded_observer_semantics":"measured pending CPU from earlier generations or entirely outside this capture; excluded from current component totals","observer_tail":"final TLS/aggregation bookkeeping and last undelivered child flush can remain unattributed; receiver batches coalesce for 20ms or 16 packets with a bounded stop flush","resource_completeness":"sampled","component_completeness":"instrumented completed scopes; native samples unavailable","scope_boundary_policy":"only completed scopes wholly within capture; selected component windows exclude crossing scopes","filtered_components_complete":all_window(query)||(run.dropped_events==0&&run.dropped_observer_segments==0),"transport_loss_semantics":"best-effort loss reports; final unreported datagram loss remains possible","cpu_clock_resolution":"process counters quantized to OS ticks; component counters use thread CPU nanoseconds","collector_errors":run.last.errors,"imported":run.imported,"retained_bytes":crate::run_retained_bytes(run).to_string(),"max_retained_bytes":run.config.max_retained_bytes.to_string(),"global_retained_budget_bytes":crate::GLOBAL_RETAINED_BUDGET.to_string(),"retention_accounting":"allocation-aware conservative heap/container/capacity estimates; not measured RSS; export/query temporary buffers separate"});
    json!({
        "schema_version":1,"run_id":run.id,"query_id":query_id,"status":run.status,"name":run.config.name,"revision":run.revision.to_string(),
        "scope":{"backend":run.config.backend,"root_pid":run.config.root_pid,"extra_pids":run.config.extra_pids,"include_descendants":run.config.include_descendants,"instance_id":run.config.instance_id,"resource_scope":if run.config.cgroup_path.is_some(){"declared_cgroup"}else{"observed_process_tree"},"observed_nodes":["local"],"isolated":false,"cgroup_path":run.config.cgroup_path,"metadata":run.config.metadata},
        "window":{"clock":"host_monotonic","start_ns":offsets(run,query).0.to_string(),"end_ns":offsets(run,query).1.to_string(),"elapsed_ns":offsets(run,query).1.saturating_sub(offsets(run,query).0).to_string(),"foreground_finished":run.foreground_end_ns.is_some(),"foreground_end_ns":optional(run.foreground_end_ns.map(|v|v.saturating_sub(run.start_ns))),"drain_finished":false,"drain_policy":"bounded observation only; no maintenance or kernel-writeback quiescence barrier","drain_ms":run.drain_ms,"unix_start_ns":run.unix_start_ns},
        "quality":quality,
        "coverage":{"status":"partial","components":coverage(run),"unavailable":["owned_wire_bytes","kernel_cache_hits","perf_samples","exact_per_canister_physical_io","maintenance_quiescence"]},
        "summary":summary(run,query),"evidence_refs":{"event_query":"events","resource_query":"resources","dictionary_query":"explain"}
    })
}

fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, b| {
        (h ^ *b as u64).wrapping_mul(0x100000001b3)
    })
}

fn observer_value(run: &Run, segment: &crate::observer::ObserverSegment) -> Value {
    let component =
        crate::observer::ObserverKind::from_index(segment.kind).map(|kind| kind.component());
    json!({"id":format!("observer:{}:{}:{}:{}:{}:{}",segment.pid,segment.process_start_ticks,segment.tid,segment.kind,segment.start_ns,segment.end_ns),"kind":"observer_cpu_batch","epoch":segment.epoch.to_string(),"component_id":component,"pid":segment.pid,"tid":segment.tid,"process_start_ticks":segment.process_start_ticks.to_string(),"start_ns":segment.start_ns.saturating_sub(run.start_ns).to_string(),"end_ns":segment.end_ns.saturating_sub(run.start_ns).to_string(),"cpu_ns":segment.cpu_ns.to_string(),"exclusive_cpu_ns":segment.cpu_ns.to_string(),"wall_ns":segment.wall_ns.to_string(),"count":segment.count.to_string(),"canister_id":segment.canister_id,"attribution":"measured_observer_cpu","wall_semantics":"sum of disjoint exclusive measured intervals; start/end bound a batch and are not one continuous span","causal":false})
}

pub(crate) fn event_value(run: &Run, event: &Record, sequence: usize) -> Value {
    json!({"id":event.id,"sequence":sequence.to_string(),"component_id":event.component_id,"operation":event.operation,"kind":event.kind,"pid":event.pid,"tid":event.tid,"thread_incarnation":event.thread_incarnation.to_string(),"process_start_ticks":event.process_start_ticks.to_string(),"start_ns":event.start_ns.saturating_sub(run.start_ns).to_string(),"end_ns":event.end_ns.saturating_sub(run.start_ns).to_string(),"wall_ns":event.end_ns.saturating_sub(event.start_ns).to_string(),"exclusive_wall_ns":event.exclusive_wall_ns.to_string(),"cpu_ns":event.cpu_ns.to_string(),"exclusive_cpu_ns":event.exclusive_cpu_ns.to_string(),"parent_id":event.parent_id,"attributes":event.attributes})
}

fn sample_value(run: &Run, sample: &ResourceSample, sequence: usize) -> Value {
    let first = &run.baseline;
    let cpu = if let (Some(a), Some(b)) = (first.cgroup_cpu_ns, sample.cgroup_cpu_ns) {
        delta(b, a)
    } else {
        if !proc_cpu_valid(first) || !proc_cpu_valid(sample) {
            None
        } else {
            delta(sample.user_ns, first.user_ns)
                .zip(delta(sample.system_ns, first.system_ns))
                .map(|(a, b)| a.saturating_add(b))
        }
    };
    json!({"sequence":sequence.to_string(),"time_ns":sample.time_ns.saturating_sub(run.start_ns).to_string(),"cpu_time_ns":optional(cpu),"user_cpu_ns":optional(delta(sample.user_ns,first.user_ns)),"system_cpu_ns":optional(delta(sample.system_ns,first.system_ns)),"rss_bytes":if sample.processes.is_empty(){Value::Null}else{text(sample.rss_bytes)},"pss_bytes":optional(sample.pss_bytes),"cgroup_memory_bytes":optional(sample.cgroup_memory_bytes),"read_bytes":optional(storage_delta(first,sample,false).0),"write_bytes":optional(storage_delta(first,sample,true).0),"minor_faults":optional(delta(sample.minor_faults,first.minor_faults)),"major_faults":optional(delta(sample.major_faults,first.major_faults)),"eligible_cpu_count":sample.eligible_cpus,"process_count":sample.processes.len(),"processes":sample.processes.iter().map(|p|json!({"pid":p.pid,"ppid":p.ppid,"process_start_ticks":p.start_ticks.to_string(),"name":p.name,"rss_bytes":p.rss_bytes.to_string(),"pss_bytes":optional(p.pss_bytes),"user_cpu_ns":p.user_ns.to_string(),"system_cpu_ns":p.system_ns.to_string(),"threads":p.threads.to_string()})).collect::<Vec<_>>(),"pressure":{"cpu":sample.cpu_pressure,"memory":sample.memory_pressure,"io":sample.io_pressure},"errors":sample.errors})
}

pub(crate) fn query(run: &Run, view: &str, query: &Query) -> Result<Value, String> {
    let mut result = base(run, query);
    result["query_id"] = Value::String(format!(
        "{}-{view}",
        result["query_id"].as_str().unwrap_or_default()
    ));
    let cursor = query.cursor.unwrap_or(0) as usize;
    let limit = query.limit.max(1);
    match view {
        "rounds" => {
            result["rounds"] = crate::rounds::query(run, query);
            result["rounds"]["scheduler_model"] = scheduler_model();
        }
        "summary" | "status" => {}
        "components" => {
            let rows = component_rows(run, query);
            let total = rows.len();
            result["components"] = json!(
                rows.into_iter()
                    .skip(cursor)
                    .take(limit)
                    .collect::<Vec<_>>()
            );
            result["pagination"] = pagination(cursor, limit, total);
        }
        "events" | "evidence" | "trace" => {
            let rows = selected(run, query, false);
            let total = rows.len();
            result["events"] = json!(
                rows.into_iter()
                    .enumerate()
                    .skip(cursor)
                    .take(limit)
                    .map(|(i, e)| event_value(run, e, i))
                    .collect::<Vec<_>>()
            );
            result["pagination"] = pagination(cursor, limit, total);
            let segments = selected_observers(run, query);
            let total = segments.len();
            result["observer_segments"] = json!(
                segments
                    .into_iter()
                    .skip(cursor)
                    .take(limit)
                    .map(|segment| observer_value(run, segment))
                    .collect::<Vec<_>>()
            );
            result["observer_pagination"] = pagination(cursor, limit, total);
        }
        "resources" => {
            let raw = samples(run, query);
            let total = raw.len();
            let maximum = query.resolution.unwrap_or(250).clamp(2, 10_000);
            let rows: Vec<_> = if total > maximum {
                (0..maximum)
                    .map(|i| raw[i * (total - 1) / (maximum - 1)])
                    .collect()
            } else {
                raw
            };
            let decimated = rows.len();
            result["resources"] = json!({"samples":rows.into_iter().enumerate().skip(cursor).take(limit).map(|(i,s)|sample_value(run,s,i)).collect::<Vec<_>>(),"memory_source":result["summary"]["memory_source"],"cpu_source":result["summary"]["cpu_source"],"storage_source":result["summary"]["storage_source"],"decimation":{"method":"uniform_points","requested_max_points":maximum,"retained_points":total,"returned_series_points":decimated,"raw_peak_retained_in_summary":true},"history_truncated":run.dropped_samples>0});
            result["pagination"] = pagination(cursor, limit, decimated);
        }
        "flows" => {
            result["flows"] = crate::flow::query(run, query);
        }
        "metrics" => {
            let mut rows = Vec::new();
            let mut snapshots = Vec::new();
            for snapshot in run
                .metrics
                .iter()
                .filter(|value| value["kind"] == "ic_metrics_snapshot")
            {
                snapshots.push(json!({"snapshot_id":snapshot["snapshot_id"],"phase":snapshot["phase"],"clock":snapshot["clock"],"server_generation":snapshot["server_generation"],"observation":snapshot["observation"],"coverage":snapshot["coverage"],"limits":snapshot["limits"],"retained_rows":snapshot["rows"].as_array().map(Vec::len)}));
                if let Some(values) = snapshot["rows"].as_array() {
                    for value in values {
                        let mut value = value.clone();
                        if let Some(value) = value.as_object_mut() {
                            value.insert("snapshot_id".into(), snapshot["snapshot_id"].clone());
                            value.insert("phase".into(), snapshot["phase"].clone());
                            value.insert("observation".into(), snapshot["observation"].clone());
                        }
                        rows.push(value);
                    }
                }
            }
            let total = rows.len();
            result["metrics"] = json!({"rows":rows.into_iter().skip(cursor).take(limit).collect::<Vec<_>>(),"snapshots":snapshots,"semantics":"raw source counters/gauges/wall histograms; histogram seconds are not component CPU","snapshot_scope":"captured registries at named lifecycle phases","unapplied_filters":["component","canister_id","process_id","time_window"],"note":"These phase snapshots retain their original registry scope; no per-request attribution or interval interpolation is inferred."});
            result["pagination"] = pagination(cursor, limit, total);
        }
        "limits" => {
            let events: Vec<_> = selected(run, query, false)
                .into_iter()
                .filter(|e| {
                    e.operation.contains("limit")
                        || e.operation.contains("charged")
                        || e.attributes.contains_key("limit")
                })
                .collect();
            let total = events.len();
            result["limits"] = json!({"events":events.into_iter().enumerate().skip(cursor).take(limit).map(|(i,e)|event_value(run,e,i)).collect::<Vec<_>>(),"configuration":run.config.metadata,"completeness":"instrumented_events","note":"No limit event observed does not prove a limit was never binding outside covered paths."});
            result["pagination"] = pagination(cursor, limit, total);
        }
        "pricing" => {
            result["pricing"] = pricing(run, query);
        }
        "explain" => {
            result["dictionary"] = explain();
        }
        _ => return Err(format!("unknown profiling view: {view}")),
    }
    Ok(result)
}

fn pagination(cursor: usize, limit: usize, total: usize) -> Value {
    json!({"cursor":cursor.to_string(),"next_cursor":if cursor.saturating_add(limit)<total{Some((cursor+limit).to_string())}else{None},"total":total.to_string(),"limit":limit})
}

fn pricing(run: &Run, query: &Query) -> Value {
    let full = all_window(query);
    let mut logical = if full {
        run.logical_totals.clone()
    } else {
        BTreeMap::new()
    };
    let mut prices = if full {
        run.pricing_aggregates.clone()
    } else {
        BTreeMap::new()
    };
    if !full {
        for event in selected(run, query, true) {
            let number = |key: &str| {
                event.attributes.get(key).and_then(|v| {
                    v.as_str()
                        .and_then(|s| s.parse::<u128>().ok())
                        .or_else(|| v.as_u64().map(u128::from))
                })
            };
            for (operation, key, total_key) in [
                ("execution_end", "instructions", "ic_instructions"),
                ("slice_charged", "amount", "slice_round_instructions"),
            ] {
                if event.operation == operation
                    && let Some(amount) = number(key)
                {
                    let entry = logical
                        .entry(total_key.to_string())
                        .or_insert_with(|| "0".into());
                    *entry = entry
                        .parse::<u128>()
                        .unwrap_or(0)
                        .saturating_add(amount)
                        .to_string();
                }
            }
            if event.operation == "runtime_cost" {
                let field = |key| {
                    event
                        .attributes
                        .get(key)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string()
                };
                let (rule_id, unit, kind) = (field("rule_id"), field("unit"), field("kind"));
                if let Some(amount) = number("amount") {
                    let entry = prices
                        .entry(format!("{rule_id}:{unit}:{kind}"))
                        .or_insert_with(|| crate::PriceAggregate {
                            rule_id,
                            unit,
                            kind,
                            amount: "0".into(),
                            count: 0,
                        });
                    entry.amount = entry
                        .amount
                        .parse::<u128>()
                        .unwrap_or(0)
                        .saturating_add(amount)
                        .to_string();
                    entry.count += 1;
                }
            }
        }
    }
    let mut rows = Vec::new();
    let mut cycles: BTreeMap<String, u128> = BTreeMap::new();
    let mut round = 0_u128;
    let mut round_observed = false;
    for entry in prices.values() {
        let amount = entry.amount.parse::<u128>().unwrap_or(0);
        if entry.unit == "cycles" {
            let total = cycles.entry(entry.kind.clone()).or_default();
            *total = total.saturating_add(amount);
        }
        if entry.unit == "round_instructions" && entry.kind == "debit" {
            round = round.saturating_add(amount);
            round_observed = true;
        }
        rows.push(json!({"label":format!("{} ({})",entry.rule_id,entry.kind),"rule_id":entry.rule_id,"kind":entry.kind,"unit":entry.unit,"amount":entry.amount,"count":entry.count.to_string(),"scope":"observed_committed_runtime_cost_events","source":"runtime_cost_bridge"}));
    }
    if !round_observed && let Some(value) = logical.get("slice_round_instructions") {
        round = value.parse().unwrap_or(0);
        round_observed = true;
    }
    let instructions = logical.get("ic_instructions").cloned();
    if let Some(amount) = &instructions {
        rows.push(json!({"label":"Completed guest executions","amount":amount,"unit":"ic_instructions","scope":"observed_completed_execution_events","rule_id":Value::Null}));
    }
    if round_observed && !prices.values().any(|r| r.unit == "round_instructions") {
        rows.push(json!({"label":"Scheduler slice allowance","amount":round.to_string(),"unit":"round_instructions","scope":"observed_slice_events","rule_id":"ic.scheduler.slice.v1"}));
    }
    let cycle_observed = !cycles.is_empty();
    let cycle = |kind: &str| {
        if cycle_observed {
            Some(cycles.get(kind).copied().unwrap_or(0).to_string())
        } else {
            None
        }
    };
    let net = if cycle_observed {
        cycles
            .get("debit")
            .copied()
            .unwrap_or(0)
            .checked_add(cycles.get("prepayment").copied().unwrap_or(0))
            .and_then(|n| n.checked_sub(cycles.get("refund").copied().unwrap_or(0)))
            .map(|n| n.to_string())
    } else {
        None
    };
    let mut totals = json!({"ic_instructions":instructions,"cycles_debited":cycle("debit"),"cycles_prepaid":cycle("prepayment"),"cycles_refunded":cycle("refund"),"cycles_net_burned":net,"cycles_reserved":cycle("reservation"),"cycles_released":cycle("release"),"cycles_transferred":cycle("transfer"),"cycles_deferred":cycle("deferred_debit"),"round_instructions":if round_observed{Some(round.to_string())}else{None}});
    let snapshot = run
        .metrics
        .iter()
        .rev()
        .find(|v| v["kind"] == "pricing_delta");
    let mut source = "runtime_cost_bridge";
    if !cycle_observed
        && full
        && let Some(snapshot) = snapshot
    {
        for key in [
            "cycles_debited",
            "cycles_refunded",
            "cycles_prepaid",
            "cycles_net_burned",
        ] {
            if !snapshot["totals"][key].is_null() {
                totals[key] = snapshot["totals"][key].clone();
            }
        }
        if let Some(snapshot_rows) = snapshot["rows"].as_array() {
            rows.extend(snapshot_rows.iter().cloned());
        }
        source = "pricing_snapshot_delta";
    }
    json!({"totals":totals,"rows":rows,"snapshots":run.metrics.iter().filter(|value| value["kind"]=="pricing_snapshot"||value["kind"]=="pricing_delta").collect::<Vec<_>>(),"snapshot_cross_check":snapshot,"physical_resource_scope":"observed_process_tree_or_declared_cgroup","logical_ledger_scope":"observed_committed_events; snapshot deltas remain a separate cross-check","source":source,"complete":!run.pricing_aggregate_overflow && run.transport_dropped==0 && (full || run.dropped_events==0),"aggregates_survive_event_retention":full,"note":"Cycles debited and prepaid are gross outflows. The compatibility field cycles_net_burned is debit+prepayment-refund within this window: it can include outstanding prepayments refundable after capture, so it is not proof of settled lifetime burn. Reservations/releases/transfers/deferred debits are separate. Physical measurements never alter deterministic pricing."})
}

fn coverage(run: &Run) -> Vec<Value> {
    let pocket = run.config.backend == "pocketic";
    let mut result = Vec::new();
    for (id, description, pocket_impl) in COMPONENTS {
        let count = run
            .aggregates
            .iter()
            .filter(|(key, _)| component_matches(key, id))
            .map(|(_, v)| v.count)
            .sum::<u64>();
        result.push(json!({"component_id":id,"description":description,"implementation":if pocket{*pocket_impl}else{"real_or_external_requires_observed_scope"},"availability":if count>0{"enabled"}else{"not_observed"},"observation":if count>0{"cpu_scope_or_event"}else{"unavailable"},"completeness":if count>0&&run.dropped_events==0{"instrumented_scopes"}else{"unknown_or_truncated"},"observed_count":count.to_string()}));
    }
    result
}

const COMPONENTS: &[(&str, &str, &str)] = &[
    (
        "ic.accounting",
        "Committed cycle debits, prepayments, refunds and scheduling allowances",
        "real",
    ),
    (
        "ic.ingress",
        "Ingress HTTP, authentication, pools and admission",
        "path_dependent",
    ),
    (
        "ic.crypto",
        "Basic and threshold cryptography, caches and remote CSP vault",
        "path_dependent",
    ),
    (
        "ic.consensus",
        "Distributed proposals, validation, notarization, finalization and randomness",
        "emulated_or_absent",
    ),
    (
        "ic.p2p",
        "Artifact gossip, peers and QUIC transport",
        "absent",
    ),
    (
        "ic.certification",
        "State tree/proofs and certification signatures",
        "path_dependent",
    ),
    (
        "ic.messaging",
        "Batch delivery, same-subnet calls, queues and callbacks",
        "real",
    ),
    (
        "ic.xnet",
        "Streams, certified slices, payload assembly and network transport",
        "path_dependent",
    ),
    (
        "ic.execution",
        "Scheduler, setup, Wasm, System APIs and DTS",
        "real",
    ),
    (
        "ic.query",
        "Queries, inspection, composite calls and result cache",
        "real",
    ),
    (
        "ic.compilation",
        "Validation, instrumentation, compiler and code cache",
        "real",
    ),
    (
        "ic.sandbox",
        "Sandbox/launcher lifecycle, IPC and memory preparation",
        "real",
    ),
    (
        "ic.memory",
        "Logical memory, direct/native paths, maps, tracking and copies",
        "real",
    ),
    (
        "ic.state",
        "State commit/hash, checkpoint, overlays, merges, sync and GC",
        "real",
    ),
    (
        "ic.management",
        "Native management-canister operations",
        "real",
    ),
    (
        "ic.chain_key",
        "DKG/IDKG, ECDSA/Schnorr/vetKD preprocessing and signing",
        "emulated",
    ),
    (
        "ic.adapter",
        "HTTPS, BTC/DOGE adapters and external services",
        "path_dependent",
    ),
    (
        "ic.control",
        "Registry, topology, orchestrator and lifecycle",
        "external_or_absent",
    ),
    (
        "ic.host",
        "GuestOS, HostOS, VM, filesystem and device resources",
        "observed_boundary_only",
    ),
    (
        "ic.observability",
        "Profiler, logging, export and metrics overhead",
        "real",
    ),
];

fn scheduler_model() -> Value {
    json!({
        "scope":"The instrumented replicated canister scheduler; logical instruction progression, not a wall-clock timeline or a production throughput guarantee. Read each round's captured configuration for actual limits.",
        "iteration_steps":[
            "Before each inner iteration, eligible canisters are assigned to per-worker lists according to the deterministic schedule, with separate long/new execution pools.",
            "Each worker processes its assigned canisters sequentially. It can execute several queued messages/slices from one canister before moving to its next assigned canister, subject to budget, heap-delta, blocked-install and long-execution rules. A canister is not executed concurrently on multiple workers.",
            "Workers do not steal work from another worker's list. All workers join at an iteration barrier; a worker that finishes its list early waits.",
            "The scheduler collects results and finalizes the iteration, checks stopping conditions and inducts same-subnet messages if continuing. Another iteration rebuilds the schedule when eligible work and allowance remain."
        ],
        "budget_accounting":"Every worker starts an iteration with a copy of the current remaining counter. The shared counter loses that iteration's maximum worker consumption plus global finalization, not the sum of worker consumption. The busiest worker can change between iterations, so the charged path is not necessarily one physical thread's cumulative work.",
        "round_charges":"Worker consumption includes guest instructions, dirty-page-copy round charges, per-slice overhead and productive canister-pass overhead. Global finalization is added separately. These scheduler charges are distinct from the billed guest instruction ledger.",
        "dispatch_reserve":"For nominal round allowance R and S=max(update_slice,install_code_slice), the initial counter is R-S+1. Workers check this counter before starting another execution slice; they do not wait for one thread to accumulate R instructions. A slice started with positive remaining can finish after the counter becomes negative. Many small messages can exhaust dispatch near the initial counter instead of using the whole nominal allowance.",
        "example_application_defaults":{
            "nominal_round_instructions_per_worker":"4000000000",
            "max_slice_instructions":"2000000000",
            "initial_dispatch_counter":"2000000001",
            "scheduler_workers":"4",
            "approximate_aggregate_nominal_round_instructions":"16000000000",
            "max_regular_message_instructions":"40000000000",
            "interpretation":"Illustrative defaults, not captured limits or an exact hard ceiling: overhead and metered-block overshoot require their own accounting. Aggregate capacity assumes busy, balanced workers; it is not a fungible subnet pool. The 40B cap is per message across slices/rounds, and 2B is a slice cap, not a hard canister-round quota."
        },
        "chart":"Logical rounds · charged worker path / nominal worker budget divides the sum of iteration maxima plus finalization by R. With the illustrative 4B/2B defaults, a bar near 50% can already be near the dispatch gate. Use initial/remaining counters and actual stop reasons; do not interpret the bar as summed worker utilization or physical CPU utilization.",
        "other_stops":"The heap-delta guard, no eligible work, no progress and other captured stopping conditions can end the round before its instruction counter is exhausted. Logical heap delta is not RSS or disk traffic.",
        "sources":["rs/execution_environment/src/scheduler.rs: inner_round, execute_canisters_in_inner_round, execute_canisters_on_thread and initial round-counter reservation", "rs/execution_environment/src/scheduler/round_schedule.rs: start_iteration and partition_canisters_to_cores"]
    })
}

pub(crate) fn explain() -> Value {
    let mut result = json!({"schema_version":1,"name":"IC system profiler","planes":["physical_observation","logical_work","deterministic_pricing","admission_and_scheduling"],"components":COMPONENTS.iter().map(|(id,description,implementation)|json!({"component_id":id,"description":description,"pocketic_implementation":implementation,"aliases":aliases(id)})).collect::<Vec<_>>(),"units":{"cpu_ns":"thread/process CPU nanoseconds, not elapsed time or IC instructions","wall_ns":"host monotonic elapsed nanoseconds","rss_bytes":"summed resident set; shared mappings can be counted more than once","pss_bytes":"proportional shared-page attribution, sampled where readable","read_bytes":"storage accounting, not requested stable-memory bytes","round_instructions":"scheduler allowance, not additional billed guest instructions"},"coverage_notes":["PocketIC direct ingress bypasses native envelope authentication; HTTP gateway can verify it.","PocketIC uses real XNet stream/payload/routing code with in-process transport and stubbed certification signature verification.","PocketIC threshold replies do not measure distributed DKG/IDKG or production signing.","No owned network-byte or perf stack collector is enabled by this baseline.","CPU scopes are synchronous or per-future-poll; wall waits are not CPU.","Stop drain is a bounded observation interval, not a quiescence or durability guarantee.","Logical charges never depend on physical measurements."],"retention":{"max_runs":16,"max_active_runs":4,"max_events_per_run":200000,"max_samples_per_run":20000},"sources":["rs/pocket_ic_server/profiling/system/src/lib.rs","rs/pocket_ic_server/profiling/system/src/host.rs","profilingic.md"]});
    let defaults = crate::RunConfig::default();
    result["collection_defaults"] = json!({
        "sample_interval_ms": defaults.sample_interval_ms,
        "memory_detail_interval_ms": defaults.memory_detail_interval_ms,
        "memory_detail_zero": "disable all PSS scans; CPU, RSS and storage counters remain",
        "metrics_level": defaults.metrics_level,
        "metrics_levels": {"none":"explicitly disabled; no IC registry gathering", "standard":"raw scalars, labels, units and histogram count/sum", "full":"standard plus bounded histogram buckets and summary quantiles"},
        "snapshots":"initial and stop; foreground_end is added only when drain_ms > 0"
    });
    result["rounds"] = json!({
        "query":"rounds","source":"one compact local scheduler snapshot per completed subnet round; retained independently of generic events and sandbox transport",
        "configuration":"captured SchedulerConfig values keyed by config_id; no configured limits inferred for old bundles",
        "initial_budget":"actual signed starting counter; nominal per-worker limit minus a slice reserve plus one can differ from the configured nominal limit",
        "global_accounting":"subtract maximum worker consumption per inner iteration plus all-canister finalization; summed worker work is separate",
        "execution_accounting":"guest instructions include IC API/page weights; dirty-copy round charges, per-slice overhead and productive-canister-pass overhead are distinct",
        "message_total":"completed_message_instructions is the whole message and can include slices from prior rounds; do not add it to this-round guest totals",
        "negative_remaining":"initial counter exhaustion does not by itself imply exceeding the nominal configured per-worker limit",
        "heap_delta":"heap_delta_bytes is the logical scheduler delta, not physical RAM/RSS or disk writes; the configured max_heap_delta_per_iteration_bytes also gates the round-cumulative sum of worker deltas checked between inner iterations; missing legacy measurements remain null",
        "heap_summary":"summary heap_delta_bytes sums known rounds only; inspect heap_delta_known_rounds, heap_delta_unknown_rounds and heap_delta_bytes_complete before treating it as the full interval",
        "slice_boundary":"the configured instruction slice limit is a metering gate; a metered block can cross it, and DTS carries the counter overrun into the next slice; a small overrun alone is not a protocol violation",
        "filters":"subnet_id,round_id,round_number,host time,pid; canister filter selects whole rounds without reducing global worker budgets",
        "retention":{"max_rounds":crate::rounds::MAX_ROUNDS,"byte_budget":"one eighth of per-run retained-byte limit","policy":"retain newest completed rounds; explicit dropped/detail-omitted coverage","max_iterations":crate::MAX_ROUND_ITERATIONS,"max_passes":crate::MAX_ROUND_PASSES,"max_slices":crate::MAX_ROUND_SLICES}
    });
    result["rounds"]["scheduler_model"] = scheduler_model();
    let kinds = [
        (
            "scope_create",
            "Creating native profiling records and inherited context",
        ),
        (
            "scope_attribute",
            "Preparing profiling labels and refreshing inherited context",
        ),
        (
            "scope_drop",
            "Finishing scope clocks, nesting and record publication",
        ),
        (
            "event",
            "Constructing logical and lifecycle profiling events",
        ),
        (
            "transport_encode",
            "Encoding and sending child-process profiling datagrams",
        ),
        (
            "transport_receive",
            "Receiving and decoding profiling datagrams in the collector",
        ),
        (
            "record_ingest",
            "Checking ownership, updating aggregates and retaining records",
        ),
        (
            "flush",
            "Publishing bounded batches of measured profiler overhead",
        ),
    ];
    result["observer_accounting"] = json!({
        "components": kinds.iter().map(|(kind,description)| json!({"component_id":format!("ic.observability.{kind}"),"description":description,"attribution":"measured_observer_cpu"})).collect::<Vec<_>>(),
        "units":"exclusive measured native thread CPU nanoseconds",
        "native_parents":"measured observer CPU is excluded from native parent exclusive CPU; residual CPU is never allocated to these rows",
        "evidence":"events.observer_segments and observer_pagination; batches are discontinuous measurements and are separate from native timeline spans and causal edges",
        "epochs":"earlier capture tails are excluded with explicit quality counters; receiver batches flush at stop with a bounded timeout",
        "limits":"probe clocks, final TLS bookkeeping and undelivered child tails can remain unattributed; physical counters are sampled and OS-tick quantized"
    });
    result["sources"].as_array_mut().unwrap().extend([
        json!("rs/pocket_ic_server/profiling/system/src/observer.rs"),
        json!("rs/pocket_ic_server/profiling/system/src/retention.rs"),
        json!("rs/pocket_ic_server/profiling/system/src/rounds.rs"),
    ]);
    result
}
