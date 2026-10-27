use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RunConfig {
    pub name: String,
    pub sample_interval_ms: u64,
    pub memory_detail_interval_ms: u64,
    pub metrics_level: String,
    pub max_events: usize,
    pub max_samples: usize,
    pub max_retained_bytes: usize,
    pub root_pid: Option<u32>,
    pub extra_pids: Vec<u32>,
    pub include_descendants: bool,
    pub backend: String,
    pub instance_id: Option<usize>,
    pub metadata: Value,
    pub cgroup_path: Option<String>,
    #[serde(skip)]
    #[doc(hidden)]
    pub pinned_processes: BTreeMap<u32, u64>,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            name: "System profile".to_string(),
            sample_interval_ms: 100,
            memory_detail_interval_ms: 1000,
            metrics_level: "standard".into(),
            max_events: 100_000,
            max_samples: 10_000,
            max_retained_bytes: 64 * 1024 * 1024,
            root_pid: None,
            extra_pids: Vec::new(),
            include_descendants: true,
            backend: "pocketic".to_string(),
            instance_id: None,
            metadata: Value::Null,
            cgroup_path: None,
            pinned_processes: BTreeMap::new(),
        }
    }
}

impl RunConfig {
    pub(crate) fn sampling_config(&self) -> Self {
        Self {
            sample_interval_ms: self.sample_interval_ms,
            memory_detail_interval_ms: self.memory_detail_interval_ms,
            root_pid: self.root_pid,
            extra_pids: self.extra_pids.clone(),
            include_descendants: self.include_descendants,
            cgroup_path: self.cgroup_path.clone(),
            pinned_processes: self.pinned_processes.clone(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StopOptions {
    pub drain_ms: u64,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Query {
    pub subnet_id: Option<String>,
    pub round_id: Option<String>,
    pub round_number: Option<u64>,
    pub round_details: Option<bool>,
    pub start_ns: Option<u64>,
    pub end_ns: Option<u64>,
    pub component: Option<String>,
    pub canister_id: Option<String>,
    pub process_id: Option<u32>,
    pub limit: usize,
    pub cursor: Option<u64>,
    pub resolution: Option<usize>,
}

impl Default for Query {
    fn default() -> Self {
        Self {
            subnet_id: None,
            round_id: None,
            round_number: None,
            round_details: None,
            start_ns: None,
            end_ns: None,
            component: None,
            canister_id: None,
            process_id: None,
            limit: 1_000,
            cursor: None,
            resolution: None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Record {
    pub id: String,
    pub component_id: String,
    pub operation: String,
    pub kind: String,
    pub pid: u32,
    pub tid: u64,
    pub thread_incarnation: u64,
    pub process_start_ticks: u64,
    #[serde(default)]
    pub ancestry: Vec<(u32, u64)>,
    pub start_ns: u64,
    pub end_ns: u64,
    pub cpu_ns: u64,
    pub exclusive_cpu_ns: u64,
    pub exclusive_wall_ns: u64,
    pub parent_id: Option<String>,
    pub attributes: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct ProcessSample {
    pub pid: u32,
    pub ppid: u32,
    pub start_ticks: u64,
    pub name: String,
    pub user_ns: u64,
    pub system_ns: u64,
    pub waited_user_ns: u64,
    pub waited_system_ns: u64,
    pub rss_bytes: u64,
    pub pss_bytes: Option<u64>,
    pub read_bytes: Option<u64>,
    pub write_bytes: Option<u64>,
    pub minor_faults: u64,
    pub major_faults: u64,
    pub threads: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct ResourceSample {
    pub time_ns: u64,
    pub user_ns: u64,
    pub system_ns: u64,
    pub rss_bytes: u64,
    pub pss_bytes: Option<u64>,
    pub read_bytes: Option<u64>,
    pub write_bytes: Option<u64>,
    pub minor_faults: u64,
    pub major_faults: u64,
    pub cgroup_memory_bytes: Option<u64>,
    pub cgroup_cpu_ns: Option<u64>,
    pub cgroup_read_bytes: Option<u64>,
    pub cgroup_write_bytes: Option<u64>,
    pub cpu_pressure: Option<String>,
    pub memory_pressure: Option<String>,
    pub io_pressure: Option<String>,
    pub processes: Vec<ProcessSample>,
    pub errors: Vec<String>,
    pub eligible_cpus: f64,
}
