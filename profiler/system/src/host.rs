use crate::types::{ProcessSample, ResourceSample, RunConfig};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub(crate) fn monotonic_ns() -> u64 {
    #[cfg(test)]
    crate::tests::note_clock_read();
    #[cfg(unix)]
    {
        let mut value = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: points to an initialized timespec; clock_gettime does not retain it.
        if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut value) } == 0 {
            return (value.tv_sec as u64)
                .saturating_mul(1_000_000_000)
                .saturating_add(value.tv_nsec as u64);
        }
    }
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_nanos()
        .min(u64::MAX as u128) as u64
}

pub(crate) fn thread_cpu_ns() -> u64 {
    #[cfg(test)]
    crate::tests::note_clock_read();
    #[cfg(unix)]
    {
        let mut value = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: valid writable timespec; this clock describes only the current thread.
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut value) } == 0 {
            return (value.tv_sec as u64)
                .saturating_mul(1_000_000_000)
                .saturating_add(value.tv_nsec as u64);
        }
    }
    0
}

pub(crate) fn tid() -> u64 {
    #[cfg(test)]
    crate::tests::note_clock_read();
    #[cfg(target_os = "linux")]
    {
        // SAFETY: gettid has no pointer arguments.
        unsafe { libc::syscall(libc::SYS_gettid) as u64 }
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

fn ticks_per_second() -> u64 {
    static VALUE: OnceLock<u64> = OnceLock::new();
    *VALUE.get_or_init(|| {
        #[cfg(unix)]
        {
            // SAFETY: sysconf is called with a defined name and no pointers.
            let value = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
            if value > 0 {
                return value as u64;
            }
        }
        100
    })
}

fn page_size() -> u64 {
    static VALUE: OnceLock<u64> = OnceLock::new();
    *VALUE.get_or_init(|| {
        #[cfg(unix)]
        {
            // SAFETY: sysconf is called with a defined name and no pointers.
            let value = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
            if value > 0 {
                return value as u64;
            }
        }
        4096
    })
}

pub(crate) fn process_start_ticks(pid: u32) -> u64 {
    process_start_ticks_at(Path::new("/proc"), pid).unwrap_or_default()
}

pub(crate) fn process(pid: u32, memory_detail: bool) -> Option<ProcessSample> {
    let mut result = process_stat(pid)?;
    let io = fs::read_to_string(format!("/proc/{pid}/io"))
        .ok()
        .map(|s| key_values(&s));
    result.read_bytes = io.as_ref().and_then(|m| m.get("read_bytes").copied());
    result.write_bytes = io.as_ref().and_then(|m| m.get("write_bytes").copied());
    if memory_detail {
        result.pss_bytes = fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
            .ok()
            .and_then(|s| key_values(&s).get("Pss").copied())
            .map(|kb| kb.saturating_mul(1024));
    }
    Some(result)
}

pub(crate) fn ancestry(pid: u32) -> Vec<(u32, u64)> {
    let mut current = pid;
    let mut result = Vec::new();
    for _ in 0..32 {
        let Some(p) = process_stat(current) else {
            break;
        };
        if p.ppid == 0 || p.ppid == current {
            break;
        }
        current = p.ppid;
        let Some(parent) = process_stat(current) else {
            break;
        };
        result.push((parent.pid, parent.start_ticks));
    }
    result
}

fn process_stat(pid: u32) -> Option<ProcessSample> {
    process_stat_at(Path::new("/proc"), pid)
}

fn process_start_ticks_at(proc_root: &Path, pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(proc_root.join(pid.to_string()).join("stat")).ok()?;
    let (_, fields) = stat_parts(&stat)?;
    let mut fields = fields.split_whitespace();
    fields.next()?; // state
    fields.next()?.parse::<u64>().ok()?; // preserve full-stat PPID validation
    fields.nth(17)?.parse().ok() // starttime is field 19 after the command
}

fn process_stat_at(proc_root: &Path, pid: u32) -> Option<ProcessSample> {
    let stat = fs::read_to_string(proc_root.join(pid.to_string()).join("stat")).ok()?;
    let (name, fields) = parse_stat(&stat)?;
    let number = |index: usize| fields.get(index)?.parse::<u64>().ok();
    let ns = |index| number(index).unwrap_or(0).saturating_mul(1_000_000_000) / ticks_per_second();
    Some(ProcessSample {
        pid,
        ppid: number(1)? as u32,
        start_ticks: number(19)?,
        name: name.to_owned(),
        user_ns: ns(11),
        system_ns: ns(12),
        waited_user_ns: ns(13),
        waited_system_ns: ns(14),
        rss_bytes: number(21).unwrap_or(0).saturating_mul(page_size()),
        pss_bytes: None,
        read_bytes: None,
        write_bytes: None,
        minor_faults: number(7)
            .unwrap_or(0)
            .saturating_add(number(8).unwrap_or(0)),
        major_faults: number(9)
            .unwrap_or(0)
            .saturating_add(number(10).unwrap_or(0)),
        threads: number(17).unwrap_or(0),
    })
}

fn stat_parts(stat: &str) -> Option<(&str, &str)> {
    let begin = stat.find('(')?;
    let end = stat.rfind(')')?;
    Some((stat.get(begin + 1..end)?, stat.get(end + 1..)?))
}

fn parse_stat(stat: &str) -> Option<(&str, [&str; 22])> {
    let (name, fields) = stat_parts(stat)?;
    let mut fields = fields.split_whitespace();
    // Only the first 22 fields are used. Keep them borrowed and on the stack;
    // samples and identity checks need neither the rest nor a temporary Vec.
    Some((name, std::array::from_fn(|_| fields.next().unwrap_or(""))))
}

pub(crate) fn key_values(text: &str) -> BTreeMap<String, u64> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let key = fields.next()?.trim_end_matches(':');
            Some((key.to_string(), fields.next()?.parse().ok()?))
        })
        .collect()
}

fn cgroup_dir(config: &RunConfig) -> Option<PathBuf> {
    let path = fs::canonicalize(config.cgroup_path.as_ref()?).ok()?;
    if !path.starts_with("/sys/fs/cgroup") {
        return None;
    }
    Some(path)
}

fn read_u64(path: impl AsRef<Path>) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn sum_optional(values: impl Iterator<Item = Option<u64>>) -> Option<u64> {
    let mut total = 0_u64;
    let mut any = false;
    for value in values {
        any = true;
        total = total.saturating_add(value?);
    }
    any.then_some(total)
}

pub(crate) fn descendant(pid: u32, root: u32) -> bool {
    let mut current = pid;
    for _ in 0..128 {
        if current == root {
            return true;
        }
        let Some(p) = process_stat(current) else {
            return false;
        };
        if p.ppid == current || p.ppid == 0 {
            return false;
        }
        current = p.ppid;
    }
    false
}

fn process_children(proc_root: &Path, pid: u32, errors: &mut BTreeSet<String>) -> Vec<u32> {
    // A Linux task's children file only lists children forked by that task.
    // Inspect every thread, including nonleaders that spawn sandboxes/adapters.
    // Never enumerate the top-level /proc directory to discover unrelated PIDs.
    let tasks = proc_root.join(pid.to_string()).join("task");
    let entries = match fs::read_dir(&tasks) {
        Ok(entries) => entries,
        Err(_) => {
            errors.insert(format!("descendant_discovery_unavailable:{pid}"));
            return Vec::new();
        }
    };
    let mut children = BTreeSet::new();
    let mut saw_task = false;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                errors.insert(format!("descendant_discovery_incomplete:{pid}"));
                continue;
            }
        };
        if entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
            .is_none()
        {
            continue;
        }
        saw_task = true;
        match fs::read_to_string(entry.path().join("children")) {
            Ok(value) => {
                for child in value.split_whitespace() {
                    if let Ok(child) = child.parse::<u32>() {
                        children.insert(child);
                    } else {
                        errors.insert(format!("descendant_discovery_incomplete:{pid}"));
                    }
                }
            }
            Err(_) => {
                // A thread can disappear during the scan; even that race can
                // hide children reparented to a previously inspected thread.
                errors.insert(format!("descendant_discovery_incomplete:{pid}"));
            }
        }
    }
    if !saw_task {
        errors.insert(format!("descendant_discovery_unavailable:{pid}"));
    }
    children.into_iter().collect()
}

fn owned_processes_at(
    proc_root: &Path,
    config: &RunConfig,
) -> (BTreeMap<u32, ProcessSample>, BTreeSet<String>) {
    let mut roots = BTreeSet::from([config.root_pid.unwrap_or_else(std::process::id)]);
    roots.extend(config.extra_pids.iter().copied());
    let mut queue: VecDeque<_> = roots.iter().map(|pid| (*pid, None)).collect();
    let mut processes = BTreeMap::new();
    let mut errors = BTreeSet::new();
    while let Some((pid, parent)) = queue.pop_front() {
        if processes.contains_key(&pid) {
            continue;
        }
        let Some(p) = process_stat_at(proc_root, pid) else {
            if roots.contains(&pid) {
                errors.insert(format!("configured_process_unavailable:{pid}"));
            } else {
                errors.insert("proc_tree_snapshot_skew".into());
            }
            continue;
        };
        if config
            .pinned_processes
            .get(&pid)
            .is_some_and(|start| p.start_ticks != *start)
        {
            errors.insert("configured_root_missing_or_pid_reused".into());
            continue;
        }
        if let Some((parent_pid, parent_start)) = parent {
            if p.ppid != parent_pid
                || process_start_ticks_at(proc_root, parent_pid) != Some(parent_start)
            {
                errors.insert("proc_tree_snapshot_skew".into());
                continue;
            }
        }
        let children = if config.include_descendants {
            process_children(proc_root, pid, &mut errors)
        } else {
            Vec::new()
        };
        if process_start_ticks_at(proc_root, pid) != Some(p.start_ticks) {
            errors.insert("proc_tree_snapshot_skew".into());
            continue;
        }
        let identity = (pid, p.start_ticks);
        processes.insert(pid, p);
        queue.extend(children.into_iter().map(|child| (child, Some(identity))));
    }
    // Process discovery remains sampled. A child that starts and is reaped
    // between samples contributes through the parent's waited counters when
    // available; cgroup accounting is preferred for a complete run envelope.
    // If task/children is unavailable, retain known owned roots and explicitly
    // report incomplete coverage instead of falling back to a whole-host scan.
    (processes, errors)
}

fn refresh_process_cpu(previous: &mut ProcessSample, current: Option<ProcessSample>) -> bool {
    let Some(current) = current else {
        return false;
    };
    if current.pid != previous.pid
        || current.start_ticks != previous.start_ticks
        || current.waited_user_ns != previous.waited_user_ns
        || current.waited_system_ns != previous.waited_system_ns
        || current.user_ns < previous.user_ns
        || current.system_ns < previous.system_ns
    {
        return false;
    }
    // Preserve the selected ownership/memory snapshot and waited-child totals.
    // Refresh only this same process's CPU at the end of expensive mapping
    // scans. Accepting changed waited counters could count a reaped child twice.
    previous.user_ns = current.user_ns;
    previous.system_ns = current.system_ns;
    true
}

pub(crate) fn sample(config: &RunConfig, time_ns: u64, memory_detail: bool) -> ResourceSample {
    let root = config.root_pid.unwrap_or_else(std::process::id);
    let (mut processes, discovery_errors) = owned_processes_at(Path::new("/proc"), config);
    // Only inspect I/O and mappings after ownership selection; never scan
    // sensitive/expensive per-process I/O for every unrelated host process.
    for p in processes.values_mut() {
        let io = fs::read_to_string(format!("/proc/{}/io", p.pid))
            .ok()
            .map(|s| key_values(&s));
        p.read_bytes = io.as_ref().and_then(|m| m.get("read_bytes").copied());
        p.write_bytes = io.as_ref().and_then(|m| m.get("write_bytes").copied());
        if memory_detail {
            p.pss_bytes = fs::read_to_string(format!("/proc/{}/smaps_rollup", p.pid))
                .ok()
                .and_then(|s| key_values(&s).get("Pss").copied())
                .map(|n| n.saturating_mul(1024));
        }
    }
    let mut result = ResourceSample {
        time_ns,
        rss_bytes: processes
            .values()
            .map(|p| p.rss_bytes)
            .fold(0, u64::saturating_add),
        pss_bytes: sum_optional(processes.values().map(|p| p.pss_bytes)),
        // /proc io already includes waited descendants. Sum only the current
        // live tree, never add retained exited-child counters a second time.
        read_bytes: sum_optional(processes.values().map(|p| p.read_bytes)),
        write_bytes: sum_optional(processes.values().map(|p| p.write_bytes)),
        minor_faults: processes
            .values()
            .map(|p| p.minor_faults)
            .fold(0, u64::saturating_add),
        major_faults: processes
            .values()
            .map(|p| p.major_faults)
            .fold(0, u64::saturating_add),
        eligible_cpus: eligible_cpus(root, cgroup_dir(config).as_deref()),
        processes: processes.into_values().collect(),
        errors: discovery_errors.into_iter().collect(),
        ..Default::default()
    };
    if result.processes.is_empty() {
        result.errors.push("target_process_unavailable".into());
    }
    if config
        .pinned_processes
        .iter()
        .any(|(pid, start)| process_start_ticks(*pid) != *start)
    {
        result
            .errors
            .push("configured_root_missing_or_pid_reused".into());
    }
    // A reap during a nontransactional proc tree snapshot can move CPU counters.
    // Reuse these final identity checks to move CPU observations past PSS work;
    // the caller timestamps the completed scan. No second stat pass is needed.
    let mut skew = false;
    for p in &mut result.processes {
        let current = process_stat(p.pid);
        skew |= !refresh_process_cpu(p, current);
    }
    if skew {
        result.errors.push("proc_tree_snapshot_skew".into());
    }
    result.user_ns = result
        .processes
        .iter()
        .map(|p| p.user_ns.saturating_add(p.waited_user_ns))
        .fold(0, u64::saturating_add);
    result.system_ns = result
        .processes
        .iter()
        .map(|p| p.system_ns.saturating_add(p.waited_system_ns))
        .fold(0, u64::saturating_add);
    if result.read_bytes.is_none() {
        result.errors.push("process_io_unavailable".into());
    }
    if let Some(path) = cgroup_dir(config) {
        let cpu = fs::read_to_string(path.join("cpu.stat"))
            .ok()
            .map(|s| key_values(&s));
        result.cgroup_cpu_ns = cpu
            .and_then(|m| m.get("usage_usec").copied())
            .map(|v| v.saturating_mul(1000));
        result.cgroup_memory_bytes = read_u64(path.join("memory.current"));
        if let Ok(io) = fs::read_to_string(path.join("io.stat")) {
            let mut read = 0_u64;
            let mut write = 0_u64;
            for line in io.lines() {
                for field in line.split_whitespace().skip(1) {
                    if let Some((key, value)) = field.split_once('=') {
                        let value = value.parse::<u64>().unwrap_or(0);
                        match key {
                            "rbytes" => read = read.saturating_add(value),
                            "wbytes" => write = write.saturating_add(value),
                            _ => {}
                        }
                    }
                }
            }
            result.cgroup_read_bytes = Some(read);
            result.cgroup_write_bytes = Some(write);
        }
        result.cpu_pressure = fs::read_to_string(path.join("cpu.pressure")).ok();
        result.memory_pressure = fs::read_to_string(path.join("memory.pressure")).ok();
        result.io_pressure = fs::read_to_string(path.join("io.pressure")).ok();
    } else if config.cgroup_path.is_some() {
        result
            .errors
            .push("cgroup_path_unavailable_or_outside_cgroup_mount".into());
    }
    result
}

pub(crate) fn eligible_cpus(pid: u32, cgroup: Option<&Path>) -> f64 {
    #[cfg(target_os = "linux")]
    let mut capacity = {
        // SAFETY: cpu_set_t is a C plain-data bitset, zero initialization is valid.
        let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        // SAFETY: correct output size and writable pointer.
        if unsafe { libc::sched_getaffinity(pid as i32, std::mem::size_of_val(&set), &mut set) }
            == 0
        {
            // SAFETY: CPU_COUNT reads the initialized bitset.
            unsafe { libc::CPU_COUNT(&set) as f64 }
        } else {
            std::thread::available_parallelism()
                .map(|n| n.get() as f64)
                .unwrap_or(1.0)
        }
    };
    #[cfg(not(target_os = "linux"))]
    let mut capacity = std::thread::available_parallelism()
        .map(|n| n.get() as f64)
        .unwrap_or(1.0);
    let mut path = cgroup.map(Path::to_path_buf);
    while let Some(current) = path {
        if let Ok(value) = fs::read_to_string(current.join("cpu.max")) {
            let fields: Vec<_> = value.split_whitespace().collect();
            if let (Some(quota), Some(period)) = (
                fields.first().and_then(|s| s.parse::<f64>().ok()),
                fields.get(1).and_then(|s| s.parse::<f64>().ok()),
            ) {
                if period > 0.0 {
                    capacity = capacity.min(quota / period);
                }
            }
        }
        if current == Path::new("/sys/fs/cgroup") {
            break;
        }
        path = current
            .parent()
            .filter(|p| p.starts_with("/sys/fs/cgroup"))
            .map(Path::to_path_buf);
    }
    capacity.max(0.001)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeProc(PathBuf);

    impl FakeProc {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "ic-system-profiler-owned-{}-{}-{}",
                std::process::id(),
                monotonic_ns(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn add(&self, pid: u32, ppid: u32, start: u64, tasks: &[(u32, &[u32])]) {
            let path = self.0.join(pid.to_string());
            fs::create_dir_all(&path).unwrap();
            let mut fields = vec!["0".to_string(); 22];
            fields[0] = "S".into();
            fields[1] = ppid.to_string();
            fields[17] = tasks.len().to_string();
            fields[19] = start.to_string();
            fields[21] = "1".into();
            fs::write(
                path.join("stat"),
                format!("{pid} (owned worker) {}", fields.join(" ")),
            )
            .unwrap();
            for (tid, children) in tasks {
                let task = path.join("task").join(tid.to_string());
                fs::create_dir_all(&task).unwrap();
                fs::write(
                    task.join("children"),
                    children
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(" "),
                )
                .unwrap();
            }
        }
    }

    impl Drop for FakeProc {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fake_config() -> RunConfig {
        RunConfig {
            root_pid: Some(10),
            pinned_processes: BTreeMap::from([(10, 100)]),
            ..Default::default()
        }
    }

    #[test]
    fn owned_discovery_follows_nonleader_children_without_scanning_global_proc() {
        let proc = FakeProc::new();
        proc.add(10, 1, 100, &[(10, &[]), (11, &[20])]);
        proc.add(20, 10, 200, &[(20, &[30])]);
        proc.add(30, 20, 300, &[(30, &[])]);
        // A whole-/proc ownership scan would adopt this entry by PPID. The
        // owned traversal must never inspect/adopt an unlisted process.
        proc.add(999, 10, 999, &[(999, &[])]);
        let (owned, errors) = owned_processes_at(&proc.0, &fake_config());
        assert_eq!(owned.keys().copied().collect::<Vec<_>>(), [10, 20, 30]);
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn discovered_child_with_different_parent_is_not_adopted() {
        let proc = FakeProc::new();
        proc.add(10, 1, 100, &[(10, &[20])]);
        proc.add(20, 99, 200, &[(20, &[])]);
        let (owned, errors) = owned_processes_at(&proc.0, &fake_config());
        assert_eq!(owned.keys().copied().collect::<Vec<_>>(), [10]);
        assert!(errors.contains("proc_tree_snapshot_skew"));
    }

    #[test]
    fn reused_root_and_extra_pid_do_not_adopt_new_processes() {
        let proc = FakeProc::new();
        proc.add(10, 1, 101, &[(10, &[30])]);
        proc.add(20, 1, 201, &[(20, &[])]);
        proc.add(30, 10, 300, &[(30, &[])]);
        let config = RunConfig {
            extra_pids: vec![20],
            pinned_processes: BTreeMap::from([(10, 100), (20, 200)]),
            ..fake_config()
        };
        let (owned, errors) = owned_processes_at(&proc.0, &config);
        assert!(owned.is_empty());
        assert!(errors.contains("configured_root_missing_or_pid_reused"));
    }

    #[test]
    fn identity_reader_preserves_stat_validation_and_starttime() {
        let proc = FakeProc::new();
        proc.add(10, 1, 100, &[(10, &[])]);
        let full = process_stat_at(&proc.0, 10).unwrap();
        assert_eq!(process_start_ticks_at(&proc.0, 10), Some(full.start_ticks));
        let mut fields = ["0"; 22];
        fields[0] = "S";
        fields[1] = "invalid-parent";
        fields[19] = "100";
        fs::write(
            proc.0.join("10/stat"),
            format!("10 (worker (one)) {}", fields.join(" ")),
        )
        .unwrap();
        assert!(process_stat_at(&proc.0, 10).is_none());
        assert!(process_start_ticks_at(&proc.0, 10).is_none());
        fs::write(proc.0.join("10/stat"), "10 (worker (one)) S 1").unwrap();
        assert!(process_stat_at(&proc.0, 10).is_none());
        assert!(process_start_ticks_at(&proc.0, 10).is_none());
    }

    #[test]
    fn unavailable_children_interface_retains_root_and_reports_missing_coverage() {
        let proc = FakeProc::new();
        proc.add(10, 1, 100, &[(10, &[])]);
        fs::remove_dir_all(proc.0.join("10/task")).unwrap();
        let (owned, errors) = owned_processes_at(&proc.0, &fake_config());
        assert_eq!(owned.keys().copied().collect::<Vec<_>>(), [10]);
        assert!(errors.contains("descendant_discovery_unavailable:10"));
        fs::create_dir(proc.0.join("10/task")).unwrap();
        let (owned, errors) = owned_processes_at(&proc.0, &fake_config());
        assert_eq!(owned.keys().copied().collect::<Vec<_>>(), [10]);
        assert!(errors.contains("descendant_discovery_unavailable:10"));
    }

    #[test]
    fn root_only_capture_does_not_require_children_interface() {
        let proc = FakeProc::new();
        proc.add(10, 1, 100, &[]);
        let config = RunConfig {
            include_descendants: false,
            ..fake_config()
        };
        let (owned, errors) = owned_processes_at(&proc.0, &config);
        assert_eq!(owned.keys().copied().collect::<Vec<_>>(), [10]);
        assert!(errors.is_empty());
    }

    #[test]
    fn final_cpu_refresh_uses_post_mapping_cpu_without_changing_memory_snapshot() {
        let mut first = ProcessSample {
            pid: 10,
            start_ticks: 100,
            user_ns: 20,
            system_ns: 30,
            waited_user_ns: 5,
            waited_system_ns: 6,
            rss_bytes: 123,
            pss_bytes: Some(80),
            ..Default::default()
        };
        let mut last = first.clone();
        last.user_ns = 40;
        last.system_ns = 50;
        last.rss_bytes = 456;
        last.pss_bytes = None;
        assert!(refresh_process_cpu(&mut first, Some(last)));
        assert_eq!((first.user_ns, first.system_ns), (40, 50));
        assert_eq!((first.waited_user_ns, first.waited_system_ns), (5, 6));
        assert_eq!((first.rss_bytes, first.pss_bytes), (123, Some(80)));
    }

    #[test]
    fn final_cpu_refresh_rejects_reap_reuse_reset_and_missing_process() {
        let first = ProcessSample {
            pid: 10,
            start_ticks: 100,
            user_ns: 20,
            system_ns: 30,
            waited_user_ns: 5,
            waited_system_ns: 6,
            ..Default::default()
        };
        let mut reaped = first.clone();
        reaped.waited_user_ns += 1;
        let mut reused = first.clone();
        reused.start_ticks += 1;
        let mut reset = first.clone();
        reset.user_ns -= 1;
        for current in [Some(reaped), Some(reused), Some(reset), None] {
            let mut previous = first.clone();
            assert!(!refresh_process_cpu(&mut previous, current));
            assert_eq!((previous.user_ns, previous.system_ns), (20, 30));
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn live_child_spawned_by_nonleader_thread_is_discovered() {
        let (created_tx, created_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            let mut child = std::process::Command::new("sleep")
                .arg("30")
                .spawn()
                .unwrap();
            created_tx.send(child.id()).unwrap();
            let _ = release_rx.recv();
            let _ = child.kill();
            let _ = child.wait();
        });
        let child = created_rx.recv().unwrap();
        let root = std::process::id();
        let config = RunConfig {
            root_pid: Some(root),
            pinned_processes: BTreeMap::from([(root, process_start_ticks(root))]),
            ..Default::default()
        };
        let (owned, errors) = owned_processes_at(Path::new("/proc"), &config);
        let found = owned.contains_key(&child);
        drop(release_tx);
        worker.join().unwrap();
        assert!(found, "nonleader child {child} missing: {errors:?}");
    }

    #[test]
    fn stat_parser_handles_parentheses_and_spaces() {
        let (name, values) = parse_stat("123 (worker (one)) S 2 3 4 5").unwrap();
        assert_eq!(name, "worker (one)");
        assert_eq!(values[1], "2");
    }

    #[test]
    fn proc_counters_and_identity_are_available() {
        #[cfg(target_os = "linux")]
        {
            let p = process(std::process::id(), true).unwrap();
            assert!(p.start_ticks > 0);
            assert!(p.rss_bytes > 0);
            assert!(p.pss_bytes.is_some());
            assert!(descendant(std::process::id(), std::process::id()));
        }
    }
}
