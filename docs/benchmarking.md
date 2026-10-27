# Measurement provenance

A source commit identifies code, while an executable hash identifies the binary
that actually ran. Record both. The build wrappers retain local receipts under
`.build/receipts/`; preserve a copy beside captures and result tables rather than
depending on a disposable build directory.

For each published run, retain:

- The profiler repository commit, dirty status and any uncommitted source diff.
- The full IC submodule commit and `integration/manifest.json`, including ordered
  patch and owned-source hashes. Include the preparation receipt.
- `rustc -Vv`, Cargo/Bazel versions, linker and target, build profile, flags and
  exact build command. Record container image identity when used.
- SHA-256 and path of the actual PocketIC/replica executable and any separately
  launched sandbox, compiler or adapter executable used by the experiment.
- Workload source and Wasm hashes, input parameters, canister/subnet settings,
  instruction/cycle checks and expected completed work.
- Host hardware, OS/kernel, process/cgroup scope, state/log/export backing,
  warmup/cache policy, runtime limits and measurement clock windows.
- Every profiler feature flag, retention/sampling settings, missing counters,
  dropped records, unresolved joins, drain status and export timing.

Useful identity commands include:

```sh
git rev-parse HEAD
git status --short
git -C upstream/ic rev-parse HEAD
rustc -Vv
cargo -V
sha256sum /absolute/path/to/the/executable-that-ran
```

Use repeated, matched runs when comparing performance. Keep the same workload,
compiler settings, machine and state backing; verify identical deterministic
work and cycle totals. Distinguish an upstream binary, process-hard-off, initialized
idle and active recording. `IC_SYSTEM_PROFILER_DISABLED=1` must be set before
process initialization. A transport failure or empty report does not establish
a valid idle/disabled baseline.

System capture, CPU scopes/sampling, instruction details, source mapping, byte
masks and snapshots are separate choices. Do not silently enable expensive
per-instruction or byte tracing for a physical-resource measurement. Keep
collector, exporter and viewer work visible. Publish variation and the measured
observer cost; do not subtract a universal constant to claim exact unobserved
runtime.

PocketIC exercises real local scheduler, execution, sandbox and state work, with
coverage determined by the paths actually run. Its simulated networking,
consensus and local threshold replies do not establish production multi-node
costs. CPU totals and per-component coverage are different measurements. Missing
data is not zero, logical heap delta is not RSS, and process I/O is not proof of
physical SSD traffic or cache residency.

[`profiling-design.md`](profiling-design.md) preserves the original design and
implementation history byte-for-byte at extraction. Its IC-relative source
links and example Cargo commands refer to the assembled IC layout, and its
machine-local evidence paths may be unavailable elsewhere. Earlier binary hashes,
test totals and measurements remain historical evidence. Rebuild and remeasure
before attributing those results to a new profiler commit or upstream pin.
