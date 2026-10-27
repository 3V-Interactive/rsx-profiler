# Validation

The fast suite builds only `ic-system-profiler` and exercises the Python and
browser clients with fixtures. It does not build PocketIC, sandboxes or other IC
components. Run from the repository root:

```sh
scripts/refresh-manifest --check
cargo test --locked -p ic-system-profiler
python3 -m unittest discover -s profiler/viewer -p 'test_*.py'
python3 -m unittest discover -s tests -p 'test_*.py'
```

The browser tests use Node's test runner and Playwright. Install their dependencies
outside the source tree:

```sh
npm install --prefix /tmp/ic-profiler-viewer-tests playwright@1.56.1
/tmp/ic-profiler-viewer-tests/node_modules/.bin/playwright install chromium
PLAYWRIGHT_MODULE=/tmp/ic-profiler-viewer-tests/node_modules/playwright \
  node --test profiler/viewer/test_viewer.cjs \
    profiler/viewer/test_workspace.cjs \
    profiler/viewer/test_system_workspace.cjs
```

Set `CHROMIUM_PATH` to use an existing Chromium executable. On a clean CI host,
Playwright's `install --with-deps chromium` installs the browser's system
dependencies as well. The CI workflow pins the same Playwright version and runs
all three browser suites. It also runs the core, Python client and script tests.

The manual **Prepare integration** workflow additionally checks out the IC
submodule and assembles the full instrumented tree. It checks reproducible source
assembly, not native compilation.

For native changes, prepare the complete checkout and run affected IC tests in
the pinned revision's supported environment. `scripts/build` and `scripts/test`
record command and toolchain receipts. Use explicit Cargo test selection after
`--`, or run the affected Bazel targets within `.build/ic`. See
[integration](integration.md) for the full build prerequisites.

Runtime verification should cover the behavior changed: capture start/stop and
exports, transport propagation and loss accounting, disabled/idle paths,
instruction and cycle reconciliation, scheduler-round accounting, or snapshot
boundaries as applicable. Keep workload artifacts immutable. Do not convert a
compile, fixture test or historical capture into a new performance claim.

## Concurrent query mode

Native checks for `--concurrent-queries`:

```sh
scripts/test -- -p pocket-ic-server --test concurrent_queries -- --test-threads=1
scripts/test -- -p pocket-ic-server -p ic-state-machine-tests --lib
```

The integration suite starts separate servers with the flag omitted and enabled.
It checks serialized versus overlapping rounds, unchanged instruction/cycle
charges, discarded query writes, update and direct-memory-commit freshness,
200 queued queries alongside already-admitted replicated execution, signed HTTP
queries, verified canister/subnet certificates, distinct polling results, and
safe instance deletion. New ingress admission can still wait for native query
workers during `inspect_message`, as it does on the IC. Unit checks cover
per-round certification and HTTP admission capacity across context refreshes.

## Initial extraction validation

On 2026-10-27 the assembled tree matched the complete captured IC working state
exactly, including file bytes and executable modes. The native Cargo build
succeeded in the existing IC build environment and produced the same executable
SHA-256 as the qualified optimized Heavy16 build. The independent core, Python
client, browser, integration-script and native suites passed 195 checks in total.
See [the validation receipt](../integration/validation.json) for versions, scope
and remaining boundaries. This does not establish fresh-host provisioning or a
complete Bazel build; historical performance evidence remains tied to its exact
binary and workload.
