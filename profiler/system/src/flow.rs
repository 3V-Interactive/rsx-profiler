//! Message lifecycle reconstruction. Sharing an ID is correlation; only named
//! protocol transitions and explicit execution/context ownership produce arrows.
use crate::{Query, Run, types::Record};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

fn attr<'a>(event: &'a Record, key: &str) -> &'a str {
    event
        .attributes
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn key(event: &Record, fields: &[&str]) -> Option<String> {
    let values: Vec<_> = fields.iter().map(|field| attr(event, field)).collect();
    if values.iter().any(|v| v.is_empty()) {
        return None;
    }
    // JSON encoding avoids delimiter collisions in arbitrary identity strings.
    serde_json::to_string(&values).ok()
}

fn execution_key(event: &Record) -> Option<String> {
    key(event, &["canister_id", "logical_execution_id"])
}

fn context_key(event: &Record) -> Option<String> {
    key(
        event,
        &["canister_id", "logical_execution_id", "call_context_id"],
    )
}

fn message_key(event: &Record) -> Option<String> {
    key(event, &["call_id", "message_kind", "sender", "receiver"])
}

fn stream_key(event: &Record) -> Option<String> {
    key(
        event,
        &[
            "call_id",
            "message_kind",
            "source_subnet",
            "destination_subnet",
            "stream_index",
            "sender",
            "receiver",
        ],
    )
}

fn execution_message_key(event: &Record) -> Option<String> {
    let call = attr(event, "call_id");
    let kind = attr(event, "kind");
    let (direction, sender, receiver) = match kind {
        "request" => ("request", attr(event, "caller"), attr(event, "canister_id")),
        "callback" => (
            "response",
            attr(event, "callee"),
            attr(event, "canister_id"),
        ),
        _ => return None,
    };
    if call.is_empty() || sender.is_empty() || receiver.is_empty() {
        return None;
    }
    serde_json::to_string(&[call, direction, sender, receiver]).ok()
}

fn is_inducted(event: &Record) -> bool {
    matches!(event.operation.as_str(), "local_induct" | "stream_induct")
        && !matches!(attr(event, "status"), "rejected" | "failed" | "error")
}

#[derive(Default)]
struct Graph {
    edges: Vec<Value>,
    scope_edges: Vec<Value>,
    correlations: Vec<Value>,
    unresolved: Vec<Value>,
    missing_scope_parents: u64,
}

struct Builder<'a> {
    graph: Graph,
    all: BTreeMap<&'a str, &'a Record>,
    selected_ids: BTreeSet<&'a str>,
    seen: BTreeSet<(String, String, String)>,
}

impl<'a> Builder<'a> {
    fn parent_scope_contains(&self, child: &Record, ancestor: &str) -> bool {
        let mut parent = child.parent_id.as_deref();
        let mut visited = BTreeSet::new();
        while let Some(id) = parent {
            if id == ancestor {
                return true;
            }
            if !visited.insert(id) {
                return false;
            }
            parent = self
                .all
                .get(id)
                .and_then(|event| event.parent_id.as_deref());
        }
        false
    }

    fn missing(&mut self, target: &Record, relation: &str, reason: &str, candidates: usize) {
        self.graph.unresolved.push(json!({"target_event_id":target.id,"relation":relation,"reason":reason,"candidate_count":candidates}));
    }

    fn edge(&mut self, source: &Record, target: &Record, kind: &str, identity: &str) {
        if source.id == target.id {
            return;
        }
        if source.start_ns > target.start_ns {
            self.missing(target, kind, "clock_order_conflict", 1);
            return;
        }
        if !self.selected_ids.contains(source.id.as_str())
            || !self.selected_ids.contains(target.id.as_str())
        {
            return;
        }
        if !self
            .seen
            .insert((source.id.clone(), target.id.clone(), kind.to_string()))
        {
            return;
        }
        self.graph.edges.push(json!({
            "id":format!("{kind}:{}:{}",source.id,target.id),"source_event_id":source.id,"target_event_id":target.id,
            "kind":kind,"identity":identity,"causal":true,"attribution":"explicit_lifecycle_or_execution_ownership",
            "source_operation":source.operation,"target_operation":target.operation,
            "message_kind":attr(target,"message_kind"),"source_status":attr(source,"status"),"target_status":attr(target,"status")
        }));
    }

    fn unique(&mut self, sources: &[&'a Record], target: &'a Record, kind: &str, identity: &str) {
        match sources {
            [source] => self.edge(source, target, kind, identity),
            [] => self.missing(target, kind, "source_not_observed_or_outside_selection", 0),
            _ => self.missing(
                target,
                kind,
                "ambiguous_identity_or_repeated_attempt",
                sources.len(),
            ),
        }
    }

    fn execution_owner(&mut self, starts: &[&'a Record], target: &'a Record, kind: &str) {
        if starts.is_empty() {
            self.missing(target, kind, "execution_start_not_observed", 0);
            return;
        }
        // An execution_start is emitted inside its input/resume scope. Matching
        // that ancestor establishes the physical invocation even under retries.
        let owned: Vec<_> = starts
            .iter()
            .copied()
            .filter(|start| {
                start
                    .parent_id
                    .as_deref()
                    .is_some_and(|parent| self.parent_scope_contains(target, parent))
            })
            .collect();
        if !owned.is_empty() {
            self.unique(&owned, target, kind, attr(target, "logical_execution_id"));
        } else if starts.len() == 1 {
            // Exact logical execution + canister is a valid fallback only for
            // one observed invocation. Multiple incarnations/attempts stay gaps.
            self.unique(starts, target, kind, attr(target, "logical_execution_id"));
        } else {
            self.missing(
                target,
                kind,
                "physical_execution_owner_ambiguous",
                starts.len(),
            );
        }
    }
}

fn insert<'a>(map: &mut BTreeMap<String, Vec<&'a Record>>, key: Option<String>, event: &'a Record) {
    if let Some(key) = key {
        map.entry(key).or_default().push(event);
    }
}

fn reconstruct<'a>(events: &[&'a Record], all: &'a std::collections::VecDeque<Record>) -> Graph {
    let mut builder = Builder {
        graph: Graph::default(),
        all: all.iter().map(|event| (event.id.as_str(), event)).collect(),
        selected_ids: events.iter().map(|event| event.id.as_str()).collect(),
        seen: BTreeSet::new(),
    };
    let mut execution_starts: BTreeMap<String, Vec<&Record>> = BTreeMap::new();
    let mut roots: BTreeMap<String, Vec<&Record>> = BTreeMap::new();
    let mut contexts: BTreeMap<String, Vec<&Record>> = BTreeMap::new();
    let mut message_stages: BTreeMap<(String, String), Vec<&Record>> = BTreeMap::new();
    let mut stream_stages: BTreeMap<(String, String), Vec<&Record>> = BTreeMap::new();
    let mut correlations: BTreeMap<(String, String), Vec<&Record>> = BTreeMap::new();

    for event in events {
        if let Some(parent) = &event.parent_id {
            if builder.selected_ids.contains(parent.as_str()) {
                builder.graph.scope_edges.push(json!({"id":format!("parent:{}",event.id),"source_event_id":parent,"target_event_id":event.id,"kind":"scope_parent","causal":false,"structural":true,"attribution":"recorded_span_parent"}));
            } else {
                builder.graph.missing_scope_parents += 1;
            }
        }
        for identity in ["call_id", "request_id", "logical_execution_id"] {
            let value = attr(event, identity);
            if !value.is_empty() {
                correlations
                    .entry((identity.to_string(), value.to_string()))
                    .or_default()
                    .push(event);
            }
        }
        if event.kind != "event" {
            continue;
        }
        if matches!(
            event.operation.as_str(),
            "execution_start" | "execution_resume"
        ) {
            insert(&mut execution_starts, execution_key(event), event);
        }
        if event.operation == "request_started" {
            insert(&mut roots, key(event, &["request_id"]), event);
        }
        if matches!(
            event.operation.as_str(),
            "call_context" | "callback_context"
        ) {
            insert(&mut contexts, context_key(event), event);
        }
        if let Some(identity) = message_key(event) {
            message_stages
                .entry((event.operation.clone(), identity))
                .or_default()
                .push(event);
        }
        if let Some(identity) = stream_key(event) {
            stream_stages
                .entry((event.operation.clone(), identity))
                .or_default()
                .push(event);
        }
    }

    for event in events {
        if event.kind != "event" {
            continue;
        }
        match event.operation.as_str() {
            "request_completed" => {
                if let Some(identity) = key(event, &["request_id"]) {
                    builder.unique(
                        roots.get(&identity).map(Vec::as_slice).unwrap_or_default(),
                        event,
                        "root_request_lifecycle",
                        attr(event, "request_id"),
                    );
                }
            }
            "execution_start" => {
                if attr(event, "kind") == "ingress" {
                    if let Some(identity) = key(event, &["request_id"]) {
                        builder.unique(
                            roots.get(&identity).map(Vec::as_slice).unwrap_or_default(),
                            event,
                            "ingress_execution",
                            attr(event, "request_id"),
                        );
                    }
                } else if let Some(identity) = execution_message_key(event) {
                    let candidates: Vec<_> = ["local_induct", "stream_induct"]
                        .iter()
                        .flat_map(|stage| {
                            message_stages
                                .get(&(stage.to_string(), identity.clone()))
                                .into_iter()
                                .flatten()
                                .copied()
                        })
                        .filter(|source| is_inducted(source))
                        .collect();
                    builder.unique(
                        &candidates,
                        event,
                        "induction_to_execution",
                        attr(event, "call_id"),
                    );
                }
            }
            "execution_end" => {
                if let Some(identity) = execution_key(event) {
                    builder.execution_owner(
                        execution_starts
                            .get(&identity)
                            .map(Vec::as_slice)
                            .unwrap_or_default(),
                        event,
                        "execution_lifecycle",
                    );
                }
            }
            "call_context" | "callback_context" => {
                if let Some(identity) = execution_key(event) {
                    builder.execution_owner(
                        execution_starts
                            .get(&identity)
                            .map(Vec::as_slice)
                            .unwrap_or_default(),
                        event,
                        if event.operation == "callback_context" {
                            "callback_context"
                        } else {
                            "execution_context"
                        },
                    );
                }
            }
            "output_enqueued" | "response_enqueued" => {
                if let Some(identity) = execution_key(event) {
                    builder.execution_owner(
                        execution_starts
                            .get(&identity)
                            .map(Vec::as_slice)
                            .unwrap_or_default(),
                        event,
                        "execution_output",
                    );
                }
                if let Some(identity) = context_key(event) {
                    let sources: Vec<_> = contexts
                        .get(&identity)
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|source| {
                            let parent_request = attr(event, "parent_request_id");
                            let parent_call = attr(event, "parent_call_id");
                            (parent_request.is_empty()
                                || attr(source, "parent_request_id") == parent_request)
                                && (parent_call.is_empty()
                                    || attr(source, "parent_call_id") == parent_call)
                        })
                        .collect();
                    builder.unique(&sources, event, "context_output", &identity);
                }
            }
            "stream_enqueue" | "local_induct" => {
                if let Some(identity) = message_key(event) {
                    let source = if attr(event, "message_kind") == "response" {
                        "response_enqueued"
                    } else {
                        "output_enqueued"
                    };
                    builder.unique(
                        message_stages
                            .get(&(source.to_string(), identity.clone()))
                            .map(Vec::as_slice)
                            .unwrap_or_default(),
                        event,
                        if event.operation == "stream_enqueue" {
                            "output_to_stream"
                        } else {
                            "output_to_local_induction"
                        },
                        &identity,
                    );
                }
            }
            "stream_receive" => {
                if let Some(identity) = stream_key(event) {
                    builder.unique(
                        stream_stages
                            .get(&("stream_enqueue".into(), identity.clone()))
                            .map(Vec::as_slice)
                            .unwrap_or_default(),
                        event,
                        "stream_delivery",
                        &identity,
                    );
                }
            }
            "stream_induct" => {
                if let Some(identity) = stream_key(event) {
                    let received = stream_stages.get(&("stream_receive".into(), identity.clone()));
                    // Older captures have no receive hook. Exact directed
                    // stream identity still links enqueue to induction attempt.
                    let (sources, kind) = if let Some(received) = received {
                        (received.as_slice(), "stream_induction")
                    } else {
                        (
                            stream_stages
                                .get(&("stream_enqueue".into(), identity.clone()))
                                .map(Vec::as_slice)
                                .unwrap_or_default(),
                            "stream_delivery",
                        )
                    };
                    builder.unique(sources, event, kind, &identity);
                }
            }
            _ => {}
        }
    }
    for ((identity, value), records) in correlations {
        if records.len() < 2 {
            continue;
        }
        builder.graph.correlations.push(json!({"identity_kind":identity,"identity":value,"causal":false,"event_count":records.len().to_string(),"event_ids":records.iter().take(64).map(|event|event.id.as_str()).collect::<Vec<_>>(),"event_ids_truncated":records.len()>64,"semantics":"shared identity / workflow ownership only; no causal neighbor inference"}));
    }
    builder.graph
}

pub(crate) fn query(run: &Run, query: &Query) -> Value {
    let mut events = crate::report::selected(run, query, false);
    events.sort_by(|a, b| a.start_ns.cmp(&b.start_ns).then_with(|| a.id.cmp(&b.id)));
    let graph = reconstruct(&events, &run.events);
    let limit = query.limit.max(1);
    let cursor = query.cursor.unwrap_or(0) as usize;
    let selected_edges: Vec<_> = graph
        .edges
        .iter()
        .skip(cursor)
        .take(limit)
        .cloned()
        .collect();
    let endpoint_ids: BTreeSet<_> = selected_edges
        .iter()
        .flat_map(|edge| {
            [
                edge["source_event_id"].as_str(),
                edge["target_event_id"].as_str(),
            ]
        })
        .flatten()
        .collect();
    let visible_ids: BTreeSet<_> = events
        .iter()
        .skip(cursor)
        .take(limit)
        .map(|e| e.id.as_str())
        .chain(endpoint_ids)
        .collect();
    json!({
        "edges":selected_edges,"scope_edges":graph.scope_edges.iter().skip(cursor).take(limit).collect::<Vec<_>>(),
        "correlations":graph.correlations.iter().skip(cursor).take(limit.min(128)).collect::<Vec<_>>(),
        "events":events.iter().enumerate().filter(|(_,event)|visible_ids.contains(event.id.as_str())).map(|(i,event)|crate::report::event_value(run,event,i)).collect::<Vec<_>>(),
        "completeness":"explicit observed lifecycle links; shared identities are correlation only; unobserved/repeated identities remain unresolved",
        "critical_path":Value::Null,"unresolved_joins":graph.unresolved.len().to_string(),
        "unresolved":graph.unresolved.iter().skip(cursor).take(limit).collect::<Vec<_>>(),
        "unresolved_scope_parents":graph.missing_scope_parents.to_string(),
        "pagination":{"cursor":cursor.to_string(),"total_edges":graph.edges.len().to_string(),"total_events":events.len().to_string(),"limit":limit,"next_cursor":if cursor.saturating_add(limit)<graph.edges.len(){Some((cursor+limit).to_string())}else{None}},
        "identity_scope":"run-local protocol IDs plus direction/endpoints/stream position; no guessed canister-incarnation or nearest-event pairing",
        "truncated":run.dropped_events>0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> std::collections::VecDeque<Record> {
        let data: Value =
            serde_json::from_str(include_str!("../fixtures/xnet_lifecycle.json")).unwrap();
        data["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| Record {
                id: event["id"].as_str().unwrap().into(),
                component_id: event["component_id"].as_str().unwrap().into(),
                operation: event["operation"].as_str().unwrap().into(),
                kind: event["kind"].as_str().unwrap().into(),
                pid: event["pid"].as_u64().unwrap() as u32,
                tid: event["tid"].as_u64().unwrap(),
                start_ns: event["start_ns"].as_str().unwrap().parse().unwrap(),
                end_ns: event["end_ns"].as_str().unwrap().parse().unwrap(),
                parent_id: event["parent_id"].as_str().map(str::to_string),
                attributes: event["attributes"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn real_three_xnet_requests_have_directional_causal_paths() {
        let records = fixture();
        let selected: Vec<_> = records.iter().collect();
        let graph = reconstruct(&selected, &records);
        let calls: BTreeSet<_> = records
            .iter()
            .filter(|event| event.operation == "output_enqueued")
            .map(|event| attr(event, "call_id"))
            .collect();
        assert_eq!(calls.len(), 3);
        let by_id: BTreeMap<_, _> = records.iter().map(|e| (e.id.as_str(), e)).collect();
        for call in calls {
            for direction in ["request", "response"] {
                let edges: Vec<_> = graph
                    .edges
                    .iter()
                    .filter(|edge| edge["message_kind"] == direction)
                    .filter(|edge| {
                        let target = by_id[edge["target_event_id"].as_str().unwrap()];
                        attr(target, "call_id") == call
                    })
                    .collect();
                assert!(
                    edges.iter().any(|edge| edge["kind"] == "output_to_stream"),
                    "missing committed {direction} output for {call}"
                );
                assert!(
                    edges.iter().any(|edge| edge["kind"] == "stream_delivery"),
                    "missing directed stream delivery for {call}"
                );
            }
            let call_edges: Vec<_> = graph
                .edges
                .iter()
                .filter(|edge| {
                    let target = by_id[edge["target_event_id"].as_str().unwrap()];
                    attr(target, "call_id") == call
                })
                .collect();
            assert_eq!(
                call_edges
                    .iter()
                    .filter(|edge| edge["kind"] == "induction_to_execution")
                    .count(),
                2,
                "request and callback must both join to their own induction"
            );
            assert!(
                call_edges
                    .iter()
                    .any(|edge| edge["kind"] == "callback_context")
            );
        }
        assert_eq!(
            graph
                .edges
                .iter()
                .filter(|edge| edge["kind"] == "root_request_lifecycle")
                .count(),
            3
        );
        assert!(
            graph
                .edges
                .iter()
                .all(|edge| edge["kind"] != "observed_identity_sequence"
                    && edge["kind"] != "scope_parent"
                    && edge["causal"] == true)
        );
        assert!(
            !graph
                .edges
                .iter()
                .any(|edge| edge["source_operation"] == "callback_context"
                    && edge["target_operation"] == "request_completed"),
            "ownership alone cannot establish root reply cause"
        );
    }

    #[test]
    fn same_identity_alone_never_creates_causal_arrows() {
        let mut first = Record {
            id: "one".into(),
            kind: "scope".into(),
            start_ns: 1,
            end_ns: 2,
            ..Default::default()
        };
        first.attributes.insert("call_id".into(), json!("owner:1"));
        let mut second = first.clone();
        second.id = "two".into();
        second.start_ns = 3;
        second.end_ns = 4;
        second.parent_id = Some("one".into());
        let all = std::collections::VecDeque::from([first, second]);
        let selected: Vec<_> = all.iter().collect();
        let graph = reconstruct(&selected, &all);
        assert!(graph.edges.is_empty());
        assert_eq!(graph.scope_edges.len(), 1);
        assert_eq!(graph.correlations.len(), 1);
        assert_eq!(graph.correlations[0]["causal"], false);
    }

    #[test]
    fn repeated_tentative_outputs_do_not_guess_the_committed_source() {
        let mut all = fixture();
        let mut repeated = all
            .iter()
            .find(|event| event.operation == "output_enqueued")
            .unwrap()
            .clone();
        let call = attr(&repeated, "call_id").to_string();
        repeated.id = "repeated-attempt-or-incarnation".into();
        all.push_back(repeated);
        let selected: Vec<_> = all.iter().collect();
        let graph = reconstruct(&selected, &all);
        assert!(!graph.edges.iter().any(|edge| {
            edge["kind"] == "output_to_stream"
                && edge["identity"]
                    .as_str()
                    .is_some_and(|id| id.contains(&call))
                && edge["message_kind"] == "request"
        }));
        assert!(
            graph
                .unresolved
                .iter()
                .any(|entry| entry["relation"] == "output_to_stream"
                    && entry["reason"] == "ambiguous_identity_or_repeated_attempt")
        );
    }
}
