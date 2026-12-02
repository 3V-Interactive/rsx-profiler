# IC Profiler

Opt-in system, instruction and memory profiling for the Internet Computer and
PocketIC, with a browser viewer and JSON, CLI, MCP and Rust client interfaces.
The independent `ic-system-profiler` crate can be tested without building IC.

This repository owns the profiler implementation and its integration changes.
It pins pristine IC source as a submodule and assembles an instrumented checkout
under `.build/ic`; the submodule is never the working integration tree.

| Path | Purpose |
| --- | --- |
| `profiler/system/` | Independent Rust recording, accounting, transport, reports and contract tests |
| `profiler/server/`, `profiler/mod.rs` | PocketIC APIs, CLI, catalogs, rendering and memory snapshots |
| `profiler/viewer/` | Browser UI, Python tooling, agent guide and browser/client tests |
| `upstream/ic/` | Pristine IC submodule, pinned to `ee8086a9773725fd1058832a9400297cf0990112` |
| `patches/ic/series` | Ordered contextual patches to existing IC and PocketIC files |
| `overlay/` | Profiler-owned files installed at their IC-relative paths |
| `integration/manifest.json` | Upstream revision and source/patch digest pins |
| `.build/` | Disposable assembled source, build outputs and local receipts |

Clone with the upstream submodule:

```sh
git clone --recurse-submodules https://github.com/3V-Interactive/rsx-profiler.git
cd rsx-profiler
# For an existing clone:
git submodule update --init upstream/ic
```

The quick checks use the Rust toolchain pinned in this repository, Python 3 and
Git. They do not initialize or build the IC submodule:

```sh
scripts/refresh-manifest --check
cargo test --locked -p ic-system-profiler
python3 -m unittest discover -s profiler/viewer -p 'test_*.py'
python3 -m unittest discover -s tests -p 'test_*.py'
```

Browser tests also need Node.js, Playwright and Chromium; see
[validation](docs/validation.md). These checks run on pushes and pull requests.

Prepare and build the complete PocketIC integration on a host configured for
the pinned IC revision:

```sh
scripts/prepare
scripts/build
scripts/test
```

`prepare` checks the clean submodule and pinned inputs, then applies the patch
series and copies owned files into `.build/ic`. Repeated preparation validates
the existing receipt. `--force` recreates only the generated checkout. Build and
test wrappers run Cargo in that checkout and retain receipts under
`.build/receipts/`; they respect `CARGO_TARGET_DIR`. A full IC build has additional
toolchain and host dependencies; the quick checks do not validate it. See the
[integration workflow](docs/integration.md) for build options and patch updates.

After building, use the binary's embedded documentation:

```sh
.build/target/debug/pocket-ic-server explain
.build/target/debug/pocket-ic-server profile explain
```

For concurrent application workloads, start the server explicitly:

```sh
pocket-ic --concurrent-queries --port 8000
```

Without this flag, PocketIC retains upstream's serialized per-instance operation
behavior for tests. With it, queries use the native IC query scheduler and read
certified state while replicated execution continues. Query writes are discarded;
instruction limits and cycle prices are unchanged. Worker limits still apply.
This does not simulate other replicas or consensus-network traffic.

Rust clients connect to that server rather than launching the default server:

```rust
let pic = pocket_ic::PocketIcBuilder::new()
    .with_server_url("http://127.0.0.1:8000/".parse().unwrap())
    .with_application_subnet()
    .build(); // Use build_async().await inside an async runtime.
```

Use the matching updated client. Its nonblocking request polling yields to Tokio
while waiting for busy operations and background results.

The [viewer guide](profiler/viewer/README.md) covers live and offline captures,
snapshots and exports. The [viewer design](profiler/viewer/design/README.md)
shows the Compute and Memory workspaces on captured ledger transfers. The
[agent guide](profiler/viewer/agent_guide.md) describes
the JSON and MCP interfaces. [Measurement provenance](docs/benchmarking.md)
explains how to record source, toolchain, patch and binary identities.
The preserved source-local guides use IC-relative paths and Cargo commands for
the assembled `.build/ic` layout; the commands above apply to this repository.

System capture, detailed instruction tracing, byte masks and snapshots are
separate opt-ins. Physical CPU, memory and I/O observations never determine
replicated instruction charges, cycles or state. Missing coverage and dropped
data remain explicit. Set `IC_SYSTEM_PROFILER_DISABLED=1` before starting the
server to disable whole-system recording for that process and inherited
children; this setting is separate from canister tracing.

The preserved [design and implementation history](docs/profiling-design.md)
contains earlier measurements and machine-local receipt paths. Those results
identify earlier binaries; they are not validation of a newly assembled build.

Original IC Profiler contributions by Neutrinomic contributors are licensed
under the [MIT License](LICENSE). Upstream IC code, patch context, embedded
source excerpts and third-party components retain their respective licenses;
the combined PocketIC server has mixed license terms. See [NOTICE](NOTICE),
the preserved texts in [LICENSES](LICENSES/) and the [licensing guide](docs/licensing.md).
