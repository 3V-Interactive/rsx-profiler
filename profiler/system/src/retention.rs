//! Allocation-free retention estimates. This is bounded-buffer accounting, not
//! measured RSS: allocator arenas, shared pages and exporter peaks are separate.
//!
//! String/Vec spare capacities are included. B-tree storage uses a conservative
//! Rust standard-library node/occupancy model, plus allocation overhead. Charges
//! cover the larger of estimated live representation and a JSON wire bound;
//! serialization itself never runs on these accounting paths.

use crate::Aggregate;
use crate::types::{ProcessSample, Record, ResourceSample};
#[cfg(test)]
use crate::{PriceAggregate, types::RunConfig};
use serde_json::Value;
use std::{collections::BTreeMap, mem::size_of};

const ALLOCATION_OVERHEAD: usize = 64;
const MAX_DEPTH: usize = 128;

#[derive(Clone, Copy, Default)]
struct Size {
    heap: usize,
    wire: usize,
}

impl Size {
    fn retained(self, inline: usize) -> usize {
        inline
            .saturating_add(self.heap)
            .max(inline.saturating_add(self.wire))
    }
}

fn allocation(bytes: usize) -> usize {
    if bytes == 0 {
        0
    } else {
        bytes.saturating_add(ALLOCATION_OVERHEAD)
    }
}
fn vector<T>(capacity: usize) -> usize {
    allocation(capacity.saturating_mul(size_of::<T>()))
}
fn text_heap(text: &String) -> usize {
    allocation(text.capacity())
}
fn optional_text(text: &Option<String>) -> usize {
    text.as_ref().map_or(0, text_heap)
}

fn text_wire(text: &str) -> usize {
    2usize.saturating_add(
        text.bytes()
            .map(|byte| match byte {
                b'"' | b'\\' => 2,
                0..=0x1f => 6,
                _ => 1,
            })
            .fold(0usize, usize::saturating_add),
    )
}

/// Standard B-tree nodes have up to11 keys/values and12 edges, with at least5
/// keys in non-root nodes. An empty map can retain an allocated root after
/// removals. Round node storage up before adding the allocation allowance.
fn tree<K, V>(len: usize) -> usize {
    let nodes = 1usize.saturating_add(len.saturating_sub(1) / 5);
    let node = 32usize
        .saturating_add(11usize.saturating_mul(size_of::<K>().saturating_add(size_of::<V>())))
        .saturating_add(12usize.saturating_mul(size_of::<usize>()));
    let rounded = node.checked_next_power_of_two().unwrap_or(usize::MAX);
    nodes.saturating_mul(allocation(rounded))
}

fn object(map: &BTreeMap<String, Value>, depth: usize) -> Size {
    let mut result = Size {
        heap: tree::<String, Value>(map.len()),
        wire: 2,
    };
    for (key, value) in map {
        let value = parts(value, depth + 1);
        result.heap = result
            .heap
            .saturating_add(text_heap(key))
            .saturating_add(value.heap);
        result.wire = result
            .wire
            .saturating_add(text_wire(key))
            .saturating_add(2)
            .saturating_add(value.wire);
    }
    result
}

fn parts(value: &Value, depth: usize) -> Size {
    if depth >= MAX_DEPTH {
        return Size {
            heap: usize::MAX,
            wire: usize::MAX,
        };
    }
    match value {
        Value::Null => Size { heap: 0, wire: 4 },
        Value::Bool(_) => Size { heap: 0, wire: 5 },
        // IC profiling fields use ordinary finite f64/i64/u64 numbers. Large
        // protocol counters are decimal strings and are covered by that branch.
        Value::Number(_) => Size { heap: 0, wire: 32 },
        Value::String(text) => Size {
            heap: text_heap(text),
            wire: text_wire(text),
        },
        Value::Array(values) => {
            let mut result = Size {
                heap: vector::<Value>(values.capacity()),
                wire: 2,
            };
            for value in values {
                let value = parts(value, depth + 1);
                result.heap = result.heap.saturating_add(value.heap);
                result.wire = result.wire.saturating_add(value.wire).saturating_add(1);
            }
            result
        }
        Value::Object(values) => {
            // serde_json uses a BTreeMap in the workspace's enabled features.
            // Its public map iterator avoids cloning/rebuilding that map.
            let mut result = Size {
                heap: tree::<String, Value>(values.len()),
                wire: 2,
            };
            for (key, value) in values {
                let value = parts(value, depth + 1);
                result.heap = result
                    .heap
                    .saturating_add(text_heap(key))
                    .saturating_add(value.heap);
                result.wire = result
                    .wire
                    .saturating_add(text_wire(key))
                    .saturating_add(value.wire)
                    .saturating_add(2);
            }
            result
        }
    }
}

pub(crate) fn value(value: &Value) -> usize {
    parts(value, 0).retained(size_of::<Value>())
}

pub(crate) fn record(record: &Record) -> usize {
    let attributes = object(&record.attributes, 0);
    let mut size = Size {
        heap: attributes
            .heap
            .saturating_add(vector::<(u32, u64)>(record.ancestry.capacity())),
        wire: 1024usize
            .saturating_add(attributes.wire)
            .saturating_add(record.ancestry.len().saturating_mul(64)),
    };
    for text in [
        &record.id,
        &record.component_id,
        &record.operation,
        &record.kind,
    ] {
        size.heap = size.heap.saturating_add(text_heap(text));
        size.wire = size.wire.saturating_add(text_wire(text));
    }
    size.heap = size.heap.saturating_add(optional_text(&record.parent_id));
    size.wire = size
        .wire
        .saturating_add(record.parent_id.as_ref().map_or(4, |text| text_wire(text)));
    size.retained(size_of::<Record>())
}

pub(crate) fn sample(sample: &ResourceSample) -> usize {
    let mut size = Size {
        heap: vector::<ProcessSample>(sample.processes.capacity())
            .saturating_add(vector::<String>(sample.errors.capacity())),
        wire: 2048,
    };
    for process in &sample.processes {
        size.heap = size.heap.saturating_add(text_heap(&process.name));
        size.wire = size
            .wire
            .saturating_add(1024)
            .saturating_add(text_wire(&process.name));
    }
    for error in &sample.errors {
        size.heap = size.heap.saturating_add(text_heap(error));
        size.wire = size.wire.saturating_add(text_wire(error)).saturating_add(1);
    }
    for pressure in [
        &sample.cpu_pressure,
        &sample.memory_pressure,
        &sample.io_pressure,
    ] {
        size.heap = size.heap.saturating_add(optional_text(pressure));
        size.wire = size
            .wire
            .saturating_add(pressure.as_ref().map_or(4, |text| text_wire(text)));
    }
    size.retained(size_of::<ResourceSample>())
}

#[cfg(test)]
pub(crate) fn config(config: &RunConfig) -> usize {
    let metadata = parts(&config.metadata, 0);
    let mut size = Size {
        heap: metadata
            .heap
            .saturating_add(vector::<u32>(config.extra_pids.capacity()))
            .saturating_add(tree::<u32, u64>(config.pinned_processes.len())),
        wire: 2048usize
            .saturating_add(metadata.wire)
            .saturating_add(config.extra_pids.len().saturating_mul(32)),
    };
    for text in [&config.name, &config.backend, &config.metrics_level] {
        size.heap = size.heap.saturating_add(text_heap(text));
        size.wire = size.wire.saturating_add(text_wire(text));
    }
    size.heap = size.heap.saturating_add(optional_text(&config.cgroup_path));
    size.wire = size.wire.saturating_add(
        config
            .cgroup_path
            .as_ref()
            .map_or(4, |text| text_wire(text)),
    );
    size.retained(size_of::<RunConfig>())
}

pub(crate) fn aggregate(values: &BTreeMap<String, Aggregate>) -> usize {
    let mut size = Size {
        heap: tree::<String, Aggregate>(values.len()),
        wire: 2,
    };
    for (key, aggregate) in values {
        size.heap = size
            .heap
            .saturating_add(text_heap(key))
            .saturating_add(tree::<u32, ()>(aggregate.process_ids.len()));
        size.wire = size
            .wire
            .saturating_add(text_wire(key))
            .saturating_add(1024)
            .saturating_add(aggregate.process_ids.len().saturating_mul(32));
    }
    size.retained(size_of::<BTreeMap<String, Aggregate>>())
}

#[cfg(test)]
pub(crate) fn prices(values: &BTreeMap<String, PriceAggregate>) -> usize {
    let mut size = Size {
        heap: tree::<String, PriceAggregate>(values.len()),
        wire: 2,
    };
    for (key, price) in values {
        for text in [key, &price.rule_id, &price.unit, &price.kind, &price.amount] {
            size.heap = size.heap.saturating_add(text_heap(text));
            size.wire = size.wire.saturating_add(text_wire(text));
        }
        size.wire = size.wire.saturating_add(512);
    }
    size.retained(size_of::<BTreeMap<String, PriceAggregate>>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spare(text: &str, capacity: usize) -> String {
        let mut value = String::with_capacity(capacity);
        value.push_str(text);
        value
    }

    #[test]
    fn json_values_cover_wire_escaping_and_spare_container_capacity() {
        let mut array = Vec::with_capacity(4096);
        array.push(Value::String(spare("x", 8192)));
        let input = Value::Array(array);
        assert!(value(&input) >= 4096 * size_of::<Value>() + 8192);
        for input in [
            input,
            json!({"\u{0}quote\"":"é\u{2028}\n\\\u{1f}"}),
            json!([u64::MAX, i64::MIN, true, false, null, 1.2e-100]),
            json!({"empty":{},"nested":[{"a":"b"}]}),
        ] {
            assert!(value(&input) >= serde_json::to_vec(&input).unwrap().len());
        }
    }

    #[test]
    fn record_accounts_for_every_variable_field_and_its_wire_bound() {
        let mut input = Record {
            id: spare("id", 8192),
            component_id: spare("component", 2048),
            operation: spare("operation", 1024),
            kind: spare("scope", 512),
            parent_id: Some(spare("parent", 4096)),
            ancestry: Vec::with_capacity(128),
            ..Default::default()
        };
        input.ancestry.push((u32::MAX, u64::MAX));
        input.attributes.insert(
            spare("payload", 512),
            json!({"deep":["\n\u{0}\"",u64::MAX]}),
        );
        let estimate = record(&input);
        assert!(
            estimate
                >= size_of::<Record>()
                    + 8192
                    + 2048
                    + 1024
                    + 512
                    + 4096
                    + 128 * size_of::<(u32, u64)>()
        );
        assert!(estimate >= serde_json::to_vec(&input).unwrap().len());
    }

    #[test]
    fn resource_sample_preserves_spare_process_error_and_pressure_allocations() {
        let mut processes = Vec::with_capacity(128);
        processes.push(ProcessSample {
            name: spare("sandbox", 8192),
            ..Default::default()
        });
        let mut errors = Vec::with_capacity(64);
        errors.push(spare("permission denied", 4096));
        let input = ResourceSample {
            processes,
            errors,
            cpu_pressure: Some(spare("some avg10=0", 4096)),
            memory_pressure: Some(spare("some avg10=1", 2048)),
            io_pressure: Some(spare("some avg10=2", 1024)),
            eligible_cpus: 128.0,
            ..Default::default()
        };
        assert!(
            sample(&input)
                >= size_of::<ResourceSample>()
                    + 128 * size_of::<ProcessSample>()
                    + 64 * size_of::<String>()
                    + 8192
                    + 4096
                    + 4096
                    + 2048
                    + 1024
        );
        assert!(sample(&input) >= serde_json::to_vec(&input).unwrap().len());
    }

    #[test]
    fn configuration_and_dictionary_estimates_cover_all_dynamic_metadata() {
        let input = RunConfig {
            name: spare("run", 8192),
            backend: spare("replica", 4096),
            metrics_level: spare("standard", 1024),
            metadata: json!({"one":["two",{"three":"four"}]}),
            cgroup_path: Some(spare("/sys/fs/cgroup", 2048)),
            extra_pids: Vec::with_capacity(1000),
            ..Default::default()
        };
        assert!(config(&input) >= serde_json::to_vec(&input).unwrap().len());
        assert!(config(&input) >= 8192 + 4096 + 1024 + 2048 + 4000);
        let mut aggregates = BTreeMap::new();
        let mut a = Aggregate::default();
        a.process_ids.insert(u32::MAX);
        aggregates.insert("component".to_string(), a);
        assert!(aggregate(&aggregates) >= serde_json::to_vec(&aggregates).unwrap().len());
        let prices = BTreeMap::from([(
            "key".to_string(),
            PriceAggregate {
                rule_id: "rule".into(),
                unit: "cycles".into(),
                kind: "debit".into(),
                amount: u128::MAX.to_string(),
                count: u64::MAX,
            },
        )]);
        assert!(self::prices(&prices) >= serde_json::to_vec(&prices).unwrap().len());
    }

    #[test]
    fn very_deep_metadata_is_rejected_by_saturating_accounting() {
        let mut input = Value::Null;
        for _ in 0..MAX_DEPTH + 2 {
            input = Value::Array(vec![input]);
        }
        assert_eq!(value(&input), usize::MAX);
    }
}
