//! Private process transport. Packed field identifiers reduce repeated names;
//! values and public JSON reports retain their original representation.
use crate::{MAX_RECORD_BYTES, RemoteFrame};
use serde::Serialize;
use std::io::{self, Write};

// Packed struct field positions are part of this private version. Bump it if
// fields are reordered; adding defaults at the end preserves existing indices.
const PREFIX: &[u8; 4] = b"ICP2";

struct BoundedWriter<'a>(&'a mut Vec<u8>);

impl Write for BoundedWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_RECORD_BYTES.saturating_sub(self.0.len()) {
            return Err(io::Error::other("profiling transport frame is too large"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Reuses the sender's buffer and never emits a partial or oversized frame.
pub(super) fn encode(frame: &RemoteFrame, buffer: &mut Vec<u8>) -> bool {
    buffer.clear();
    buffer.extend_from_slice(PREFIX);
    let writer = serde_cbor::ser::IoWrite::new(BoundedWriter(&mut *buffer));
    let encoded = frame
        .serialize(&mut serde_cbor::Serializer::new(writer).packed_format())
        .is_ok();
    if !encoded {
        buffer.clear();
    }
    encoded
}

/// Old child processes can continue sending JSON during a local handoff.
pub(super) fn decode(bytes: &[u8]) -> Option<RemoteFrame> {
    if bytes.len() > MAX_RECORD_BYTES {
        return None;
    }
    if let Some(payload) = bytes.strip_prefix(PREFIX) {
        serde_cbor::from_slice(payload).ok()
    } else {
        serde_json::from_slice(bytes).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observer::{ObserverSegment, RetiredOverflow};
    use crate::types::Record;
    use serde_json::{Value, json};

    fn frame() -> RemoteFrame {
        RemoteFrame {
            record: Record {
                id: "record:42".to_string(),
                component_id: "ic.execution.sandbox".to_string(),
                operation: "execute".to_string(),
                kind: "scope".to_string(),
                pid: u32::MAX,
                tid: u64::MAX,
                thread_incarnation: u64::MAX - 1,
                process_start_ticks: 123,
                ancestry: vec![(1, 23), (u32::MAX, u64::MAX)],
                start_ns: 123_456_789,
                end_ns: 987_654_321,
                cpu_ns: 10_000,
                exclusive_cpu_ns: 9_000,
                exclusive_wall_ns: 8_000,
                parent_id: Some("parent:9".to_string()),
                attributes: [
                    ("uint".to_string(), json!(u64::MAX)),
                    ("int".to_string(), json!(i64::MIN)),
                    (
                        "nested".to_string(),
                        json!({"雪":[null,true,false,0.1,-0.0,3.5,"💻"]}),
                    ),
                    ("null".to_string(), Value::Null),
                ]
                .into(),
            },
            dropped: u64::MAX,
            observers: vec![ObserverSegment {
                kind: 3,
                epoch: u64::MAX,
                start_ns: 4,
                end_ns: 8,
                cpu_ns: 3,
                wall_ns: 4,
                count: 2,
                pid: 99,
                tid: 100,
                process_start_ticks: 101,
                canister_id: Some("aaaaa-aa".to_string()),
            }],
            observer_overflow: 55,
            observer_mismatch: 6,
            observer_retired_overflow: RetiredOverflow {
                cpu_ns: 10,
                wall_ns: 20,
                count: 30,
                batches: 40,
            },
        }
    }

    #[test]
    fn packed_frame_preserves_all_fields_and_reuses_buffer() {
        let original = frame();
        let mut buffer = Vec::with_capacity(MAX_RECORD_BYTES);
        let pointer = buffer.as_ptr();
        assert!(encode(&original, &mut buffer));
        assert_eq!(buffer.as_ptr(), pointer);
        assert!(buffer.starts_with(PREFIX));
        assert!(buffer.len() < serde_json::to_vec(&original).unwrap().len());
        let restored = decode(&buffer).unwrap();
        assert_eq!(
            serde_json::to_value(&original).unwrap(),
            serde_json::to_value(&restored).unwrap()
        );
        assert_eq!(restored.record.attributes["uint"].as_u64(), Some(u64::MAX));
    }

    #[test]
    fn accepts_legacy_json_including_missing_optional_fields() {
        let original = frame();
        let restored = decode(&serde_json::to_vec(&original).unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(&original).unwrap(),
            serde_json::to_value(restored).unwrap()
        );
        let minimal = json!({"record":original.record,"dropped":u64::MAX});
        let restored = decode(&serde_json::to_vec(&minimal).unwrap()).unwrap();
        assert!(restored.observers.is_empty());
        assert_eq!(restored.observer_overflow, 0);
        assert_eq!(restored.observer_mismatch, 0);
        assert_eq!(restored.observer_retired_overflow.count, 0);
    }

    #[test]
    fn frame_limit_includes_prefix_and_failure_clears_partial_output() {
        let mut original = frame();
        original.record.operation = "x".repeat(4096);
        let mut buffer = Vec::new();
        assert!(encode(&original, &mut buffer));
        // Both strings use the same CBOR length-header width, allowing an
        // exact boundary without depending on the other fields' encoded size.
        original
            .record
            .operation
            .push_str(&"x".repeat(MAX_RECORD_BYTES - buffer.len()));
        assert!(encode(&original, &mut buffer));
        assert_eq!(buffer.len(), MAX_RECORD_BYTES);
        assert!(decode(&buffer).is_some());
        original.record.operation.push('x');
        assert!(!encode(&original, &mut buffer));
        assert!(buffer.is_empty());
        original.record.operation = "x".repeat(MAX_RECORD_BYTES * 2);
        assert!(!encode(&original, &mut buffer));
        assert!(buffer.is_empty());
        assert!(encode(&frame(), &mut buffer));
        assert!(decode(&buffer).is_some());
    }

    #[test]
    fn rejects_truncated_trailing_unknown_version_and_oversized_frames() {
        let mut buffer = Vec::new();
        assert!(encode(&frame(), &mut buffer));
        for end in 0..buffer.len() {
            assert!(
                decode(&buffer[..end]).is_none(),
                "accepted truncation at {end}"
            );
        }
        buffer.push(0);
        assert!(decode(&buffer).is_none());
        buffer.pop();
        buffer[3] = b'3';
        assert!(decode(&buffer).is_none());
        assert!(decode(&vec![b' '; MAX_RECORD_BYTES + 1]).is_none());
    }
}
