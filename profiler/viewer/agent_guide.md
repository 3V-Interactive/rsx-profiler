# PocketIC memory access viewer

The browser organizes analysis in System, Memory, Compute and Executions tabs while
preserving the selected execution. Memory includes heap/stable page coverage and
explicit before/after byte snapshots, with separate Data/Reads/Writes views.
Compute visualizes retained prepaid basic-block charges in a weighted mosaic;
API and page fees remain separate ledger components. The right inspector keeps
brief selections in Summary and full metadata in Details. The JSON/MCP image
exports retain their existing exact geometry and palettes.

This server shows which Wasm pages of the heap (Wasm memory) every message execution of a
canister read and wrote, as recorded by PocketIC memory access tracing. A web app is served at
{base}/ and the data is available as JSON (below) and through MCP at {base}/mcp.

## Whole-system runs

Use System for actual host/process-tree CPU, measured resident memory, storage
accounting, instrumented component CPU scopes, logical scheduling limits and
observed local/XNet call flows. Physical observations do not determine IC billing.
The small summary loads without a raw instruction/module dictionary download.

```http
POST {base}/api/profiling/runs
Content-Type: application/json

{"name":"multi-canister run","sample_interval_ms":100,"max_events":100000,"max_samples":10000,"metrics_level":"standard","memory_detail_interval_ms":1000}
```

The response includes `run_id`, actual `scope`, `coverage`, `quality`, and host
monotonic `window`. Optional `instance_id` selects logical evidence; physical
totals still cover the observed process tree on a shared server. No canister
instruction/byte profiling is implicitly enabled. Run ordinary operations, then:

```http
POST {base}/api/profiling/runs/RUN_ID/stop
Content-Type: application/json

{"drain_ms":100,"reason":"workload complete"}
```

`drain_ms` is a bounded observation interval (maximum30000), not proof of durable
writeback or completed maintenance. No-drain captures retain initial+stop metrics;
a positive drain adds foreground-end. `metrics_level` is `standard` (default:
raw scalar values/labels/units and histogram count/sum), `full` (also bounded raw
buckets/quantiles), or `none` (no registry gathering; coverage says disabled).
Standard bucket arrays are null with `buckets_collected=false`; quantiles cannot
be inferred from means. `memory_detail_interval_ms` defaults to1000 and includes
boundary PSS readings; zero disables PSS scans entirely, including boundaries.
CPU, RSS and available I/O counters remain enabled. Retained run APIs:

| Path under `{base}/api/profiling` | Purpose |
| --- | --- |
| `GET /runs` | Retained lightweight run envelopes |
| `GET /runs/RUN_ID/summary` | Small actual-resource summary and missingness |
| `GET /runs/RUN_ID/components` | Exclusive measured component CPU and separate inclusive/wall scopes |
| `GET /runs/RUN_ID/resources` | Bounded CPU/memory/storage samples and sources |
| `GET /runs/RUN_ID/events` | Exact retained event evidence |
| `GET /runs/RUN_ID/flows` | Observed call links, execution attempts and transport-stage events |
| `GET /runs/RUN_ID/rounds` | Dedicated scheduler round/worker budgets, captured limits, pass/slice detail and independent missingness |
| `GET /runs/RUN_ID/limits` | Actual observed logical budget/stopping events |
| `GET /runs/RUN_ID/pricing` | Distinct guest instructions, round budgets and available cycle-ledger evidence |
| `GET /runs/RUN_ID/metrics` | Bounded existing IC counter/gauge/wall-histogram snapshots at capture boundaries |
| `GET /explain` | Component dictionary, units, sources and capability semantics |
| `GET /compare?a=RUN_A&b=RUN_B` | Independent-run comparison with scope/configuration provenance |
| `GET /runs/RUN_ID/export` | Compressed self-contained `.icprofile` bundle |
| `POST /import` | Import a compressed/plain bundle without executing its workload |
| `DELETE /runs/RUN_ID` | Release a stopped run and its immutable query snapshots |

Queries accept `start_ns`, `end_ns` (offsets from capture start), `component`,
`canister_id`, `process_id`, `limit` (1–10000), `cursor` and `resolution` (2–10000).
Every query result has an immutable `query_id`; counters/timestamps use exact
decimal strings. Follow pagination and loss/coverage fields rather than assuming
the first page is a complete trace. Unsupported metrics are null, never zero.

The `metrics` view is a separate source: existing Prometheus scalar values and
histogram sums originate as f64, retained as text with explicit precision metadata.
It cannot restore precision already lost by the source. Histogram counts/bucket
counts preserve u64 strings. Each row retains name, help, labels, type, unit or
unknown-unit status, registry generation, snapshot phase and ID. Match those
identities and check resets before differencing boundaries. Durations are not
automatically CPU; the scheduler utilization gauge is instruction-budget use.

For images, use `/runs/RUN_ID/render.png`, `/render.svg` or `/render.json` with
`view=components|events|resources|flows|pricing|limits` and the displayed
`query_id`. PNG is viewable by vision agents; JSON supplies units, legend,
coverage and element-to-event/component mapping. A retained query is rendered
exactly; an expired query returns an error instead of silently using fresh data.
`render_start_ns`/`render_end_ns` crop its visible range without changing totals.
Changing the actual query filters produces a new query identity. SVG embeds the
same evidence metadata. Width/height are bounded; resource images accept a
`metric` such as `rss_bytes`, `cpu_time_ns`, `read_bytes` or `write_bytes`.

MCP tools mirror these operations: `profile_start`, `profile_stop`, `profile_list`,
`profile_status`, `profile_summary`, `profile_components`, `profile_resources`,
`profile_flows`, `profile_limits`, `profile_pricing`, `profile_trace_slice`,
`profile_metrics`,
`profile_evidence`, `profile_compare`, `profile_explain`, `profile_render`,
`profile_export`, and `profile_delete`. `profile_render` returns a PNG image and
its JSON evidence sidecar directly. All canister tools remain available.

Start agent analysis with summary and coverage, then query the largest exclusive
components or slowest observed call chain, obtain exact evidence, and compare a
controlled alternative. Wall waiting is not CPU; summed RSS is not unique RAM;
storage accounting is not application bytes or guaranteed completed device I/O.
Socket/wire ownership, kernel cache hits and optional perf sampling can be
unavailable. PocketIC's real execution/stream processing is distinct from its
emulated consensus/transport/certification paths. Missing paths remain explicit.

## Standalone computation catalog

To retrieve this binary's complete compiled explanation without carrying separate Markdown,
run `pocket-ic explain` (also `pocket-ic-server explain`). It emits self-contained JSON with
charge rules, conditions, formulas, optimization tips, runtime source excerpts and hashes,
default costs and limits, the accounting model, and limitations. It exits without initializing
a runtime, listener, port file, routing table or instance.

`pocket-ic explain --rule ic.memory.heap.access.v1` selects one exact rule ID while preserving
the catalog envelope. Unknown IDs write an error to stderr and exit nonzero without JSON.
`--compact` emits one JSON line. Server flags are not accepted with `explain`.
`catalog_sha256` covers compact JSON with that field excluded. A rule-filtered response
recomputes this digest and retains the complete catalog's digest as `full_catalog_sha256`.

The running server serves this catalog at `GET /computation_catalog` on its own URL; this
viewer serves it at `{base}/api/computation-catalog` and through MCP `get_computation_catalog`.
No instance is required. These defaults describe the binary, not an instance's live settings
or measured charges. For a selected run, inspect its captured `runtime_configurations`, actual
event parameters and totals. Runtime source excerpts do not supply the guest's debug artifacts.

## What is recorded

For application-concurrency measurements, launch `pocket-ic --concurrent-queries`
and connect clients to that server. The default retains upstream's serialized
per-instance operation behavior for tests. The flag allows native IC query
scheduling and latest-certified-state reads alongside replicated execution;
configured query worker limits still apply and query writes are discarded.
Instruction limits and cycle prices are unchanged. Other replicas and
consensus-network traffic are not simulated. Record the startup mode with the
measurement: serialized and concurrent workloads are different experiments.

From Rust, start the server externally, then use
`PocketIcBuilder::new().with_server_url(server_url).with_application_subnet().build()`
or `build_async().await`. There is no implicit concurrency opt-in when the client
launches a server. Use the updated nonblocking client so busy/result polling
yields to Tokio instead of blocking a runtime thread.

For disk-heavy benchmarks, launch the matching server with `pocket-ic --ram` or
`POCKET_IC_RAM=1` in the benchmark environment. On Linux this moves temporary state,
checkpoints and compiled-code caches to validated executable tmpfs (default
`/dev/shm`; override with `--ram-dir` or `POCKET_IC_RAM_DIR`). Rust clients can use
`PocketIcBuilder::new().with_ram_storage()`. The memory tracker, page taxes,
instruction limits and cycle prices retain their usual behavior. `GET /storage`
reports the server's mode. Saved seed states can be imported read-only from disk;
writable state directories must be on tmpfs. Caller-chosen exports and logs keep
their chosen destinations. Check host RAM capacity; tmpfs can use swap when enabled.

- A **page** is a 64 KiB Wasm page: page `p` holds the heap bytes `[p * 65536, (p + 1) * 65536)`.
- An **execution** is one run of canister code: an update or query call, a response callback
  (`reply callback`, `reject callback`, `cleanup`), a timer (`global timer`), a heartbeat,
  `inspect message`, or a step of installing or upgrading the canister (`init`, `start`,
  `pre upgrade`, ...). Executions are only recorded while tracing is on for their canister.
- `accessed_pages`: the pages the execution read or wrote. `dirty_pages`: the pages it wrote
  (always a subset of `accessed_pages`). Both are sorted lists of ranges `[start, end)` of page
  indices. A page that was written may or may not also have been read.
- `instructions` is the runtime's final reported IC instruction charge total, not a literal operator
  count or CPU time. `page_access_instructions` records raw heap access/dirty debits from actual
  fee callbacks. They contribute to the total in successful executions without terminal budget
  clamping; instruction-limit failures can report a lower final total than the raw fees. The
  profile ledger retains raw debits and any identified terminal adjustment.
  Subtracting the raw heap fee does not yield pure compute: stable-memory, system API, and other charges
  remain. The 64 KiB pages here differ from the tracker's 4 KiB operating-system granules.
- Dirty pages are not tracked for executions whose changes are discarded, e.g., (non-replicated)
  queries: `dirty_pages_tracked` is `false` and `dirty_pages` is empty for them.
- `sequence_number` orders the executions of all canisters of a PocketIC instance.
- `time_nanos` is IC time. The viewer uses equal timestamps to group executions by apparent round;
  this is a grouping aid, not intra-message timing or an explicit execution/attempt identity.
  Non-replicated queries and `inspect message` do not belong to a replicated block.
- `call_context_id` is runtime-local and can be restored or reused. Attempt-aware traces retain
  the recorded function name and rely on explicit logical context; they never infer a caller
  prefix from the latest record with the same call-context ID. Legacy traces keep a labeled
  call-context grouping heuristic for navigation, not authoritative causal evidence.
- `wasm_memory_size` is the size of the heap in pages after the execution.
- `module_hash` and `module_hash_kind` identify the installed module bytes. Check the kind before
  matching external source artifacts: only an exact uncompressed installed-module hash is suitable.
  Upgrades can change the module hash within one canister's trace.
- `outcome` is `reply`, `reject`, `no_response`, `error`, or `aborted` (e.g. a trap; see `message`).
- Traces are kept in the RAM of the PocketIC server, also after their instance is deleted. Export
  them before a server restart.
- Raw trace format version 2 writes 64-bit counters, timestamps, and page indices as decimal
  strings. The Rust API still uses `u64` and accepts legacy numeric JSON. Use integer-aware
  parsing and arithmetic; JavaScript `Number` cannot represent all these values exactly.
- The recorder has a conservative 64 MiB retained-memory budget per PocketIC instance, shared
  across canisters. At the limit it stops tracing without evicting earlier records. Check outer
  `truncated`, `dropped_executions`, and each execution's `detail_truncated`: omitted page ranges
  must not be interpreted as zero accesses. `recorded_bytes` is an estimate of retained host
  memory, not a canister memory charge.
- `dropped_instructions` is the authoritative instruction sum of omitted completed records,
  encoded as a decimal-string `u128`. It is canister-wide and cannot be attributed to filters
  without the missing records. For a complete unfiltered trace, add it to retained execution
  instruction totals; it is separate from filtered or retained-only totals.
- `server_generation` identifies the server process and `server_binary_hash` identifies its
  executable when available. Instance IDs may repeat after restart. `trace_generation` changes
  on clear or when a completed execution cannot be retained; use it to detect a changed snapshot.
`dropped_instructions_incomplete: true` means this omitted-attempt sum is only a known subtotal:
an instruction counter was unavailable or the aggregate saturated. Do not claim full reconciliation.
Retained attempts independently report counter availability in `attempt.instructions_available`.

## Instruction charge profiles

Memory tracing can run without instruction profiling. To select up to the next 20 executions for
additional instruction profiling, send the following to the **PocketIC server URL**, which is
separate from this viewer's URL:

```text
POST /instances/<instance_id>/update/start_instruction_profiling
{"canister_id":"<base64 of canister id bytes>","max_executions":20}
```

The omitted-window default is 20; accepted windows are 1–10000. The Rust API is
`pic.start_instruction_profiling(canister_id, 20)`. Profiling starts memory tracing, and memory
tracing continues after the selected window is exhausted. Stopping memory tracing stops both.
Profiles are optional `instruction_profile` fields on executions returned by the existing API.

- `blocks` contains aggregated IC prepaid charges, hit counts, original installed-module
  `function_index`, `body_offset`, `end_body_offset`, and `operator_ordinal`. Body offsets start
  at `FunctionBody.range().start`, including local declarations. They are not DWARF addresses.
  `entry_weight` is included in `weight`; do not add it twice. A hit does not prove that all
  prepaid operators executed before a trap.
- The outer trace's `modules` dictionary is interned once per exact module hash. It contains
  `module_sha256`, the Code payload's module-file `code_section_offset` (including the function-count
  LEB), function body boundaries,
  original operator origins/weights, and block membership as `origin_ids`. Synthetic observers
  are excluded. `instrumentation_version`, `configuration_sha256`, and
  `instrumentation_source_sha256` identify the instrumentation format, serialized configuration,
  and implementation file respectively; the source hash does not identify the whole build.
  `server_binary_hash` identifies the server executable when available. A standalone profile
  can also carry optional `module` metadata. For an operator,
  installed-file offset = function `body_start` + `body_offset`; installed Code-relative offset
  subtracts `code_section_offset`. External SDK origin translation is still required before
  matching raw-build DWARF; these offsets alone are not Rust source locations.
- `dynamic_charges` aggregates dynamic debits by available origin and category. A missing origin
  stays unmapped. `api_calls` reports API counts and base/byte/direct fees; `stacks`/`stack_charges` separately preserve bounded physical call paths.
- `ledger` records static, dynamic, API, stable-API, heap-page, stable-page, and other known
  debits, their `raw_instructions` sum, and the runtime's `reported_instructions`. Check
  `reconciled`, the signed `adjustment` and its reason, and `unexplained_instructions`. An
  unexplained difference is a collection/reconciliation failure, never a compute bucket.
- `budget_events` records actual budget-handler events with signed `before`/`after` counters
  and a `cause`. `after` is unavailable on an error. These counters use decimal strings; an event
  alone does not establish an identified ledger adjustment.
- `rules` contains observed runtime rule applications as `rule_id`, `events`, and `instructions`
  (the counters use decimal strings). Join `rule_id` to the trace's shared `charge_rules`
  dictionary, scoped to its server binary. A definition contains `version`, `id`, `title`,
  `description`, `condition`, `formula`, `tip`, `charge_kind`, and `source`. Each `source` item
  provides runtime `file`, `symbol`, excerpt-start `line`, `code`, and the complete compiled
  source-file `sha256`. These explain runtime rules, not guest Rust callsites.
- Rule totals project existing ledger debits; do not add them to the ledger again. Zero-charge
  rows can record actual decisions such as direct first read, native fallback, or zero-length
  bypass. They do not mean the whole operation was free. Treat tips as optimization opportunities,
  not promises: first-access/first-dirty fees are state-dependent. Preserve server identity when
  comparing rule definitions, and retain unknown rules rather than inventing an explanation.
- Profile `truncated` and `limitations` describe incomplete detail and available attribution.
  Aggregate charges by original function for a flat hotspot table; do not invent a dynamic
  caller path or sum overlapping breakdown views as additional charges.
- Physical stacks and page-debit origins are bounded evidence, described below. Source archives, SDK maps and offline DWARF/inline symbolization are separate. Preserve unavailable origins explicitly. Paused DTS resumes retain their physical attempt ID, while aborted attempts are exported with explicit snapshot availability. Runtime hooks supply logical retry identities and replica state disposition; complete cross-canister causal graphs remain unavailable.

## Operation origins and physical call paths

Selected profiles also retain a bounded final-code origin map, physical Wasm stacks
and actual page-debit evidence. The original `operators`/`blocks` dictionaries still
describe the exact installed instrumentation input. `instrumented_ranges` instead
maps module-file byte intervals in the final instrumented Wasm to an original
`origin_id` or an explicit synthetic `kind`; `instrumented_code_section_offset` is
that final module's Code payload base. Do not mix its offsets with installed-module
or raw-build DWARF coordinates. Check dictionary `origin_map_truncated` and profile
`module_origin_map_truncated`; unproven ranges remain unmapped. The module-map
capacity is independent of execution count and stack depth: shortening a trace
does not repair an incomplete module map. `module_origin_map_unavailable` separately
reports missing dictionaries, including dictionaries omitted by the retained-trace
budget. These module flags do not set `stack_details_truncated`, which reports
execution-local stack/frame/observation retention limits.

`stacks` contains execution-local IDs and physical frames in leaf-to-root order.
`stack_charges` projects existing charges by stack, category and available origin;
it is another view of the same ledger, not extra fees. `origin_evidence` distinguishes
an exact operation from block-level allocation and unavailable attribution. Caller
rows overlap their descendants; inclusive costs cannot be summed into the exclusive
ledger. Captures are bounded to 2,048 stacks, 20 frames, 8,192 aggregate charge keys
and 16,384 observation sites per selected execution. The frame bound applies to
retained/exported output: Wasmtime captures the full physical stack before it is
trimmed, so capture CPU work and transient memory scale with recursion depth.
Diagnostic profiling is not a wall-clock performance qualification. After those bounds, known
charges remain in aggregates with unavailable detail; check `stack_details_truncated`.

`page_charges` records up to 8,192 actual first-access/dirty debits, with memory kind,
aligned 64 KiB `region_index`, amount and native fault PC when supported. Native PCs
translate after execution through the compiled module's address map, then the exact
instrumented range map. A scoped host-operation tag can identify a host copy's
origin; it restores nested context on return. Unknown helper PCs remain unmapped.
The signal handler never allocates, symbolizes or captures a backtrace. Check
`page_details_truncated`; the ledger retains all observed debit amounts regardless
of missing origin detail. A native PC is process-specific evidence, not a portable
Wasm offset or a Rust source address.

The viewer's **Origins** and **Call paths** tabs show these views. Stack export uses
Speedscope weighted profiles with unit `none` and the explicit label IC instructions;
weights represent charges, without an invented wall-clock timeline. Separate physical
executions have separate stack namespaces. Export refuses weights outside Speedscope's
exact JavaScript integer range; the raw JSON export preserves them.

Rust source files and inline frames still require the exact SDK origin map and
matching archived debug/source artifacts. This implementation does not attach a
nearby line or reuse the last visited block as an origin. DTS resumes preserve the
physical attempt's counters, memory epoch and server-scoped `attempt.attempt_id`. `attempt.status`
is `completed` or `aborted`. It is independent from `disposition.state`: only the authoritative
runtime hook establishes `committed`, `discarded`, `not_applicable`, or `pending` state. Do not infer
state commitment from a Wasm reply, reject or trap. The optional logical execution ID joins
`logical_executions`; retry attempts can share one logical ID. Dictionary context is captured once,
and its `retry` flag describes that initial observation. Legacy traces lack attempt/disposition metadata.

`attempt.slices` is bounded; events identify instruction-budget pauses, dirty-page-copy pauses and
finished slices. Slice `instructions` and exact `attempt.total_round_instructions` use
`round_instructions`, which can include scheduler copy/yield work. Never add them to the guest ledger.
Aborted snapshots can lack heap ranges/size and instruction counters. Respect
`attempt.memory_details_available` and `attempt.instructions_available`: false means unavailable,
not known zero. Retained ledger/raw charge detail can be partial; check availability, truncation,
profile limitations and reconciliation separately.

## Host costs and limits

Tracing also captures accounting performed outside Wasm. **Host costs** shows actual
canister costs separately from shared subnet work, with rule/source explanations and
available message, callback, round, time, byte and instruction correlations. **Limits**
shows captured subnet configuration; `network.default.*` denotes source defaults and
`*_at_setup` denotes a historical registry-resolved snapshot. Per-canister settings can
differ from these defaults.

The raw trace includes `runtime_costs`, `subnet_runtime_costs`, and their respective
`*_totals` tables. An event has `rule_id`, `unit`, `kind`, exact `amount`, optional
`nominal_cycles`, and supplied correlations/`details`. Units are `cycles`,
`round_instructions`, `execution_instructions`, or `query_graph_instructions`.
Keep these scoreboards separate. Cycles preserve actual and nominal prices on free
schedules. `deferred_debit` is an accepted liability, `prepayment` is an advance,
`refund` settles it, and `reservation`/`release`/`transfer` are separate movements.
Do not add advance payment and its final consumption as two fees. HTTP usage consumes
an already transferred service allowance; its pending refund release is not yet a
liquid-balance credit. Event details identify that accounting domain.

Host aggregation continues after the automatic Wasm detail-budget stop;
`runtime_costs_recording` identifies that state. Explicit stop ends collection.
Cumulative totals remain available when retained event detail reaches its budget;
`runtime_costs_truncated` and `subnet_runtime_costs_truncated` mark missing detail.
The separate `runtime_cost_totals_incomplete` and
`subnet_runtime_cost_totals_incomplete` flags mark missing aggregate categories or
integer saturation. A trace window can also omit earlier prepayments or later refunds.
Observed totals alone therefore do not establish a complete balance reconciliation.

`GET /api/instances/<instance>/canisters/<canister>/runtime-costs?after=<sequence>&limit=1000`
on the viewer returns independently paginated host events, cumulative totals,
configuration and definitions. Use `next_after`/`more`; Wasm execution sequence numbers
are a different namespace. MCP provides `get_runtime_costs` with the same cursor.
`last_runtime_cost_sequence_number` includes both canister-owned and visible shared
subnet events. A guarded clear additionally supplies
`expected_last_runtime_cost_sequence_number` (decimal string, or explicit `null` if
none): new host work then rejects stale clearing even when no Wasm record arrived.
Exports preserve both streams, exact `u128` values and configuration.

## Memory snapshot images

Use immutable diagnostic snapshots when byte values matter. Enable tracing before the first
capture (before installation for install activity). Capture **before** an explicit
operation, await that operation and any intended callbacks/ticks, then capture **after**.
Captures read committed heap/stable PageMaps in the host, execute no guest code and charge no
IC instructions or cycles. An operation can run multiple physical executions; these captures
are not automatic per-execution snapshots and do not expose discarded working memory.

On the **PocketIC server URL**, capture through:

```text
POST /instances/<instance_id>/read/capture_memory_snapshot
{"canister_id":"<base64 of principal bytes>","label":"before"}
```

Success is raw metadata with `snapshot_id` (UUID), server/instance/canister/module identity,
state time/height, memory sizes and trace cursors. The Python command accepts a textual principal:

```sh
memory_access_viewer.py snapshot --server http://127.0.0.1:8080 --instance 0 \
  --canister aaaaa-aa --label before -o before.json
# Run and await the selected operation boundary, then capture again as after.json.
memory_access_viewer.py image --viewer {base}/ --snapshot-id <after-uuid> \
  --compare-to <before-uuid> --memory both -o call.png
```

The PNG and `call.json` sidecar are fetched from the **viewer URL**. Read the sidecar with
the image: it preserves exact addresses, allocation/difference summaries, identities, evidence
and warnings. A one-byte pixel image shows byte values or exact value differences. Changed
bytes are not a byte-write trace: reads, same-value writes and write-then-restore are invisible.
The default PNG includes all retained touched heap and stable 64 KiB blocks, including
read-only blocks and unchanged written blocks. Stable bytemap evidence includes direct
first reads. Check coverage flags for unavailable or truncated attempts. The image contains
only byte blocks, thin reserved magenta grid lines and H:page/S:page IDs. The JSON carries
the legend and other explanatory text separately for the viewing LLM. Newly allocated
memory is distinguished from zero bytes already allocated. Cross-upgrade comparisons retain
different module identities and warnings; matching pixel positions do not prove matching data layouts.

For a separate read mask, select `read_mask: true` in MCP `start_profiling` before the
operation (or Rust `pic.start_read_profiling(canister_id, 1)`, or CLI `start --read-mask
--max-executions 1`). Request the identical snapshot pair and page selection with
`view: "reads"`, HTTP `view=reads`, or CLI `image --view reads`. It preserves the data image's
page IDs, positions and grid. Write-only blocks stay blank; memory contents never appear.
Cyan is heap reads, green is direct stable reads, orange is native stable reads with native
precedence for mixed paths. Fixed logarithmic brightness means logical read frequency.
JSON retains exact overlapping-path counts and declares missing executions, bounded-range
truncation and counter saturation; incomplete coverage leaves black pixels unknown.
Native page fees occur on first access, not on every read. The direct stable path avoids
the stable native surcharge only when all overlapping 4 KiB granules are untouched; API/copy
and heap destination fees remain. Read frequency and actual page charges are separate.

Write masks use `write_mask: true` in `start_profiling`, Rust
`pic.start_write_profiling(canister_id, 1)`, or CLI `start --write-mask --max-executions 1`.
Select both booleans/CLI flags, or Rust `pic.start_memory_profiling(canister_id, 1, true, true)`,
to collect matching read and write masks from one execution. Export `view: "writes"`, HTTP
`view=writes`, or CLI `image --view writes` with the identical snapshot pair and selection.
Pink is heap writes; orange-red is stable writes; logarithmic brightness shows repeated writes.
The mask includes completed same-value writes and write-then-restore activity. Read-only tiles
stay blank in the same positions. Exact frequencies and explicit coverage/truncation flags
remain in JSON. Net byte differences and actual native dirty-page fees are independent.

Viewer routes:

- `POST {base}/api/instances/<instance>/canisters/<textual-canister>/snapshots` with optional
  `{"label":"after"}` captures metadata and convenience URLs.
- `GET {base}/api/memory-snapshots/<uuid>?compare_to=<before-uuid>` returns all-touched
  selection metadata for both memories by default. Optional `attempt_id` or
  `logical_execution_id` selects the call/install; they are mutually exclusive.
- `GET {base}/api/memory-snapshots/<uuid>/image.png` with the same query returns `image/png`.
  Use `memory=heap|stable` to restrict memory. `selection=range&memory=heap&start_page=0`
  requests a manual window. `page_count` is 1–256; `page_offset` paginates the touched list,
  with `more` and `next_page_offset` returned explicitly. No touched pages are silently omitted.
- `DELETE {base}/api/memory-snapshots/<uuid>` releases that capture.

MCP tools use the same workflow. For example, call `capture_memory_snapshot` before and
after, retain each returned UUID, then request:

```json
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_memory_snapshot_image","arguments":{"snapshot_id":"<after-uuid>","compare_to":"<before-uuid>","memory":"both"}}}
```

This tool returns an actual MCP `image` content block (`mimeType: image/png`) plus a text
summary. Let the MCP client display/consume the image block; do not treat base64 as a text
description of the image. `capture_memory_snapshot` takes `instance_id`, textual `canister_id`
and optional `label`; `delete_memory_snapshot` takes `snapshot_id`.

The server retains at most eight captures under a shared 128 MiB estimated delta-retention
budget. That estimate excludes checkpoint mappings and sharing elsewhere; it is neither RSS
nor an IC memory invoice. No silent eviction is needed: delete unused captures explicitly.
Snapshots live only until deletion or server restart. Metadata JSON is a receipt, not an offline
memory export; save selected PNGs and sidecars before restart.

## JSON API

Endpoints return JSON except the snapshot `/image.png` route, which returns PNG.
Canister ids are textual (e.g. `lxzze-o7777-77777-aaaaa-cai`).
Version 2 viewer responses encode 64-bit counters/offsets and signed ledger values as decimal
strings. Bounded routing/format fields, safe 32-bit dictionary IDs, and hash bytes remain JSON
numbers, as do ratios and means. Responses include server identity and format metadata.

- `GET {base}/api/traces`: the PocketIC instances and their traced canisters with the number of
  recorded executions, the first and last sequence numbers, and the URLs below.
- `GET {base}/api/charge-rules`: the shared `charge_rules` dictionary and server identity,
  without an instance. Use it to look up runtime conditions, formulas, tips, and source excerpts.
- `GET {base}/api/computation-catalog`: the full standalone computation catalog, including
  compiled defaults, costs, limits, provenance, and accounting-model limitations, without an instance.
- `GET {base}/api/instances/<instance_id>/canisters/<canister_id>/summary?top=20`: an analysis of
  the trace. Start here. It contains
  - `instructions`: the final reported total, raw heap-fee `page_access_total`, its
    `page_access_share` ratio to the reported total (possibly above 1 under terminal budget
    clamping), and `per_page_access` (the raw instructions charged per page access).
    Check `per_page_access_available`; this ratio uses executions with retained page detail and
    tracked writes. Page means exclude omitted detail, and write means also exclude untracked writes;
  - `pages`: the distinct pages accessed and written by all executions, and the pages accessed
    and written per execution (`accessed_mean`, `accessed_max`, ...);
  - `functions`: statistics per entrypoint/callback label, sorted by instructions;
  - `most_expensive_executions`: the executions with the most instructions;
  - `hot_pages`: runs of pages (`first_page` to `last_page`) accessed by the most executions,
    with the numbers of executions that accessed (`accessed_by`) and wrote (`written_by`) each
    page of the run;
  - `regions`: maximal runs of pages accessed by any execution (e.g. the stack, the heap of the
    allocator, a large vector), sorted by the number of executions that accessed them, with the
    total page accesses and writes in them.
- `GET {base}/api/instances/<instance_id>/canisters/<canister_id>/executions?after=<sequence_number>&limit=<n>&function=<text>`:
  the recorded executions in order, with their page ranges. `after` (exclusive) continues an
  earlier download (`more` tells whether there are more), `function` keeps only executions whose
  function contains the text. `limit` defaults to 1000 (at most 50000). Restart pagination if
  `trace_generation` changes. On legacy servers, a changed `first_sequence_number` is also a
  hint that retained data was cleared.
- `GET {base}/api/instances/<instance_id>/canisters/<canister_id>/pages/<page>?after=<sequence_number>&limit=<n>`:
  the executions that accessed a page. Continue with `after=next_after` while `more` is true,
  and restart if `trace_generation` changes. `written: null` with `dirty_pages_tracked: false`
  means the write status is unknown. `writes_tracked_executions` counts accesses with known write
  status; `unknown_access_executions` counts records whose omitted page detail prevents access
  attribution to this page.
- `GET {base}/api/instances/<instance_id>/canisters/<canister_id>/profiles?top=20`: aggregated
  profiles for the selection: `ledger`, `profiled_executions`, `unprofiled_executions`, whole
  execution totals, and ranked original internal `functions` and `blocks`. Function rows allocate
  static prepaid charges and carry module hashes; they are different from the summary's
  entrypoint statistics. Check `reconciled`, `truncated`, and `limitations` before attributing costs.
  `charge_attribution.functions` separately ranks exclusive observed static/API/bulk/page charges
  whose exact original operation is known. Its `allocated_instructions` and signed
  `raw_minus_allocated_instructions` expose the unmapped raw remainder; check `allocation_valid`,
  `detail_complete` and `ranking_limited`. Page records replace their overlapping stack page rows.
  These costs still describe original Wasm coordinates, not Rust lines or inclusive caller totals.
  Both `profiles` and `executions` include the referenced module dictionaries.
  `executions` includes the rule dictionary once per response; `profiles` includes it alongside
  aggregated `rules` with decimal-string event/charge totals. `observed_rule_instructions`,
  `raw_minus_rule_instructions`, and `rules_cover_raw_instructions` expose explanation coverage
  against raw ledger debits; an explanation gap is not a compute category.
- `POST {base}/api/instances/<instance_id>/canisters/<canister_id>/start` (also `stop` and `clear`)
  with the JSON body `{}`: start or stop tracing a canister, or delete its recorded executions.
  Stopping keeps the recorded executions.
- `POST {base}/api/instances/<instance_id>/canisters/<canister_id>/profile` with
  `{"max_executions":20}` selects instruction profiling through the viewer.

`summary`, `executions`, and `profiles` accept the same optional selection parameters:
`after` (exclusive lower sequence bound), `before` (exclusive upper bound), `function`
(substring), `outcome` (`reply`, `reject`, `no_response`, `error`, or `aborted`), `module_hash` (exact),
and `attempt_id` (exact physical attempt ID). The viewer provides module, outcome and attempt filters.

Stopping or clearing does not cancel executions already in flight; they may be recorded after
the operation. Starting while the shared retention budget is full reports an error. Export and
clear retained traces before starting again.

For a fetch-and-clear workflow, first persist the downloaded trace. The PocketIC server's
`update/clear_memory_access_trace` endpoint accepts `expected_server_generation` (the process
UUID), `expected_trace_generation`, and `expected_last_sequence_number` (the latter two use
decimal strings; use null for the last sequence of an empty trace), alongside the base64
`canister_id`. Supplied guards must still match. The command-line `fetch --clear` requires both
generation fields and uses all three guards, leaving newer data intact after a restart or a
changed snapshot.
The viewer's `.../clear` endpoint and MCP `clear_trace` use the shorter argument names
`trace_generation` and `last_sequence_number`, alongside `expected_server_generation`, for the
same guard. A stale guard returns HTTP 409 from the JSON API.

Example:

```sh
curl -s {base}/api/traces
curl -s '{base}/api/instances/0/canisters/<canister_id>/summary?top=10'
curl -s '{base}/api/instances/0/canisters/<canister_id>/executions?limit=100'
```

## MCP

`{base}/mcp` is an MCP server (streamable HTTP transport, JSON responses) with the tools
`list_traces`, `get_computation_catalog`, `get_charge_rules`, `get_trace_summary`, `get_executions`,
`get_runtime_costs`, `get_page_history`, `get_instruction_profile`, `start_tracing`, `start_profiling`,
`stop_tracing`, `clear_trace`, `get_viewer_url`, `capture_memory_snapshot`,
`get_memory_snapshot_image`, and `delete_memory_snapshot`.
Selection arguments match the JSON API; 64-bit integer arguments also accept decimal strings.
For example, add it to Claude Code with
`claude mcp add --transport http pocket-ic-memory {base}/mcp`.

## How to analyze a trace

1. Read the summary: which functions take the most instructions, and how much of it is
   charged for page accesses (`page_access_share`).
2. For an expensive function, compare the pages it accesses and writes per execution with the
   distinct pages it touches over all executions: a function that touches many pages per call
   (e.g. a scan, or a data structure with poor locality) pays for every page.
3. Use `hot_pages` and `regions` to see where in the heap the activity is, and the page history
   to find all executions that touch a page.
4. Download the executions of interest (`function=...`) to see exactly which pages they touch,
   e.g., to spot pages that are rewritten by every call or scattered single-page accesses.
5. Show the user the web app at {base}/#<instance_id>:<canister_id>: it plays back the
   executions on a bitmap of the accessed pages of the heap (one square per page, in groups of
   nearby pages), shows which executions ran in the same block, and can zoom into any range.

The complete compiled tool inventory is available from `pocket-ic explain`;
`pocket-ic profile explain` provides the system-only dictionary.
`IC_SYSTEM_PROFILER_DISABLED=1` explicitly disables the whole-system observer
and rejects new run captures; absent measurements are not zero.
Canister instruction/read/write diagnostics use lazy diagnostic Wasm compilation;
exhaustion of a bounded profile stops source/mask details and later execution
uses ordinary Wasm again. Page memory tracing continues through lazily attached
host observers. Call `stop_memory_access_tracing` to stop that page tracing
and runtime-cost recording too.
Warm relevant variants outside performance windows with matched state,
or report their first compilation as setup. Whole-system capture alone does not
enable that instrumentation.


Dedicated round evidence is queried with `profile_rounds` or
`GET /api/profiling/runs/RUN/rounds`. The envelope's `rounds` contains `rows`,
`configurations`, `summary`, `coverage`, and its own `pagination`. Follow that
pagination, not the generic event cursor. Supported exact selectors include
`subnet_id`, `round_id`, `round_number` and `process_id`. Time ranges retain
completed rounds wholly inside the selected capture-relative host window.
A canister selector chooses whole rounds with a retained matching pass; omitted
passes can censor selection and the global denominators remain unchanged.

Every rounds response includes `rounds.scheduler_model`, also available in
`pocket-ic profile explain` and the system dictionary embedded by `pocket-ic
explain`. Read it before interpreting capacity or the round chart:

- Each inner iteration assigns eligible canisters to worker lists, with
  separate long/new execution pools. A worker runs its list sequentially and
  can execute multiple queued messages/slices from one canister before moving
  on, subject to scheduling limits and long-execution rules.
- Workers do not steal work from another list. All workers join at a barrier
  before results are collected and finalized. If continuing, same-subnet
  messages are inducted and the next iteration rebuilds the schedule. A
  canister never executes on multiple workers concurrently.
- Each iteration deducts its **largest worker consumption**, plus global
  finalization. The busiest worker can change each iteration. The charged path
  is neither summed parallel work nor necessarily one physical thread's total.
- With nominal worker-round allowance `R` and
  `S=max(update_slice, install_code_slice)`, dispatch starts at `R-S+1`. A worker
  checks the counter before starting a slice; a final slice can finish after
  the counter becomes negative. Small messages can exhaust dispatch near the
  initial counter, without using all the nominal allowance.

Illustrative application defaults are **40B per message**, **2B per slice**,
**4B nominal per worker round**, four workers and an initial counter of
**2,000,000,001**. Four fully busy, balanced workers have roughly 16B aggregate
nominal capacity; this is not a shared pool or an exact hard ceiling. Scheduler
overheads, dirty-copy charges, metered-block overshoot and other stopping guards
need separate accounting. The 40B message can span rounds; there is no hard 2B
canister-round quota. Always use captured limits rather than these examples.

The chart **Logical rounds · charged worker path / nominal worker budget**
divides the accumulated iteration maxima plus finalization by `R`. Under the
4B/2B example, a bar near **50%** can already be near the dispatch gate. Check
initial/remaining counters and actual stopping reasons, including the separate
heap-delta guard, before diagnosing spare capacity or physical CPU utilization.

The configured round allowance applies per scheduler worker; the scheduler's
initial counter reserves room for its slicing rules. Iteration global decrement
is the maximum parallel worker consumption plus finalization, not the worker
sum. Worker placement is `round.initial - iteration.budget_before`, and its
width is `worker.initial - worker.remaining`, in logical instructions. These
are not CPU/wall-time lanes. Message caps, DTS slice caps, dirty-copy charges,
API/guest weights, scheduler overhead, and declared application turn budgets
remain separate. Whole-message completion instructions can include older slices.
Reserve use or negative remaining counters alone do not prove a violation.

Dedicated round retention is independent of generic `dropped_events`; check
its dropped/rejected/boundary-crossing and omitted-detail fields explicitly.
Old imports report unavailable round evidence. Render `view=rounds` with the
same `query_id`; optional `render_round_id` focuses a retained row as a display
selection, without changing accounting. PNG and SVG carry exact JSON evidence,
captured limits and round quality. No limit is filled in from a nearby run.

For large runs request `round_details=false` for compact overview rows. Then
fetch `round_id=ID&round_details=true&limit=1` lazily for the selected complete
worker/canister/slice timeline. Default None/true remains full detail. Compact
rows carry `detail_mode=summary`, `details_omitted_by_query=true` and retained
iteration/worker/pass counts; their source `details_complete` and omission
counters keep their original meaning. Summary projection is not collected-data
loss and must not be used to erase dedicated retention/censoring flags. Full
round pages should use a modest limit (for example8) within the query byte cap.


Nullable `heap_delta_bytes` on rounds, iterations, workers, canister passes and
slices is a scheduler logical dirty-memory proxy. The configuration name
`max_heap_delta_per_iteration_bytes` is historical: the threshold is checked
against round-cumulative delta between iterations. A heap-delta stop can bind
while instruction headroom remains. It is not RSS, allocated heap bytes, actual
disk traffic or a promised device write. Old captures retain null values;
summary known/unknown round counts distinguish incomplete coverage. Images add
a separate small heap-delta gauge and exact nullable threshold/observed-stop
metadata; they do not infer memory deltas from generic events.
